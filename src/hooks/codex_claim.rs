//! One answer per Codex tool call (#1179).
//!
//! Codex runs every `PreToolUse` handler that matches a tool call, from the
//! user configuration (`$CODEX_HOME/hooks.json`) and from a trusted project
//! (`.codex/hooks.json`) alike. When the tokensave hook is registered in both,
//! two hook processes receive the same event. Each would add the same advice,
//! and each would evaluate the call separately, so a one-shot native-search
//! fallback grant (#1258) could be spent by one and then refused by the other.
//!
//! The first process to claim the call, identified by the event's
//! `session_id` and `tool_use_id`, answers it. Any other process sees the
//! claim and returns Codex's neutral response without evaluating the call.
//! Claims are empty marker files in the project's state directory, created
//! with `create_new` so exactly one process wins, and removed once they are
//! older than [`CODEX_CLAIM_TTL`].
//!
//! The claim fails open: an event without both ids, or any filesystem error,
//! lets the process answer, so a problem can at worst repeat the advice and
//! never drops it.

use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::time::SystemTime;

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::constants::{
    CODEX_CLAIMS_DIRNAME, CODEX_CLAIM_NAME_HEX_LEN, CODEX_CLAIM_SWEEP_LIMIT, CODEX_CLAIM_TTL,
    CODEX_MAX_TOOL_USE_ID_LEN, CODEX_TOOL_USE_ID_KEY,
};

/// Whether this hook process answers a Codex tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Claim {
    /// Evaluate the call and answer it.
    Answer,
    /// Another tokensave hook process already answers this call.
    Duplicate,
}

/// Claims the tool call in `event` for this process.
///
/// `session_id` is the event's validated session id and `state_dir` the
/// project's tokensave state directory.
pub(super) fn claim_tool_call(
    event: &Value,
    session_id: Option<&str>,
    state_dir: &Path,
    now: SystemTime,
) -> Claim {
    let (Some(session_id), Some(tool_use_id)) = (session_id, tool_use_id(event)) else {
        return Claim::Answer;
    };
    let dir = state_dir.join(CODEX_CLAIMS_DIRNAME);
    if fs::create_dir_all(&dir).is_err() {
        return Claim::Answer;
    }
    sweep_expired(&dir, now);
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(claim_name(session_id, tool_use_id)));
    match created {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Claim::Duplicate,
        _ => Claim::Answer,
    }
}

/// The event's `tool_use_id`, capped so a hostile payload cannot name an
/// arbitrarily long value. It only feeds a hash.
fn tool_use_id(event: &Value) -> Option<&str> {
    event
        .get(CODEX_TOOL_USE_ID_KEY)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= CODEX_MAX_TOOL_USE_ID_LEN)
}

/// Marker file name for one call: a hex digest, so agent-supplied ids never
/// reach the filesystem as path components.
fn claim_name(session_id: &str, tool_use_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(session_id.as_bytes());
    hasher.update([0]);
    hasher.update(tool_use_id.as_bytes());
    let mut name = hex::encode(hasher.finalize());
    name.truncate(CODEX_CLAIM_NAME_HEX_LEN);
    name
}

/// Removes expired claims, examining at most [`CODEX_CLAIM_SWEEP_LIMIT`]
/// entries so one hook call stays cheap. Only regular files are removed;
/// links and directories are left alone.
fn sweep_expired(dir: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten().take(CODEX_CLAIM_SWEEP_LIMIT) {
        let Ok(metadata) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        let expired = metadata
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > CODEX_CLAIM_TTL);
        if metadata.is_file() && expired {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn event(tool_use_id: &str) -> Value {
        serde_json::json!({ "session_id": "s", "tool_use_id": tool_use_id })
    }

    #[test]
    fn the_first_claim_answers_and_a_second_is_a_duplicate() -> std::io::Result<()> {
        let state = tempfile::tempdir()?;
        let now = SystemTime::now();
        let call = event("call-1");
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Answer
        );
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Duplicate
        );
        // Another call, or the same call id in another session, is new.
        assert_eq!(
            claim_tool_call(&event("call-2"), Some("s"), state.path(), now),
            Claim::Answer
        );
        assert_eq!(
            claim_tool_call(&call, Some("t"), state.path(), now),
            Claim::Answer
        );
        Ok(())
    }

    #[test]
    fn events_without_both_ids_always_answer() -> std::io::Result<()> {
        let state = tempfile::tempdir()?;
        let now = SystemTime::now();
        let no_call = serde_json::json!({ "session_id": "s" });
        for _ in 0..2 {
            assert_eq!(
                claim_tool_call(&no_call, Some("s"), state.path(), now),
                Claim::Answer
            );
            assert_eq!(
                claim_tool_call(&event("c"), None, state.path(), now),
                Claim::Answer
            );
        }
        let oversized = event(&"x".repeat(CODEX_MAX_TOOL_USE_ID_LEN + 1));
        assert_eq!(
            claim_tool_call(&oversized, Some("s"), state.path(), now),
            Claim::Answer
        );
        assert_eq!(
            claim_tool_call(&oversized, Some("s"), state.path(), now),
            Claim::Answer
        );
        assert!(!state.path().join(CODEX_CLAIMS_DIRNAME).exists());
        Ok(())
    }

    #[test]
    fn expired_claims_are_swept() -> std::io::Result<()> {
        let state = tempfile::tempdir()?;
        let call = event("call-1");
        let now = SystemTime::now();
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Answer
        );
        // Age the claim past its lifetime.
        let path = state
            .path()
            .join(CODEX_CLAIMS_DIRNAME)
            .join(claim_name("s", "call-1"));
        let aged = now - CODEX_CLAIM_TTL - Duration::from_secs(1);
        fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(aged))?;
        // The sweep removes it before this call claims afresh.
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Answer
        );
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Duplicate
        );
        Ok(())
    }

    #[test]
    fn an_unwritable_state_directory_fails_open() -> std::io::Result<()> {
        let state = tempfile::tempdir()?;
        // A file where the claims directory belongs.
        fs::write(state.path().join(CODEX_CLAIMS_DIRNAME), b"")?;
        let call = event("call-1");
        let now = SystemTime::now();
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Answer
        );
        assert_eq!(
            claim_tool_call(&call, Some("s"), state.path(), now),
            Claim::Answer
        );
        Ok(())
    }

    #[test]
    fn claim_names_are_fixed_length_hex() {
        let name = claim_name("../../etc", "passwd");
        assert_eq!(name.len(), CODEX_CLAIM_NAME_HEX_LEN);
        assert!(name.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(claim_name("a", "bc"), claim_name("ab", "c"));
    }
}
