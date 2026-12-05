//! User-level configuration stored at `~/.tokensave/config.toml`, with
//! frequently-changing machine-local state split out into
//! `~/.tokensave/state.toml`.
//!
//! `UserConfig` stays a single flat value that every call site treats as one
//! unit, but it carries a private per-instance merge baseline, so it is
//! `#[non_exhaustive]`: build it via `UserConfig::load()` or
//! `UserConfig::default()`, not an external struct literal. Internally,
//! `load()` and `save()` fan the fields out across the two on-disk files via
//! the private `ConfigFile`/`StateFile` view structs below: `config.toml`
//! holds stable, dotfile-friendly preferences; `state.toml` holds volatile
//! cached values and timestamps that would otherwise churn a
//! version-controlled `config.toml` on almost every run.
//!
//! All fields have defaults so a missing file or missing fields are handled
//! gracefully. Unknown fields are silently ignored for forward compatibility.
//! Existing single-file installs migrate transparently: `load()` reads any
//! legacy state values still present in `config.toml`, and the next `save()`
//! writes them out to `state.toml` and drops them from `config.toml`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use fs2::FileExt;
use serde::{Deserialize, Serialize};

/// User-level tokensave configuration.
#[derive(Debug, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UserConfig {
    /// Whether to upload pending tokens to the worldwide counter.
    #[serde(default = "default_true")]
    pub upload_enabled: bool,

    /// Tokens accumulated locally, not yet uploaded.
    #[serde(default)]
    pub pending_upload: u64,

    /// UNIX timestamp of last successful upload.
    #[serde(default)]
    pub last_upload_at: i64,

    /// Cached worldwide total from last fetch.
    #[serde(default)]
    pub last_worldwide_total: u64,

    /// UNIX timestamp of last worldwide total fetch.
    #[serde(default)]
    pub last_worldwide_fetch_at: i64,

    /// UNIX timestamp of last flush attempt (success or failure).
    #[serde(default)]
    pub last_flush_attempt_at: i64,

    /// Cached latest version from GitHub releases.
    #[serde(default)]
    pub cached_latest_version: String,

    /// UNIX timestamp of last version check.
    #[serde(default)]
    pub last_version_check_at: i64,

    /// UNIX timestamp of last version-update warning shown to the user.
    #[serde(default)]
    pub last_version_warning_at: i64,

    /// Agent integrations that have been installed (e.g. `["claude", "gemini"]`).
    #[serde(default)]
    pub installed_agents: Vec<String>,

    /// Quiet period the opt-in filesystem watcher waits for before it
    /// applies a burst of events (#937), as `"2s"`, `"500ms"` or `"1m"`.
    /// Read only when [`Self::filesystem_watch_enabled`] (or
    /// `serve --watch`) turns the watcher on; the on-demand staleness check
    /// that runs at the top of every MCP `tools/call` keeps its own,
    /// non-configurable 30 s cooldown either way.
    #[serde(default = "default_watcher_debounce", alias = "daemon_debounce")]
    pub watcher_debounce: String,

    /// When true, `tokensave serve` watches the served project with the
    /// operating system's file notifications and applies changes through
    /// the incremental sync pipeline as they happen (#937). Off by default:
    /// with it off, no watcher is created and no directory is registered.
    /// `serve --watch` turns it on for one run.
    #[serde(default)]
    pub filesystem_watch_enabled: bool,

    /// Cached country flags from the worldwide counter.
    #[serde(default)]
    pub cached_country_flags: Vec<String>,

    /// UNIX timestamp of last country flags fetch.
    #[serde(default)]
    pub last_flags_fetch_at: i64,

    /// UNIX timestamp of last `LiteLLM` pricing fetch.
    #[serde(default)]
    pub last_pricing_fetch_at: i64,

    /// Version that last ran `install` or `reinstall`. Used to trigger a
    /// silent reinstall when the binary is upgraded.
    #[serde(default)]
    pub last_installed_version: String,

    /// Version of the *previously running* tokensave binary, recorded by
    /// `tokensave upgrade` / `channel switch` just before the binary is
    /// replaced. The *new* binary reads this on startup and decides whether
    /// reinstall is required for the transition (patch-only bumps are
    /// no-ops; minor/major bumps re-register agents). Always updated to the
    /// running version after the decision is made.
    #[serde(default)]
    pub previous_version: String,

    /// Per-file extraction timeout in seconds. The worker is killed and
    /// the file is recorded in `SyncResult.skipped_paths` if a single
    /// file's extraction takes longer. Bounds the worst case from any
    /// pathological grammar / input combo.
    #[serde(default = "default_extraction_timeout_secs")]
    pub extraction_timeout_secs: u64,

    /// Legacy preference retained when round-tripping old configuration.
    /// Installers now generate exact grants and ignore this preference.
    #[serde(default)]
    pub wildcard_permissions: bool,

    /// When false, `install`, `reinstall`, the upgrade resync and `uninstall`
    /// leave tokensave's managed rules files (e.g. `~/.claude/rules/tokensave.md`)
    /// alone, and `doctor` reports them as user-managed instead of drifted, so
    /// a customised file survives upgrades (#603). `TOKENSAVE_MANAGE_RULES`
    /// overrides it per run.
    #[serde(default = "default_true")]
    pub manage_rules: bool,

    /// When false, `install`, `reinstall`, the upgrade resync and `uninstall`
    /// leave every agent's tool-approval settings alone (Claude Code's
    /// `permissions.allow`, Codex `approval_mode`, Gemini/Qwen `trust`, Kiro
    /// `allowedTools`), the post-upgrade check stops asking for new grants,
    /// and `doctor` reports approvals as user-managed (#1067).
    /// `TOKENSAVE_MANAGE_PERMISSIONS` overrides it per run.
    #[serde(default = "default_true")]
    pub manage_permissions: bool,

    /// When false, `install`, `reinstall`, the upgrade resync and the
    /// post-upgrade hook backfill skip writing the Claude Code hooks
    /// (`PreToolUse`/`UserPromptSubmit`/`Stop`) into settings.json, and
    /// `doctor` reports them as disabled instead of repairing them. The MCP
    /// server, permissions and git hooks are unaffected (#693).
    #[serde(default = "default_true")]
    pub claude_hooks: bool,

    /// When true, a git repository with no index is initialized the first
    /// time tokensave runs in it unasked: from the `post-commit`/`post-merge`
    /// hooks' `sync`, or from `serve` (#876). Only a repository's top level
    /// qualifies, never one under the system temp dir or `$HOME` itself, and
    /// never one with more candidate files than `max_auto_sync_files`.
    /// `TOKENSAVE_AUTO_INIT` overrides it per run.
    #[serde(default = "default_true")]
    pub auto_init: bool,

    /// When true, and an independently installed Caveman skill is found, the
    /// MCP `initialize` instructions ask the agent to keep tokensave results
    /// exact while Caveman shortens its prose (#797). Off by default.
    /// `TOKENSAVE_CAVEMAN_COMPATIBILITY` overrides it per run.
    #[serde(default)]
    pub caveman_compatibility: bool,

    /// When true, `tokensave upgrade` installs a newer release candidate
    /// without asking, including in non-interactive runs (#1319). Off by
    /// default: stable releases stay the update channel.
    /// `TOKENSAVE_UPGRADE_PRERELEASE` overrides it per run.
    #[serde(default)]
    pub upgrade_prerelease: bool,

    /// The tool areas that the MCP server never lists: any of `analysis`,
    /// `edit`, `git`, `memory` and `navigate`. Use it when another MCP server
    /// already supplies the tools of an area. The core toolset, the full
    /// toolset and `tokensave_more` all leave these areas out. A call to a
    /// tool of such an area does not run: it answers that the tool is
    /// disabled. Empty by default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tool_areas: Vec<String>,

    /// Machine-wide CPU usage profile for projects whose
    /// `.tokensave/config.json` has no `cpu_usage` (#752). It takes
    /// precedence over the saved hardware benchmark; `TOKENSAVE_CPU_USAGE`
    /// and a project's own `cpu_usage` take precedence over it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_usage: Option<crate::cpu::CpuUsage>,

    /// Base directory for project state (#919): each project keeps its state
    /// in `<state_dir>/projects/<id>` instead of `<root>/.tokensave`.
    /// Absolute, or starting with `~`. `TOKENSAVE_STATE_DIR` overrides it.
    /// Read by [`crate::state_dir`], once per process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_dir: Option<String>,

    /// The `[benchmark]` table: whether and when the global hardware
    /// benchmark runs and is used (#752).
    #[serde(default, skip_serializing_if = "BenchmarkPreferences::is_default")]
    pub benchmark: BenchmarkPreferences,

    /// Separate consent for sanitized performance sharing; never implied by counter uploads.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub profiling_share_enabled: bool,
    /// Whether the interactive invitation has been answered (including No).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub profiling_share_asked: bool,
    /// The `[profiling]` table: opt-in latency profiling (#754), default off.
    #[serde(default, skip_serializing_if = "ProfilingPreferences::is_default")]
    pub profiling: ProfilingPreferences,

    /// Snapshot of the config-owned fields (see `ConfigFile`) as last seen
    /// on disk by this instance -- either at `load()` time, or as of its own
    /// most recent successful `save()`. `save()` compares against this to
    /// tell which fields *this* process actually changed since then, so it
    /// can preserve another process's concurrent change to a field this
    /// process never touched instead of clobbering it with a stale value.
    /// `None` means there is no baseline to merge against (fresh default, or
    /// a test-constructed value), so `save()` writes this process's values
    /// as-is. Not persisted: it only makes sense within one process's
    /// load/save lifecycle. Crate-private: not part of `UserConfig`'s public
    /// API. `Mutex` (rather than `RefCell`) so `save()` can advance the
    /// baseline through `&self` while keeping `UserConfig` `Send + Sync`;
    /// access is already fully serialized by `SAVE_LOCK`, so this is
    /// uncontended bookkeeping, not a hot lock (see `merge_config_file`'s doc
    /// comment for why the baseline must advance at all).
    #[serde(skip)]
    pub(crate) loaded_config: Mutex<Option<ConfigFile>>,

    /// State-owned fields as last seen by this instance. This is the
    /// `state.toml` counterpart to `loaded_config`: it lets `save()` merge
    /// this process's changes into newer state written by another process
    /// instead of replacing that newer state with a stale whole-file
    /// snapshot. It advances as soon as a state write succeeds, even if a
    /// later config write fails, because the state change is already durable
    /// and must not be applied again on retry.
    #[serde(skip)]
    pub(crate) loaded_state: Mutex<Option<StateFile>>,

    /// Whether `load()` recovered legacy state fields from `config.toml`.
    /// Such a file still needs one config rewrite even when none of its
    /// stable preferences changed, so the legacy state keys are removed
    /// after they have landed safely in `state.toml`.
    #[serde(skip)]
    pub(crate) loaded_legacy_state: AtomicBool,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<UserConfig>();
};

fn default_true() -> bool {
    true
}

/// `[benchmark]` in `config.toml`: how the machine-level hardware benchmark
/// in `~/.tokensave/benchmark.toml` is used (#752).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchmarkPreferences {
    /// When false, saved benchmark recommendations are ignored and the
    /// benchmark never runs; profiles come from explicit settings or the
    /// built-in default.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// When false, a valid saved result is still used, but a missing or
    /// out-of-date one is not measured again automatically (by `init`).
    /// `tokensave config benchmark` still runs it on request.
    #[serde(default = "default_true")]
    pub auto_run: bool,
}

impl Default for BenchmarkPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_run: true,
        }
    }
}

impl BenchmarkPreferences {
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's skip_serializing_if passes a reference
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `[profiling]` in `config.toml`: the opt-in performance profiler (#754).
/// Recorded aggregates live under `~/.tokensave/profile/`; see
/// [`crate::profile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilingPreferences {
    /// What is collected: `off` (the default), `light` or `detailed`.
    #[serde(default)]
    pub mode: crate::profile::Mode,
    /// Operations at least this slow are counted as slow, per operation.
    #[serde(default = "default_profiling_slow_query_ms")]
    pub slow_query_ms: u64,
    /// Aggregate files older than this many days are deleted at flush time.
    #[serde(default = "default_profiling_retention_days")]
    pub retention_days: u32,
    /// Upper bound on the total size of `~/.tokensave/profile/`; the oldest
    /// files are deleted first when a flush exceeds it.
    #[serde(default = "default_profiling_max_bytes")]
    pub max_bytes: u64,
    /// UNIX timestamp after which `detailed` falls back to `light`, so a
    /// temporary deep-dive cannot stay on indefinitely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detailed_expires_at: Option<i64>,
}

fn default_profiling_slow_query_ms() -> u64 {
    50
}

fn default_profiling_retention_days() -> u32 {
    14
}

fn default_profiling_max_bytes() -> u64 {
    32 * 1024 * 1024
}

impl Default for ProfilingPreferences {
    fn default() -> Self {
        Self {
            mode: crate::profile::Mode::Off,
            slow_query_ms: default_profiling_slow_query_ms(),
            retention_days: default_profiling_retention_days(),
            max_bytes: default_profiling_max_bytes(),
            detailed_expires_at: None,
        }
    }
}

impl ProfilingPreferences {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The global resource settings in `config.toml`, as read by
/// [`resource_preferences`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResourcePreferences {
    pub cpu_usage: Option<crate::cpu::CpuUsage>,
    pub benchmark: BenchmarkPreferences,
}

fn default_watcher_debounce() -> String {
    "2s".to_string()
}

fn default_extraction_timeout_secs() -> u64 {
    60
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            upload_enabled: true,
            pending_upload: 0,
            last_upload_at: 0,
            last_worldwide_total: 0,
            last_worldwide_fetch_at: 0,
            last_flush_attempt_at: 0,
            cached_latest_version: String::new(),
            last_version_check_at: 0,
            last_version_warning_at: 0,
            installed_agents: Vec::new(),
            watcher_debounce: default_watcher_debounce(),
            filesystem_watch_enabled: false,
            cached_country_flags: Vec::new(),
            last_flags_fetch_at: 0,
            last_pricing_fetch_at: 0,
            last_installed_version: String::new(),
            previous_version: String::new(),
            extraction_timeout_secs: default_extraction_timeout_secs(),
            wildcard_permissions: false,
            manage_rules: true,
            manage_permissions: true,
            claude_hooks: true,
            auto_init: true,
            caveman_compatibility: false,
            upgrade_prerelease: false,
            disabled_tool_areas: Vec::new(),
            cpu_usage: None,
            state_dir: None,
            benchmark: BenchmarkPreferences::default(),
            profiling_share_enabled: false,
            profiling_share_asked: false,
            profiling: ProfilingPreferences::default(),
            loaded_config: Mutex::new(None),
            loaded_state: Mutex::new(None),
            loaded_legacy_state: AtomicBool::new(false),
        }
    }
}

/// Stable, dotfile-friendly fields persisted to `config.toml`. Not
/// constructible outside this module (all fields private).
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ConfigFile {
    #[serde(default = "default_true")]
    upload_enabled: bool,
    #[serde(default = "default_watcher_debounce", alias = "daemon_debounce")]
    watcher_debounce: String,
    #[serde(default)]
    filesystem_watch_enabled: bool,
    #[serde(default = "default_extraction_timeout_secs")]
    extraction_timeout_secs: u64,
    #[serde(default)]
    wildcard_permissions: bool,
    #[serde(default = "default_true")]
    manage_rules: bool,
    #[serde(default = "default_true")]
    manage_permissions: bool,
    #[serde(default = "default_true")]
    claude_hooks: bool,
    #[serde(default = "default_true")]
    auto_init: bool,
    #[serde(default)]
    caveman_compatibility: bool,
    #[serde(default)]
    upgrade_prerelease: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disabled_tool_areas: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cpu_usage: Option<crate::cpu::CpuUsage>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    profiling_share_enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    profiling_share_asked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state_dir: Option<String>,
    // Last: a TOML table has to follow the plain keys.
    #[serde(default, skip_serializing_if = "BenchmarkPreferences::is_default")]
    benchmark: BenchmarkPreferences,
    #[serde(default, skip_serializing_if = "ProfilingPreferences::is_default")]
    profiling: ProfilingPreferences,
}

impl ConfigFile {
    /// Extracts the config-owned fields from a `UserConfig` snapshot.
    fn from_config(c: &UserConfig) -> Self {
        Self {
            upload_enabled: c.upload_enabled,
            watcher_debounce: c.watcher_debounce.clone(),
            filesystem_watch_enabled: c.filesystem_watch_enabled,
            extraction_timeout_secs: c.extraction_timeout_secs,
            wildcard_permissions: c.wildcard_permissions,
            manage_rules: c.manage_rules,
            manage_permissions: c.manage_permissions,
            claude_hooks: c.claude_hooks,
            auto_init: c.auto_init,
            caveman_compatibility: c.caveman_compatibility,
            upgrade_prerelease: c.upgrade_prerelease,
            disabled_tool_areas: c.disabled_tool_areas.clone(),
            cpu_usage: c.cpu_usage,
            state_dir: c.state_dir.clone(),
            benchmark: c.benchmark,
            profiling_share_enabled: c.profiling_share_enabled,
            profiling_share_asked: c.profiling_share_asked,
            profiling: c.profiling,
        }
    }
}

/// Volatile, machine-local fields persisted to `state.toml`.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub(crate) struct StateFile {
    #[serde(default)]
    pending_upload: u64,
    #[serde(default)]
    last_upload_at: i64,
    #[serde(default)]
    last_worldwide_total: u64,
    #[serde(default)]
    last_worldwide_fetch_at: i64,
    #[serde(default)]
    last_flush_attempt_at: i64,
    #[serde(default)]
    cached_latest_version: String,
    #[serde(default)]
    last_version_check_at: i64,
    #[serde(default)]
    last_version_warning_at: i64,
    #[serde(default)]
    cached_country_flags: Vec<String>,
    #[serde(default)]
    last_flags_fetch_at: i64,
    #[serde(default)]
    last_pricing_fetch_at: i64,
    #[serde(default)]
    last_installed_version: String,
    #[serde(default)]
    previous_version: String,
    #[serde(default)]
    installed_agents: Vec<String>,
}

impl StateFile {
    fn from_config(c: &UserConfig) -> Self {
        Self {
            pending_upload: c.pending_upload,
            last_upload_at: c.last_upload_at,
            last_worldwide_total: c.last_worldwide_total,
            last_worldwide_fetch_at: c.last_worldwide_fetch_at,
            last_flush_attempt_at: c.last_flush_attempt_at,
            cached_latest_version: c.cached_latest_version.clone(),
            last_version_check_at: c.last_version_check_at,
            last_version_warning_at: c.last_version_warning_at,
            cached_country_flags: c.cached_country_flags.clone(),
            last_flags_fetch_at: c.last_flags_fetch_at,
            last_pricing_fetch_at: c.last_pricing_fetch_at,
            last_installed_version: c.last_installed_version.clone(),
            previous_version: c.previous_version.clone(),
            installed_agents: c.installed_agents.clone(),
        }
    }
}

const LEGACY_STATE_KEYS: &[&str] = &[
    "pending_upload",
    "last_upload_at",
    "last_worldwide_total",
    "last_worldwide_fetch_at",
    "last_flush_attempt_at",
    "cached_latest_version",
    "last_version_check_at",
    "last_version_warning_at",
    "cached_country_flags",
    "last_flags_fetch_at",
    "last_pricing_fetch_at",
    "last_installed_version",
    "previous_version",
    "installed_agents",
];

fn contains_legacy_state(contents: &str) -> bool {
    toml::from_str::<toml::Table>(contents)
        .is_ok_and(|table| LEGACY_STATE_KEYS.iter().any(|key| table.contains_key(*key)))
}

/// Overlays the state fields of `StateFile` onto an in-memory `UserConfig`.
/// State-file values win, since `config` may still be carrying legacy state
/// values recovered from an old mixed `config.toml`.
fn apply_state(config: &mut UserConfig, state: StateFile) {
    config.pending_upload = state.pending_upload;
    config.last_upload_at = state.last_upload_at;
    config.last_worldwide_total = state.last_worldwide_total;
    config.last_worldwide_fetch_at = state.last_worldwide_fetch_at;
    config.last_flush_attempt_at = state.last_flush_attempt_at;
    config.cached_latest_version = state.cached_latest_version;
    config.last_version_check_at = state.last_version_check_at;
    config.last_version_warning_at = state.last_version_warning_at;
    config.cached_country_flags = state.cached_country_flags;
    config.last_flags_fetch_at = state.last_flags_fetch_at;
    config.last_pricing_fetch_at = state.last_pricing_fetch_at;
    config.last_installed_version = state.last_installed_version;
    config.previous_version = state.previous_version;
    config.installed_agents = state.installed_agents;
}

fn merge_counter_delta(base: u64, current: u64, on_disk: u64) -> u64 {
    if current >= base {
        on_disk.saturating_add(current - base)
    } else {
        on_disk.saturating_sub(base - current)
    }
}

fn merge_monotonic(base: i64, current: i64, on_disk: i64) -> i64 {
    if current == base {
        on_disk
    } else {
        current.max(on_disk)
    }
}

fn merge_version_marker(base: &str, current: &str, on_disk: &str) -> String {
    if current == base {
        on_disk.to_string()
    } else if on_disk == base || !crate::cloud::is_newer_version(current, on_disk) {
        current.to_string()
    } else {
        on_disk.to_string()
    }
}

fn merge_installed_agents(base: &[String], current: &[String], on_disk: &[String]) -> Vec<String> {
    let mut merged: Vec<String> = on_disk
        .iter()
        .filter(|agent| !base.contains(agent) || current.contains(agent))
        .cloned()
        .collect();
    for agent in current {
        if !base.contains(agent) && !merged.contains(agent) {
            merged.push(agent.clone());
        }
    }
    merged
}

fn merge_state(base: &StateFile, current: &StateFile, on_disk: &StateFile) -> StateFile {
    let (last_worldwide_total, last_worldwide_fetch_at) =
        if (
            current.last_worldwide_total,
            current.last_worldwide_fetch_at,
        ) == (base.last_worldwide_total, base.last_worldwide_fetch_at)
            || on_disk.last_worldwide_fetch_at > current.last_worldwide_fetch_at
        {
            (
                on_disk.last_worldwide_total,
                on_disk.last_worldwide_fetch_at,
            )
        } else {
            (
                current.last_worldwide_total,
                current.last_worldwide_fetch_at,
            )
        };
    let (cached_latest_version, last_version_check_at) =
        if (
            &current.cached_latest_version,
            current.last_version_check_at,
        ) == (&base.cached_latest_version, base.last_version_check_at)
            || on_disk.last_version_check_at > current.last_version_check_at
        {
            (
                on_disk.cached_latest_version.clone(),
                on_disk.last_version_check_at,
            )
        } else {
            (
                current.cached_latest_version.clone(),
                current.last_version_check_at,
            )
        };
    let (cached_country_flags, last_flags_fetch_at) =
        if (&current.cached_country_flags, current.last_flags_fetch_at)
            == (&base.cached_country_flags, base.last_flags_fetch_at)
            || on_disk.last_flags_fetch_at > current.last_flags_fetch_at
        {
            (
                on_disk.cached_country_flags.clone(),
                on_disk.last_flags_fetch_at,
            )
        } else {
            (
                current.cached_country_flags.clone(),
                current.last_flags_fetch_at,
            )
        };

    StateFile {
        pending_upload: merge_counter_delta(
            base.pending_upload,
            current.pending_upload,
            on_disk.pending_upload,
        ),
        last_upload_at: merge_monotonic(
            base.last_upload_at,
            current.last_upload_at,
            on_disk.last_upload_at,
        ),
        last_worldwide_total,
        last_worldwide_fetch_at,
        last_flush_attempt_at: merge_monotonic(
            base.last_flush_attempt_at,
            current.last_flush_attempt_at,
            on_disk.last_flush_attempt_at,
        ),
        cached_latest_version,
        last_version_check_at,
        last_version_warning_at: merge_monotonic(
            base.last_version_warning_at,
            current.last_version_warning_at,
            on_disk.last_version_warning_at,
        ),
        cached_country_flags,
        last_flags_fetch_at,
        last_pricing_fetch_at: merge_monotonic(
            base.last_pricing_fetch_at,
            current.last_pricing_fetch_at,
            on_disk.last_pricing_fetch_at,
        ),
        last_installed_version: merge_version_marker(
            &base.last_installed_version,
            &current.last_installed_version,
            &on_disk.last_installed_version,
        ),
        previous_version: merge_version_marker(
            &base.previous_version,
            &current.previous_version,
            &on_disk.previous_version,
        ),
        installed_agents: merge_installed_agents(
            &base.installed_agents,
            &current.installed_agents,
            &on_disk.installed_agents,
        ),
    }
}

/// Per-process counter mixed into temp file names so two `write_atomic` calls
/// racing on the same thread-pool (e.g. background MCP work and a shutdown
/// path both saving `UserConfig` around the same time) never pick the same
/// temp path: a bare PID is shared by every call in the process.
static TMP_FILE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Serializes `UserConfig::save()` calls within this process so the
/// state.toml write and the config.toml write of one call are never
/// interleaved with those of another: without this, two same-process savers
/// (e.g. background MCP work racing a shutdown save) could each write one
/// half of the pair, and a subsequent `load()` would combine one caller's
/// state with the other's config into a value neither of them saved. The
/// sidecar file lock below extends the serialization across processes.
static SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Upper bound on symlink hops `resolve_write_target` will follow through a
/// dangling chain before giving up. Generous for any real dotfiles setup
/// (a handful of hops at most) while still bounding a cyclic chain so
/// resolution always terminates.
const MAX_SYMLINK_HOPS: u32 = 40;

/// Resolves the real file `write_atomic` should write to, so it never
/// renames over a symlink and replaces the link itself.
///
/// `canonicalize()` handles the common case (an existing target, possibly
/// through nested symlinks) but errors as soon as any hop doesn't exist —
/// which is true both for a first save (no file, no link) and for a
/// *dangling* chain (one or more links exist, but the file at the end of the
/// chain doesn't yet). Those cases must be told apart: falling back to the
/// path as given would make the rename replace a real link in the chain,
/// breaking a dotfiles setup where the repo copy hasn't been created yet.
/// `symlink_metadata` (which does not follow the link) tells them apart; for
/// each symlink hop we resolve its target via `read_link`, relative to that
/// hop's own parent directory, and keep walking until a hop is not itself a
/// symlink (dangling chain) or `canonicalize` succeeds (the chain turned out
/// to lead to a real file after all), bounded by `MAX_SYMLINK_HOPS` in case
/// the chain cycles back on itself.
///
/// Returns `None` if `MAX_SYMLINK_HOPS` is exhausted: since a straight-line
/// dangling chain always terminates via one of the early returns below (a
/// missing or non-symlink final hop), running out of hops only happens for a
/// cyclic chain, where every hop resolved is itself a live symlink. There is
/// no path in that case that's safe to hand back — whichever link in the
/// cycle we returned, `write_atomic` would rename over it and break it — so
/// the caller must fail the save instead of guessing.
fn resolve_write_target(path: &std::path::Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Some(canon);
    }
    let mut current = path.to_path_buf();
    for _ in 0..MAX_SYMLINK_HOPS {
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            return Some(current);
        };
        if !meta.file_type().is_symlink() {
            return Some(current);
        }
        let Ok(link_target) = std::fs::read_link(&current) else {
            return Some(current);
        };
        current = if link_target.is_absolute() {
            link_target
        } else {
            current
                .parent()
                .map(|parent| parent.join(&link_target))
                .unwrap_or(link_target)
        };
        if let Ok(canon) = std::fs::canonicalize(&current) {
            return Some(canon);
        }
    }
    None
}

/// Replaces `target` with `tmp_path`, for the Windows fallback where
/// `rename` returns `AlreadyExists` instead of replacing an existing
/// destination the way POSIX `rename` does.
///
/// Moves the existing `target` aside to a backup path *first*, rather than
/// deleting it and only then attempting the real rename: if that second
/// rename then fails (full disk, permissions, an antivirus lock, another
/// process holding the file open) the previous approach left `target`
/// deleted for good, losing `state.toml`'s `pending_upload` and installed-
/// agent bookkeeping. Here, a failed replacement restores the backup back to
/// `target` instead, so `target` is never left missing.
fn replace_via_backup(tmp_path: &std::path::Path, target: &std::path::Path, unique: u64) -> bool {
    let backup = target.with_extension(format!("bak.{}.{unique}", std::process::id()));
    if std::fs::rename(target, &backup).is_err() {
        let _ = std::fs::remove_file(tmp_path);
        return false;
    }
    if std::fs::rename(tmp_path, target).is_ok() {
        let _ = std::fs::remove_file(&backup);
        true
    } else {
        let _ = std::fs::rename(&backup, target);
        let _ = std::fs::remove_file(tmp_path);
        false
    }
}

/// Sets `tmp_path`'s permission bits to match `target`'s existing mode before
/// it gets renamed into place, so a save never silently changes the mode a
/// user (or a dotfiles repo) already set on the destination. Falls back to a
/// restrictive `0o600` when `target` doesn't exist yet (first save, or a
/// dangling symlink chain whose end hasn't been created) so a freshly
/// created `config.toml`/`state.toml` is never accidentally world-readable.
///
/// Unix-only: `std::fs::write` creates new files using the process umask
/// (commonly `0o644`), so without this the destination's mode would silently
/// widen to the umask default on every save, undoing e.g. a dotfiles-managed
/// `config.toml` intentionally locked to `0o600`. Windows has no umask
/// equivalent here — new files inherit the parent directory's ACLs and a
/// replacing `rename` doesn't reset them — so there is nothing to fix there.
/// Ownership (uid/gid) is left alone: the temp file is already created by the
/// same user in the same user-owned directory, and changing ownership to
/// someone else would need privileges this process doesn't have.
#[cfg(unix)]
fn set_tmp_file_mode(tmp_path: &std::path::Path, target: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(target).map_or(0o600, |m| m.permissions().mode() & 0o777);
    std::fs::set_permissions(tmp_path, std::fs::Permissions::from_mode(mode)).is_ok()
}

/// Writes `contents` to `path` via a same-directory temp file plus rename,
/// so a crash or a full disk mid-write can't leave `path` truncated or
/// corrupt. The temp file name mixes the process ID with a per-process
/// counter so it is unique per invocation, not just per process.
pub(crate) fn write_atomic(path: &std::path::Path, contents: &str) -> bool {
    #[cfg(test)]
    if TEST_WRITE_FAILURE.with(|cell| cell.borrow().as_deref() == Some(path)) {
        return false;
    }

    // Resolve symlinks (including dangling ones) so we write through them
    // rather than replacing the link with a regular file. Dotfile setups
    // symlink config.toml into a repo; a plain rename-over would detach that
    // symlink and leave the repo copy stale. The temp file is placed next to
    // the *resolved* target so the rename stays on one filesystem (atomic).
    // A cyclic symlink chain has no safe target to resolve to; fail rather
    // than rename over a live link in the cycle.
    let Some(target) = resolve_write_target(path) else {
        return false;
    };
    let unique = TMP_FILE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = target.with_extension(format!("tmp.{}.{unique}", std::process::id()));
    if std::fs::write(&tmp_path, contents).is_err() {
        return false;
    }
    // Set the temp file's mode to match the target's existing mode (or a
    // restrictive default for a new file) before the rename below makes it
    // live, so the destination's permissions are never silently reset to the
    // umask default. Bail out rather than rename a file whose mode we
    // couldn't pin down deliberately.
    #[cfg(unix)]
    if !set_tmp_file_mode(&tmp_path, &target) {
        let _ = std::fs::remove_file(&tmp_path);
        return false;
    }
    match std::fs::rename(&tmp_path, &target) {
        Ok(()) => true,
        // Unlike POSIX rename, Windows' `rename` fails with `AlreadyExists`
        // instead of replacing an existing destination, so every save after
        // the first would otherwise fail here. Scoped to that exact condition
        // so any other rename failure (permissions, full disk, destination is
        // a directory) is reported as a failed save instead of being papered
        // over.
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::AlreadyExists => {
            replace_via_backup(&tmp_path, &target, unique)
        }
        Err(_) => {
            let _ = std::fs::remove_file(&tmp_path);
            false
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_HOME_OVERRIDE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_WRITE_FAILURE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Points `config_path()`/`state_path()` at a test-controlled directory for
/// the current thread only, so tests can run in parallel without racing over
/// process-global state (e.g. the `HOME` environment variable).
#[cfg(test)]
fn set_test_home_dir(dir: Option<PathBuf>) {
    TEST_HOME_OVERRIDE.with(|cell| *cell.borrow_mut() = dir);
}

/// Makes `write_atomic()` fail for one exact test-controlled path.
#[cfg(test)]
fn set_test_write_failure(path: Option<PathBuf>) {
    TEST_WRITE_FAILURE.with(|cell| *cell.borrow_mut() = path);
}

/// Returns the machine configuration directory. An explicit absolute
/// override takes precedence over the home shared with agent integrations.
fn tokensave_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        if let Some(dir) = TEST_HOME_OVERRIDE.with(|cell| cell.borrow().clone()) {
            return Some(dir);
        }
    }
    std::env::var_os("TOKENSAVE_USER_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| crate::agents::home_dir().map(|home| home.join(crate::config::TOKENSAVE_DIR)))
}

/// Returns the path to the config file: `~/.tokensave/config.toml`.
pub fn config_path() -> Option<PathBuf> {
    tokensave_dir().map(|d| d.join("config.toml"))
}

/// Returns the path to the machine-local state file: `~/.tokensave/state.toml`.
pub fn state_path() -> Option<PathBuf> {
    tokensave_dir().map(|d| d.join("state.toml"))
}

/// Returns the path to the machine-level hardware benchmark cache:
/// `~/.tokensave/benchmark.toml` (#752).
pub fn benchmark_path() -> Option<PathBuf> {
    tokensave_dir().map(|d| d.join("benchmark.toml"))
}

/// Reads the global resource settings straight from `config.toml`.
///
/// Opening a project calls this, so unlike [`UserConfig::load`] it takes no
/// lock, merges no state and never moves a corrupt file aside: it only
/// reads. A missing or unparseable file yields the defaults; the next
/// `load()` preserves a corrupt file as usual. Writes replace the file by
/// rename, so an unlocked read never sees a partial file.
pub fn resource_preferences() -> ResourcePreferences {
    let parsed = config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok());
    parsed.map_or_else(ResourcePreferences::default, |file| ResourcePreferences {
        cpu_usage: file.cpu_usage,
        benchmark: file.benchmark,
    })
}

/// Returns the directory holding the profiler's aggregate files:
/// `~/.tokensave/profile/` (#754).
pub fn profile_dir() -> Option<PathBuf> {
    tokensave_dir().map(|d| d.join("profile"))
}

/// Reads the `[profiling]` table straight from `config.toml`, with the same
/// lock-free, read-only semantics as [`resource_preferences`]: a missing or
/// unparseable file yields the defaults (profiling off).
pub fn profiling_preferences() -> ProfilingPreferences {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok())
        .map(|file| file.profiling)
        .unwrap_or_default()
}

/// Sharing consent, read without state migration or writes. Invalid config denies sharing.
pub fn profiling_sharing_consent() -> bool {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|text| toml::from_str::<ConfigFile>(&text).ok())
        .is_some_and(|config| config.profiling_share_enabled)
}

/// The `auto_init` setting in `config.toml` (#876), read without the side
/// effects of [`UserConfig::load`]. A missing or unparseable file means the
/// default, `true`.
pub fn auto_init_setting() -> bool {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok())
        .is_none_or(|file| file.auto_init)
}

/// The `caveman_compatibility` setting in `config.toml` (#797), read without
/// the side effects of [`UserConfig::load`]. A missing or unparseable file
/// means the default, `false`.
pub fn caveman_compatibility_setting() -> bool {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok())
        .is_some_and(|file| file.caveman_compatibility)
}

/// The `upgrade_prerelease` setting in `config.toml` (#1319), read without
/// the side effects of [`UserConfig::load`]. A missing or unparseable file
/// means the default, `false`.
pub fn upgrade_prerelease_setting() -> bool {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok())
        .is_some_and(|file| file.upgrade_prerelease)
}

/// The `disabled_tool_areas` setting in `config.toml`, read without the side
/// effects of [`UserConfig::load`]. A missing or unparseable file means the
/// default: no area is turned off.
pub fn disabled_tool_areas_setting() -> Vec<String> {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|contents| toml::from_str::<ConfigFile>(&contents).ok())
        .map(|file| file.disabled_tool_areas)
        .unwrap_or_default()
}

pub(crate) const CONFIG_LOCK_FILENAME: &str = "config.toml.lock";

/// Returns the path to the advisory lock guarding `config.toml`'s
/// read-modify-write span in `save()` (see `merge_config_file`'s doc
/// comment). A distinct sidecar path rather than locking `config.toml`
/// itself, since `write_atomic` replaces that file by renaming a temp file
/// over it, and holding an OS lock on a file across it being renamed away
/// out from under the lock is not portable.
fn config_lock_path() -> Option<PathBuf> {
    tokensave_dir().map(|d| d.join(CONFIG_LOCK_FILENAME))
}

/// Moves an unparseable `config.toml`/`state.toml` aside rather than leaving
/// it where a later `save()` would overwrite it in place. Best-effort: if the
/// rename itself fails there is nothing more to do without risking the save
/// path. The backup name mixes a timestamp, PID, and the shared temp-file
/// counter so repeated corruption (or concurrent callers hitting it at once)
/// never collide on the same backup path.
///
/// Resolves symlinks via `resolve_write_target` first and renames the
/// resolved *target* rather than `path` itself: `rename` on a symlink moves
/// the link, not its target, which would silently detach a dotfiles-managed
/// `config.toml -> ~/dotfiles/config.toml` symlink (leaving the real corrupt
/// content behind, unmoved, at the old target, while `path` starts pointing
/// at a backup that still resolves right back to that same untouched file)
/// instead of preserving the content and clearing it. Renaming the resolved
/// target instead leaves `path`'s symlink chain intact but dangling, which
/// `write_atomic` already knows how to write through on the next `save()`
/// (the same case as a freshly cloned, still-empty dotfiles repo).
fn preserve_corrupt_file(path: &std::path::Path) {
    let target = resolve_write_target(path).unwrap_or_else(|| path.to_path_buf());
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let unique = TMP_FILE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let backup = target.with_extension(format!(
        "toml.corrupt.{timestamp}.{}.{unique}",
        std::process::id()
    ));
    let _ = std::fs::rename(&target, backup);
}

/// Opens (creating if needed) and exclusively locks `config_lock_path()`,
/// returning the held file handle. `load()` remains best-effort when the lock
/// is unavailable so read-only installations can still inspect their config;
/// `save()` requires the lock and fails rather than performing an unsafe
/// cross-process write.
fn lock_config_file() -> Option<std::fs::File> {
    let f = config_lock_path().and_then(|p| {
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(p)
            .ok()
    })?;
    f.lock_exclusive().ok()?;
    Some(f)
}

impl UserConfig {
    /// Read a diagnostic snapshot without creating locks, recovering files,
    /// or changing state. Config and state can reflect separate atomic saves.
    pub(crate) fn read_for_doctor() -> Self {
        let mut config = config_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| toml::from_str::<Self>(&text).ok())
            .unwrap_or_default();
        if let Some(state) = state_path()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| toml::from_str::<StateFile>(&text).ok())
        {
            apply_state(&mut config, state);
        }
        config
    }

    /// Loads the config from `~/.tokensave/config.toml`, overlaying any
    /// machine-local state found in `~/.tokensave/state.toml`. Returns
    /// defaults if both files are missing or unreadable.
    ///
    /// Legacy installs that still have state fields mixed into a single
    /// `config.toml` (pre-split) recover those values here since `config.toml`
    /// is parsed into the full `UserConfig`; the next `save()` writes them out
    /// to `state.toml` and strips them from `config.toml`.
    ///
    /// Reads both files under `SAVE_LOCK` (see `save()`'s doc comment) so a
    /// concurrent same-process `save()` can't land between the config.toml
    /// read and the state.toml read — without this, `load()` could return a
    /// config.toml snapshot from before a save paired with a state.toml
    /// snapshot from after it, mixing two callers' writes into one object
    /// that neither of them saved.
    ///
    /// The config.toml read, parse, and (on a parse failure) corrupt-file
    /// preservation happen under the same cross-process `config_lock_path()`
    /// lock `save()` holds around its own read-merge-write: without it, a
    /// concurrent `save()` could successfully replace a corrupt config.toml
    /// with a valid one in the gap between this read and the conditional
    /// rename below, and `preserve_corrupt_file` would then move that brand
    /// new valid file aside instead of the corrupt content it was actually
    /// meant to preserve — silently losing the concurrent write and leaving
    /// `load()` returning defaults.
    pub fn load() -> Self {
        let _guard = SAVE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let config_p = config_path();
        let config_lock = lock_config_file();
        // Read raw bytes rather than `read_to_string`: a `String`-returning
        // read fails identically for "file doesn't exist" and "file exists
        // but isn't valid UTF-8", which would silently skip the
        // corrupt-file preservation below for a byte-corrupted config.toml
        // exactly the way an unparseable-but-valid-UTF-8 one used to before
        // that preservation existed.
        let raw = config_p.as_ref().and_then(|p| std::fs::read(p).ok());
        let config_text = raw
            .as_ref()
            .and_then(|bytes| std::str::from_utf8(bytes).ok());
        let parsed = config_text.and_then(|contents| toml::from_str::<Self>(contents).ok());
        let mut base: Self = if let Some(mut cfg) = parsed {
            // Record what this process saw for the config-owned fields, so a
            // later save() in this process can tell which of them it
            // actually changed (see `save()`).
            cfg.loaded_config = Mutex::new(Some(ConfigFile::from_config(&cfg)));
            cfg.loaded_legacy_state.store(
                config_text.is_some_and(contains_legacy_state),
                Ordering::Relaxed,
            );
            cfg
        } else {
            // config.toml exists but is unusable -- either invalid UTF-8 or
            // valid UTF-8 that doesn't parse as TOML (manual edit, filesystem
            // corruption, a future incompatible format). Falling back to
            // defaults without preserving the original file would let the
            // very next routine save() overwrite it in place with those
            // defaults, permanently losing preferences like
            // wildcard_permissions. Move it aside instead, mirroring
            // state.toml's handling below. Only do this when the file was
            // actually present (`raw.is_some()`) -- a missing or unreadable
            // file must still fall back to defaults silently, with nothing
            // to preserve.
            if raw.is_some() {
                if let Some(p) = &config_p {
                    preserve_corrupt_file(p);
                }
            }
            Self::default()
        };
        if let Some(state_p) = state_path() {
            // Read raw bytes rather than `read_to_string`, for the same
            // reason as the config.toml read above: invalid UTF-8 must be
            // preserved like any other unusable state.toml, not silently
            // skipped as if the file were missing.
            if let Ok(bytes) = std::fs::read(&state_p) {
                match std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|contents| toml::from_str::<StateFile>(contents).ok())
                {
                    Some(state) => {
                        apply_state(&mut base, state.clone());
                        base.loaded_state = Mutex::new(Some(state));
                    }
                    // state.toml exists but is unusable -- either invalid
                    // UTF-8 or valid UTF-8 that doesn't parse (manual edit,
                    // filesystem corruption, a future incompatible format).
                    // `base` falls back to defaults for the fields it can't
                    // recover; without preserving the original file, the very
                    // next routine save() would overwrite it in place with
                    // those defaults, permanently losing pending_upload,
                    // installed_agents, and every cached timestamp. Move it
                    // aside instead so the original content survives on disk
                    // for manual recovery even after later saves write a
                    // fresh state.toml at the original path.
                    None => preserve_corrupt_file(&state_p),
                }
            }
        }

        // Keep the compatibility lock held across both reads. `save()` has
        // always held this same lock while writing state.toml and config.toml,
        // so extending load's critical section prevents a reader from
        // combining files from opposite sides of another process's save.
        if let Some(f) = &config_lock {
            let _ = f.unlock();
        }

        base
    }

    /// Saves the config to `~/.tokensave/config.toml` and `~/.tokensave/state.toml`.
    /// Best-effort. Returns true only if both files were saved successfully.
    ///
    /// The two files are written under `SAVE_LOCK`, so same-process callers
    /// (e.g. background MCP work racing a shutdown save) never interleave
    /// their writes. The existing `config.toml.lock` sidecar guards the full
    /// state/config read-merge-write transaction across processes as well.
    /// Stable preferences are only rewritten when this instance changed one
    /// (or a legacy migration is pending); state fields are merged against
    /// their own load/save baseline so stale processes preserve newer state
    /// and pending-token deltas accumulate rather than overwrite each other.
    /// If state succeeds but a required config write fails, the method
    /// returns false but records the durable state boundary internally so a
    /// retry remains idempotent.
    pub fn save(&self) -> bool {
        let Some(config_path) = config_path() else {
            return false;
        };
        let Some(state_path) = state_path() else {
            return false;
        };
        if let Some(parent) = config_path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return false;
            }
        }

        // Serialize the pair of writes against other same-process saves (see
        // SAVE_LOCK doc comment) so no other thread's save can land between
        // the state.toml and config.toml writes below.
        let _guard = SAVE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // This existing sidecar is the compatibility lock used by releases
        // that introduced config merging. Require it for saves and hold it
        // across both files, so stale processes cannot overwrite newer state
        // while still participating in the same lock protocol.
        let Some(lock_file) = lock_config_file() else {
            return false;
        };

        let Some(state_file) = self.merge_state_file() else {
            let _ = lock_file.unlock();
            return false;
        };
        let Ok(state_contents) = toml::to_string_pretty(&state_file) else {
            let _ = lock_file.unlock();
            return false;
        };

        // `None` means no stable preference changed and no legacy migration
        // is pending. In that overwhelmingly common state-only save path,
        // leave config.toml byte-for-byte untouched.
        let Ok(config_file) = self.merge_config_file() else {
            let _ = lock_file.unlock();
            return false;
        };
        let config_contents = if let Some(config) = config_file.as_ref() {
            let Ok(contents) = toml::to_string_pretty(config) else {
                let _ = lock_file.unlock();
                return false;
            };
            Some(contents)
        } else {
            None
        };

        // Write state.toml first: if it fails, config.toml is left untouched
        // (still holding any legacy state fields recovered from a pre-split
        // install), so a failed save never loses state that only lived in
        // config.toml a moment ago.
        if !write_atomic(&state_path, &state_contents) {
            let _ = lock_file.unlock();
            return false;
        }

        // The state write is already durable even if the config write below
        // fails. Advance this baseline at that durability boundary so a
        // retry does not apply the same pending-token delta a second time.
        // Keep it in this instance's own value frame, just like the config
        // baseline below, so later mutations are measured from the values
        // this process actually persisted.
        *self
            .loaded_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(StateFile::from_config(self));

        if config_contents
            .as_deref()
            .is_some_and(|contents| !write_atomic(&config_path, contents))
        {
            let _ = lock_file.unlock();
            return false;
        }

        let _ = lock_file.unlock();

        // Advance the baseline to this process's own in-memory values --
        // NOT `config_file`, which for an untouched field holds whatever
        // was just read off disk (possibly written by another process).
        // `merge_config_file()` decides "did this process change this
        // field?" by comparing `self` against this baseline, so the
        // baseline must live in that same frame of reference. Advancing
        // it to `config_file` instead would, on this process's *next*
        // save, compare its still-unchanged `self` field against the
        // disk value just absorbed into the baseline, see a mismatch,
        // and wrongly treat that external change as if this process had
        // just made it -- reverting it right back.
        *self
            .loaded_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(ConfigFile::from_config(self));
        self.loaded_legacy_state.store(false, Ordering::Relaxed);

        true
    }

    /// Builds the `ConfigFile` to write to disk: for each config-owned field
    /// this process left unchanged since its `load()` (or its most recent
    /// successful `save()` — see the baseline advance there), keeps whatever
    /// is currently on disk (which may have been written by another
    /// tokensave process in the meantime) instead of overwriting it with
    /// this process's now-stale snapshot; for a field this process did
    /// change, its value wins regardless of what's on disk. Falls back to
    /// writing this process's own values verbatim when there's no baseline
    /// to merge against (fresh config, or a test-constructed value). Once a
    /// baseline exists, a required reread failure aborts the save instead of
    /// treating the stale in-memory snapshot as authoritative.
    ///
    /// Callers must hold `config_lock_path()`'s cross-process lock around
    /// this read and the subsequent `config.toml` write (see `save()`):
    /// otherwise two processes could both read the same pre-write on-disk
    /// state here and each merge against it, and whichever writes last would
    /// silently discard the other's update even though neither touched the
    /// same field.
    fn merge_config_file(&self) -> Result<Option<ConfigFile>, ()> {
        let self_file = ConfigFile::from_config(self);

        let baseline = self
            .loaded_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(base) = baseline.as_ref() else {
            return Ok(Some(self_file));
        };

        let changed = self.upload_enabled != base.upload_enabled
            || self.watcher_debounce != base.watcher_debounce
            || self.filesystem_watch_enabled != base.filesystem_watch_enabled
            || self.extraction_timeout_secs != base.extraction_timeout_secs
            || self.wildcard_permissions != base.wildcard_permissions
            || self.manage_rules != base.manage_rules
            || self.manage_permissions != base.manage_permissions
            || self.claude_hooks != base.claude_hooks
            || self.auto_init != base.auto_init
            || self.caveman_compatibility != base.caveman_compatibility
            || self.upgrade_prerelease != base.upgrade_prerelease
            || self.disabled_tool_areas != base.disabled_tool_areas
            || self.cpu_usage != base.cpu_usage
            || self.state_dir != base.state_dir
            || self.benchmark != base.benchmark
            || self.profiling_share_enabled != base.profiling_share_enabled
            || self.profiling_share_asked != base.profiling_share_asked
            || self.profiling != base.profiling;
        if !changed && !self.loaded_legacy_state.load(Ordering::Relaxed) {
            return Ok(None);
        }

        // Once a baseline exists, a missing, unreadable, or newly invalid
        // config is not permission to restore the stale in-memory snapshot.
        // Fail closed and leave the current path untouched.
        let contents = config_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .ok_or(())?;
        let on_disk = toml::from_str::<ConfigFile>(&contents).map_err(|_| ())?;

        Ok(Some(ConfigFile {
            upload_enabled: if self.upload_enabled == base.upload_enabled {
                on_disk.upload_enabled
            } else {
                self.upload_enabled
            },
            watcher_debounce: if self.watcher_debounce == base.watcher_debounce {
                on_disk.watcher_debounce
            } else {
                self.watcher_debounce.clone()
            },
            filesystem_watch_enabled: if self.filesystem_watch_enabled
                == base.filesystem_watch_enabled
            {
                on_disk.filesystem_watch_enabled
            } else {
                self.filesystem_watch_enabled
            },
            extraction_timeout_secs: if self.extraction_timeout_secs == base.extraction_timeout_secs
            {
                on_disk.extraction_timeout_secs
            } else {
                self.extraction_timeout_secs
            },
            wildcard_permissions: if self.wildcard_permissions == base.wildcard_permissions {
                on_disk.wildcard_permissions
            } else {
                self.wildcard_permissions
            },
            manage_rules: if self.manage_rules == base.manage_rules {
                on_disk.manage_rules
            } else {
                self.manage_rules
            },
            manage_permissions: if self.manage_permissions == base.manage_permissions {
                on_disk.manage_permissions
            } else {
                self.manage_permissions
            },
            claude_hooks: if self.claude_hooks == base.claude_hooks {
                on_disk.claude_hooks
            } else {
                self.claude_hooks
            },
            auto_init: if self.auto_init == base.auto_init {
                on_disk.auto_init
            } else {
                self.auto_init
            },
            caveman_compatibility: if self.caveman_compatibility == base.caveman_compatibility {
                on_disk.caveman_compatibility
            } else {
                self.caveman_compatibility
            },
            upgrade_prerelease: if self.upgrade_prerelease == base.upgrade_prerelease {
                on_disk.upgrade_prerelease
            } else {
                self.upgrade_prerelease
            },
            disabled_tool_areas: if self.disabled_tool_areas == base.disabled_tool_areas {
                on_disk.disabled_tool_areas
            } else {
                self.disabled_tool_areas.clone()
            },
            cpu_usage: if self.cpu_usage == base.cpu_usage {
                on_disk.cpu_usage
            } else {
                self.cpu_usage
            },
            state_dir: if self.state_dir == base.state_dir {
                on_disk.state_dir
            } else {
                self.state_dir.clone()
            },
            benchmark: if self.benchmark == base.benchmark {
                on_disk.benchmark
            } else {
                self.benchmark
            },
            profiling_share_enabled: if self.profiling_share_enabled == base.profiling_share_enabled
            {
                on_disk.profiling_share_enabled
            } else {
                self.profiling_share_enabled
            },
            profiling_share_asked: if self.profiling_share_asked == base.profiling_share_asked {
                on_disk.profiling_share_asked
            } else {
                self.profiling_share_asked
            },
            profiling: if self.profiling == base.profiling {
                on_disk.profiling
            } else {
                self.profiling
            },
        }))
    }

    /// Merges state changes made by this instance into the latest state on
    /// disk. The caller holds the compatibility file lock, so the reread and
    /// subsequent write form one cross-process transaction.
    fn merge_state_file(&self) -> Option<StateFile> {
        let self_file = StateFile::from_config(self);
        let baseline = self
            .loaded_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let Some(base) = baseline.as_ref() else {
            return Some(self_file);
        };

        let state_path = state_path()?;
        let on_disk = match std::fs::read_to_string(state_path) {
            Ok(contents) => toml::from_str::<StateFile>(&contents).ok()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => StateFile::default(),
            Err(_) => return None,
        };

        Some(merge_state(base, &self_file, &on_disk))
    }

    /// Returns true if this is a fresh config (file did not exist before).
    pub fn is_fresh() -> bool {
        config_path().is_none_or(|p| !p.exists())
    }
}

/// Parse a human-readable duration string like "500ms", "15s" or "1m" into a
/// Duration. A bare number is seconds.
pub fn parse_duration(s: &str) -> Option<std::time::Duration> {
    let s = s.trim();
    if let Some(millis) = s.strip_suffix("ms") {
        millis
            .trim()
            .parse::<u64>()
            .ok()
            .map(std::time::Duration::from_millis)
    } else if let Some(secs) = s.strip_suffix('s') {
        secs.trim()
            .parse::<u64>()
            .ok()
            .map(std::time::Duration::from_secs)
    } else if let Some(mins) = s.strip_suffix('m') {
        mins.trim()
            .parse::<u64>()
            .ok()
            .map(|m| std::time::Duration::from_secs(m * 60))
    } else {
        s.parse::<u64>().ok().map(std::time::Duration::from_secs)
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::duration_suboptimal_units
)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parse_duration_seconds() {
        assert_eq!(parse_duration("15s"), Some(Duration::from_secs(15)));
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration(" 5s "), Some(Duration::from_secs(5)));
    }

    #[test]
    fn parse_duration_minutes() {
        assert_eq!(parse_duration("1m"), Some(Duration::from_secs(60)));
        assert_eq!(parse_duration("2m"), Some(Duration::from_secs(120)));
    }

    #[test]
    fn parse_duration_milliseconds() {
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration(" 250 ms "), Some(Duration::from_millis(250)));
        assert_eq!(parse_duration("xms"), None);
    }

    #[test]
    fn filesystem_watch_is_off_by_default() {
        assert!(!UserConfig::default().filesystem_watch_enabled);
        let cfg: UserConfig = toml::from_str("").unwrap();
        assert!(!cfg.filesystem_watch_enabled);
        let cfg: UserConfig = toml::from_str("filesystem_watch_enabled = true").unwrap();
        assert!(cfg.filesystem_watch_enabled);
    }

    #[test]
    fn parse_duration_bare_number() {
        assert_eq!(parse_duration("10"), Some(Duration::from_secs(10)));
    }

    #[test]
    fn parse_duration_invalid() {
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(parse_duration(""), None);
        assert_eq!(parse_duration("1h"), None);
    }

    struct TestHome {
        _dir: tempfile::TempDir,
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            set_test_write_failure(None);
            set_test_home_dir(None);
        }
    }

    fn test_home() -> TestHome {
        let dir = tempfile::tempdir().expect("tempdir");
        set_test_home_dir(Some(dir.path().to_path_buf()));
        TestHome { _dir: dir }
    }

    fn sample_config() -> UserConfig {
        UserConfig {
            upload_enabled: false,
            pending_upload: 42,
            last_upload_at: 100,
            last_worldwide_total: 999,
            last_worldwide_fetch_at: 200,
            last_flush_attempt_at: 300,
            cached_latest_version: "1.2.3".to_string(),
            last_version_check_at: 400,
            last_version_warning_at: 500,
            installed_agents: vec!["claude".to_string(), "cursor".to_string()],
            watcher_debounce: "5s".to_string(),
            filesystem_watch_enabled: true,
            cached_country_flags: vec!["us".to_string(), "cz".to_string()],
            last_flags_fetch_at: 600,
            last_pricing_fetch_at: 700,
            last_installed_version: "1.2.2".to_string(),
            previous_version: "1.2.1".to_string(),
            extraction_timeout_secs: 30,
            wildcard_permissions: true,
            manage_rules: false,
            manage_permissions: false,
            claude_hooks: false,
            auto_init: false,
            caveman_compatibility: true,
            upgrade_prerelease: true,
            disabled_tool_areas: vec!["memory".to_string()],
            cpu_usage: Some(crate::cpu::CpuUsage::Low),
            state_dir: Some("~/tokensave-state".to_string()),
            benchmark: BenchmarkPreferences {
                enabled: true,
                auto_run: false,
            },
            profiling_share_enabled: false,
            profiling_share_asked: false,
            profiling: ProfilingPreferences::default(),
            loaded_config: Mutex::new(None),
            loaded_state: Mutex::new(None),
            loaded_legacy_state: AtomicBool::new(false),
        }
    }

    /// #919: `state_dir` is read by `state_dir`, not through this struct, so
    /// a save that rewrites `config.toml` for another preference must keep it.
    #[test]
    fn state_dir_survives_saving_another_preference() {
        let _home = test_home();
        let path = config_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "state_dir = \"/srv/tokensave-state\"\n").unwrap();

        let mut config = UserConfig::load();
        assert_eq!(config.state_dir.as_deref(), Some("/srv/tokensave-state"));
        config.manage_rules = false;
        assert!(config.save());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("state_dir = \"/srv/tokensave-state\""),
            "{text}"
        );
        assert!(text.contains("manage_rules = false"), "{text}");
    }

    #[test]
    fn resource_preferences_round_trip_and_read_only_accessor() {
        let _home = test_home();
        assert_eq!(resource_preferences(), ResourcePreferences::default());

        let config = sample_config();
        assert!(config.save());
        let loaded = UserConfig::load();
        assert_eq!(loaded.cpu_usage, Some(crate::cpu::CpuUsage::Low));
        assert!(loaded.benchmark.enabled && !loaded.benchmark.auto_run);
        assert_eq!(
            resource_preferences(),
            ResourcePreferences {
                cpu_usage: Some(crate::cpu::CpuUsage::Low),
                benchmark: BenchmarkPreferences {
                    enabled: true,
                    auto_run: false,
                },
            }
        );
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(text.contains("cpu_usage = \"low\""), "{text}");
        assert!(text.contains("[benchmark]"), "{text}");
    }

    #[test]
    fn auto_init_defaults_on_and_round_trips() {
        let _home = test_home();
        assert!(auto_init_setting(), "no config.toml means the default");
        assert!(UserConfig::default().auto_init);

        assert!(sample_config().save());
        assert!(!UserConfig::load().auto_init);
        assert!(!auto_init_setting());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(text.contains("auto_init = false"), "{text}");
    }

    #[test]
    fn upgrade_prerelease_defaults_off_and_round_trips() {
        let _home = test_home();
        assert!(!upgrade_prerelease_setting(), "no config.toml means off");
        assert!(!UserConfig::default().upgrade_prerelease);

        assert!(sample_config().save());
        assert!(UserConfig::load().upgrade_prerelease);
        assert!(upgrade_prerelease_setting());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(text.contains("upgrade_prerelease = true"), "{text}");
        let state = std::fs::read_to_string(state_path().unwrap()).unwrap();
        assert!(!state.contains("upgrade_prerelease"), "{state}");
    }

    #[test]
    fn caveman_compatibility_defaults_off_and_round_trips() {
        let _home = test_home();
        assert!(!caveman_compatibility_setting(), "no config.toml means off");
        assert!(!UserConfig::default().caveman_compatibility);

        assert!(sample_config().save());
        assert!(UserConfig::load().caveman_compatibility);
        assert!(caveman_compatibility_setting());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(text.contains("caveman_compatibility = true"), "{text}");
        let state = std::fs::read_to_string(state_path().unwrap()).unwrap();
        assert!(!state.contains("caveman_compatibility"), "{state}");
    }

    #[test]
    fn disabled_tool_areas_default_empty_and_round_trip() {
        let _home = test_home();
        assert_eq!(disabled_tool_areas_setting(), Vec::<String>::new());
        assert_eq!(
            UserConfig::default().disabled_tool_areas,
            Vec::<String>::new()
        );

        // An empty list is not written.
        assert!(UserConfig::load().save());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(!text.contains("disabled_tool_areas"), "{text}");

        assert!(sample_config().save());
        assert_eq!(UserConfig::load().disabled_tool_areas, ["memory"]);
        assert_eq!(disabled_tool_areas_setting(), ["memory"]);
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(
            text.contains(r#"disabled_tool_areas = ["memory"]"#),
            "{text}"
        );
        let state = std::fs::read_to_string(state_path().unwrap()).unwrap();
        assert!(!state.contains("disabled_tool_areas"), "{state}");
    }

    #[test]
    fn disabled_tool_areas_survive_a_concurrent_stale_save() {
        let _home = test_home();
        assert!(UserConfig::load().save());
        let stale = UserConfig::load();
        let mut changed = UserConfig::load();
        changed.disabled_tool_areas = vec!["memory".to_string()];
        assert!(changed.save());
        let mut stale = stale;
        stale.upload_enabled = !stale.upload_enabled;
        assert!(stale.save());
        assert_eq!(UserConfig::load().disabled_tool_areas, ["memory"]);
    }

    #[test]
    fn caveman_compatibility_survives_a_concurrent_stale_save() {
        let _home = test_home();
        assert!(UserConfig::load().save());
        let stale = UserConfig::load();
        let mut changed = UserConfig::load();
        changed.caveman_compatibility = true;
        assert!(changed.save());
        let mut stale = stale;
        stale.upload_enabled = !stale.upload_enabled;
        assert!(stale.save());
        assert!(UserConfig::load().caveman_compatibility);
    }

    #[test]
    fn default_resource_preferences_are_not_written() {
        let _home = test_home();
        let config = UserConfig {
            upload_enabled: false,
            ..UserConfig::default()
        };
        assert!(config.save());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(!text.contains("cpu_usage"), "{text}");
        assert!(!text.contains("benchmark"), "{text}");
    }

    #[test]
    fn unparseable_config_gives_default_resource_preferences_and_is_left_alone() {
        let _home = test_home();
        let path = config_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "cpu_usage = \"turbo\"\n").unwrap();
        assert_eq!(resource_preferences(), ResourcePreferences::default());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "cpu_usage = \"turbo\"\n",
            "the read-only accessor must not move or rewrite the file"
        );
    }

    #[test]
    fn concurrent_benchmark_preference_change_survives_unrelated_save() {
        let _home = test_home();
        assert!(UserConfig::default().save());
        let stale = UserConfig::load();

        let mut other = UserConfig::load();
        other.benchmark.auto_run = false;
        other.cpu_usage = Some(crate::cpu::CpuUsage::Performance);
        assert!(other.save());

        let mut stale = stale;
        stale.wildcard_permissions = true;
        assert!(stale.save());

        let reloaded = UserConfig::load();
        assert!(reloaded.wildcard_permissions);
        assert!(!reloaded.benchmark.auto_run);
        assert_eq!(reloaded.cpu_usage, Some(crate::cpu::CpuUsage::Performance));
    }

    #[test]
    fn sharing_consent_round_trips_and_is_independent() {
        let _home = test_home();
        assert!(!profiling_sharing_consent());
        let mut config = UserConfig::load();
        config.upload_enabled = true;
        config.profiling.mode = crate::profile::Mode::Light;
        assert!(config.save());
        assert!(!profiling_sharing_consent());
        config.profiling_share_enabled = true;
        config.profiling_share_asked = true;
        config.upload_enabled = false;
        assert!(config.save());
        assert!(profiling_sharing_consent());
        let loaded = UserConfig::load();
        assert!(!loaded.upload_enabled);
        assert!(loaded.profiling_share_asked);
    }

    #[test]
    fn stale_profiling_save_cannot_restore_revoked_consent() {
        let _home = test_home();
        let mut original = UserConfig::load();
        original.profiling_share_enabled = true;
        assert!(original.save());
        let mut stale = UserConfig::load();
        let mut revoke = UserConfig::load();
        revoke.profiling_share_enabled = false;
        assert!(revoke.save());
        stale.profiling.mode = crate::profile::Mode::Light;
        assert!(stale.save());
        assert!(!profiling_sharing_consent());
        assert_eq!(
            UserConfig::load().profiling.mode,
            crate::profile::Mode::Light
        );
    }

    #[test]
    fn corrupt_sharing_config_denies_consent_without_rewriting_it() {
        let _home = test_home();
        let path = config_path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "invalid = [").unwrap();
        assert!(!profiling_sharing_consent());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "invalid = [");
    }

    #[test]
    fn profiling_preferences_default_off_and_are_not_written() {
        let _home = test_home();
        assert_eq!(profiling_preferences(), ProfilingPreferences::default());
        assert_eq!(profiling_preferences().mode, crate::profile::Mode::Off);
        assert!(UserConfig::default().save());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(!text.contains("profiling"), "{text}");
    }

    #[test]
    fn profiling_preferences_round_trip() {
        let _home = test_home();
        let mut config = UserConfig::default();
        config.profiling.mode = crate::profile::Mode::Detailed;
        config.profiling.slow_query_ms = 20;
        config.profiling.detailed_expires_at = Some(1_700_000_000);
        assert!(config.save());
        let text = std::fs::read_to_string(config_path().unwrap()).unwrap();
        assert!(text.contains("[profiling]"), "{text}");
        assert!(text.contains("mode = \"detailed\""), "{text}");
        assert_eq!(UserConfig::load().profiling, config.profiling);
        assert_eq!(profiling_preferences(), config.profiling);
    }

    #[test]
    fn concurrent_profiling_change_survives_unrelated_save() {
        let _home = test_home();
        assert!(UserConfig::default().save());
        let mut stale = UserConfig::load();

        let mut other = UserConfig::load();
        other.profiling.mode = crate::profile::Mode::Light;
        assert!(other.save());

        stale.wildcard_permissions = true;
        assert!(stale.save());

        let reloaded = UserConfig::load();
        assert!(reloaded.wildcard_permissions);
        assert_eq!(reloaded.profiling.mode, crate::profile::Mode::Light);
    }

    #[test]
    fn profiling_consent_is_independent_of_counter_upload() {
        let _home = test_home();
        let config = UserConfig::default();
        assert!(config.upload_enabled);
        assert_eq!(config.profiling.mode, crate::profile::Mode::Off);
    }

    #[test]
    fn benchmark_cache_lives_next_to_config() {
        let _home = test_home();
        let config = config_path().unwrap();
        let benchmark = benchmark_path().unwrap();
        assert_eq!(benchmark.parent(), config.parent());
        assert_eq!(
            benchmark.file_name().and_then(|n| n.to_str()),
            Some("benchmark.toml")
        );
    }

    #[test]
    fn round_trip_save_and_load() {
        let _home = test_home();
        let config = sample_config();
        assert!(config.save());

        let loaded = UserConfig::load();
        assert_eq!(loaded.upload_enabled, config.upload_enabled);
        assert_eq!(loaded.pending_upload, config.pending_upload);
        assert_eq!(loaded.last_upload_at, config.last_upload_at);
        assert_eq!(loaded.last_worldwide_total, config.last_worldwide_total);
        assert_eq!(
            loaded.last_worldwide_fetch_at,
            config.last_worldwide_fetch_at
        );
        assert_eq!(loaded.last_flush_attempt_at, config.last_flush_attempt_at);
        assert_eq!(loaded.cached_latest_version, config.cached_latest_version);
        assert_eq!(loaded.last_version_check_at, config.last_version_check_at);
        assert_eq!(
            loaded.last_version_warning_at,
            config.last_version_warning_at
        );
        assert_eq!(loaded.installed_agents, config.installed_agents);
        assert_eq!(loaded.watcher_debounce, config.watcher_debounce);
        assert_eq!(
            loaded.filesystem_watch_enabled,
            config.filesystem_watch_enabled
        );
        assert_eq!(loaded.cached_country_flags, config.cached_country_flags);
        assert_eq!(loaded.last_flags_fetch_at, config.last_flags_fetch_at);
        assert_eq!(loaded.last_pricing_fetch_at, config.last_pricing_fetch_at);
        assert_eq!(loaded.last_installed_version, config.last_installed_version);
        assert_eq!(loaded.previous_version, config.previous_version);
        assert_eq!(
            loaded.extraction_timeout_secs,
            config.extraction_timeout_secs
        );
        assert_eq!(loaded.wildcard_permissions, config.wildcard_permissions);
    }

    #[test]
    fn save_splits_fields_across_files() {
        let _home = test_home();
        sample_config().save();

        let config_contents =
            std::fs::read_to_string(config_path().expect("config path")).expect("read config");
        assert!(config_contents.contains("upload_enabled"));
        assert!(!config_contents.contains("cached_latest_version"));
        assert!(!config_contents.contains("pending_upload"));

        let state_contents =
            std::fs::read_to_string(state_path().expect("state path")).expect("read state");
        assert!(state_contents.contains("pending_upload"));
        assert!(state_contents.contains("cached_latest_version"));
        assert!(!state_contents.contains("wildcard_permissions"));
    }

    #[test]
    fn save_twice_overwrites_previous_files() {
        let _home = test_home();
        let mut config = sample_config();
        assert!(config.save());

        config.pending_upload = 4321;
        config.wildcard_permissions = false;
        assert!(config.save());

        let loaded = UserConfig::load();
        assert_eq!(loaded.pending_upload, 4321);
        assert!(!loaded.wildcard_permissions);
    }

    #[test]
    fn save_does_not_clobber_field_changed_by_another_process_after_load() {
        // Regression: save() used to write its entire in-memory snapshot of
        // config.toml, so a process that loaded `wildcard_permissions =
        // false` and later saved -- without ever intentionally touching that
        // field -- would revert a `true` written by a second process (e.g.
        // `install --wildcard-permissions`) in between.
        let _home = test_home();
        let mut config = sample_config();
        config.wildcard_permissions = false;
        assert!(config.save());

        // `a` represents a long-lived process (e.g. the MCP daemon) that
        // loaded before the concurrent change below.
        let a = UserConfig::load();
        assert!(!a.wildcard_permissions);

        // A second process loads, intentionally flips the field, and saves.
        let mut other = UserConfig::load();
        other.wildcard_permissions = true;
        assert!(other.save());

        // `a` never touched wildcard_permissions itself, so its save must not
        // revert the concurrent change.
        assert!(a.save());

        let reloaded = UserConfig::load();
        assert!(
            reloaded.wildcard_permissions,
            "save() clobbered another process's concurrent change to a field this process left untouched"
        );
    }

    #[test]
    fn state_only_save_leaves_config_byte_for_byte_untouched() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.wildcard_permissions = false;
        assert!(initial.save());

        let mut stale = UserConfig::load();
        assert!(!stale.wildcard_permissions);

        let config_p = config_path().expect("config path");
        let externally_edited = "upload_enabled = true\n\
watcher_debounce = \"2s\"\n\
extraction_timeout_secs = 60\n\
wildcard_permissions = true # managed in dotfiles\n";
        std::fs::write(&config_p, externally_edited).expect("edit preference externally");

        stale.pending_upload += 10;
        assert!(stale.save());
        assert_eq!(
            std::fs::read_to_string(config_p).expect("read config"),
            externally_edited,
            "a state-only save rewrote stable preferences"
        );
    }

    #[test]
    fn failed_required_config_reread_does_not_restore_stale_snapshot() {
        let _home = test_home();
        assert!(sample_config().save());

        let mut loaded = UserConfig::load();
        loaded.watcher_debounce = "45s".to_string();

        let config_p = config_path().expect("config path");
        let replacement = "wildcard_permissions = [temporarily invalid";
        std::fs::write(&config_p, replacement).expect("replace config during save lifecycle");

        assert!(
            !loaded.save(),
            "save must fail when an intentional preference change cannot be merged safely"
        );
        assert_eq!(
            std::fs::read_to_string(config_p).expect("read replacement"),
            replacement,
            "save replaced an unreadable current file with its stale snapshot"
        );
    }

    #[test]
    fn retry_after_state_success_and_config_failure_does_not_repeat_delta() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.pending_upload = 100;
        initial.watcher_debounce = "2s".to_string();
        assert!(initial.save());

        let mut loaded = UserConfig::load();
        loaded.pending_upload += 10;
        loaded.watcher_debounce = "45s".to_string();

        let config_p = config_path().expect("config path");
        set_test_write_failure(Some(config_p));
        assert!(
            !loaded.save(),
            "the injected config write failure must make save report failure"
        );

        let persisted_after_failure =
            std::fs::read_to_string(state_path().expect("state path")).expect("read state");
        let persisted_after_failure: StateFile =
            toml::from_str(&persisted_after_failure).expect("parse state");
        assert_eq!(
            persisted_after_failure.pending_upload, 110,
            "the state write before the config failure must remain durable"
        );

        // A mutation made after the partial save must be measured from the
        // already-durable 110, not from the original load-time baseline 100.
        loaded.pending_upload += 5;
        set_test_write_failure(None);
        assert!(loaded.save());

        let reloaded = UserConfig::load();
        assert_eq!(
            reloaded.pending_upload, 115,
            "retry applied the first +10 delta more than once"
        );
        assert_eq!(reloaded.watcher_debounce, "45s");
    }

    #[test]
    fn save_writes_field_this_process_intentionally_changed() {
        let _home = test_home();
        let mut config = sample_config();
        config.wildcard_permissions = false;
        assert!(config.save());

        let mut loaded = UserConfig::load();
        loaded.wildcard_permissions = true;
        assert!(loaded.save());

        let reloaded = UserConfig::load();
        assert!(
            reloaded.wildcard_permissions,
            "a field this process intentionally changed must still be written"
        );
    }

    #[test]
    fn stale_state_save_preserves_newer_unrelated_state() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.pending_upload = 100;
        initial.last_upload_at = 10;
        initial.installed_agents = vec!["claude".to_string()];
        assert!(initial.save());

        let mut stale = UserConfig::load();
        let mut newer = UserConfig::load();
        newer.last_upload_at = 500;
        newer.installed_agents.push("copilot".to_string());
        assert!(newer.save());

        stale.pending_upload += 10;
        assert!(stale.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.pending_upload, 110);
        assert_eq!(reloaded.last_upload_at, 500);
        assert_eq!(
            reloaded.installed_agents,
            vec!["claude".to_string(), "copilot".to_string()]
        );
    }

    #[test]
    fn concurrent_pending_upload_deltas_accumulate() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.pending_upload = 100;
        assert!(initial.save());

        let mut a = UserConfig::load();
        let mut b = UserConfig::load();
        a.pending_upload += 10;
        b.pending_upload += 20;
        assert!(a.save());
        assert!(b.save());

        assert_eq!(UserConfig::load().pending_upload, 130);
    }

    #[test]
    fn upload_reset_preserves_tokens_added_concurrently() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.pending_upload = 100;
        assert!(initial.save());

        let mut flusher = UserConfig::load();
        let mut producer = UserConfig::load();
        producer.pending_upload += 20;
        assert!(producer.save());

        flusher.pending_upload = 0;
        flusher.last_upload_at = 500;
        assert!(flusher.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.pending_upload, 20);
        assert_eq!(reloaded.last_upload_at, 500);
    }

    #[test]
    fn concurrent_installed_agent_addition_survives_removal() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.installed_agents = vec!["claude".to_string(), "cursor".to_string()];
        assert!(initial.save());

        let mut remover = UserConfig::load();
        let mut adder = UserConfig::load();
        adder.installed_agents.push("copilot".to_string());
        assert!(adder.save());

        remover.installed_agents.retain(|agent| agent != "cursor");
        assert!(remover.save());

        assert_eq!(
            UserConfig::load().installed_agents,
            vec!["claude".to_string(), "copilot".to_string()]
        );
    }

    #[test]
    fn newer_timestamped_cache_and_version_markers_do_not_regress() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.cached_latest_version = "7.6.0".to_string();
        initial.last_version_check_at = 100;
        initial.last_installed_version = "7.6.0".to_string();
        assert!(initial.save());

        let mut stale = UserConfig::load();
        let mut newer = UserConfig::load();
        newer.cached_latest_version = "7.8.0".to_string();
        newer.last_version_check_at = 500;
        newer.last_installed_version = "7.8.0".to_string();
        assert!(newer.save());

        stale.cached_latest_version = "7.7.0".to_string();
        stale.last_version_check_at = 300;
        stale.last_installed_version = "7.7.0".to_string();
        assert!(stale.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.cached_latest_version, "7.8.0");
        assert_eq!(reloaded.last_version_check_at, 500);
        assert_eq!(reloaded.last_installed_version, "7.8.0");
    }

    #[test]
    fn intentionally_changed_version_markers_can_move_backward() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.last_installed_version = "7.8.0".to_string();
        initial.previous_version = "7.8.0".to_string();
        assert!(initial.save());

        let mut downgraded = UserConfig::load();
        downgraded.last_installed_version = "7.7.0".to_string();
        downgraded.previous_version = "7.7.0".to_string();
        assert!(downgraded.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.last_installed_version, "7.7.0");
        assert_eq!(reloaded.previous_version, "7.7.0");
    }

    #[test]
    fn missing_state_file_is_recreated_from_changes_since_load() {
        let _home = test_home();
        let mut initial = sample_config();
        initial.pending_upload = 100;
        initial.last_upload_at = 500;
        initial.installed_agents = vec!["claude".to_string()];
        assert!(initial.save());

        let mut loaded = UserConfig::load();
        std::fs::remove_file(state_path().expect("state path")).expect("remove state file");

        loaded.pending_upload += 10;
        loaded.installed_agents.push("copilot".to_string());
        assert!(loaded.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.pending_upload, 10);
        assert_eq!(reloaded.last_upload_at, 0);
        assert_eq!(reloaded.installed_agents, vec!["copilot".to_string()]);
    }

    #[test]
    fn save_advances_baseline_so_later_external_changes_are_not_reverted() {
        // Regression: save() used to compare every subsequent save against
        // the load()-time baseline forever, so a long-lived instance that
        // changed a field once (e.g. `install` setting wildcard_permissions
        // during Commands::Install, then saving again later for an unrelated
        // field) would keep re-writing that first value on every later save,
        // reverting any external change made to it in between.
        let _home = test_home();
        let mut config = sample_config();
        config.wildcard_permissions = false;
        assert!(config.save());

        let mut long_lived = UserConfig::load();
        long_lived.wildcard_permissions = true;
        assert!(long_lived.save());

        // A second process changes the field again after our save above.
        let mut other = UserConfig::load();
        other.wildcard_permissions = false;
        assert!(other.save());

        // The long-lived instance saves again (e.g. persisting an unrelated
        // field). Its baseline should have advanced to `true` after its own
        // save above, so it must now see itself as unchanged on this field
        // and preserve the concurrent flip back to `false`.
        long_lived.extraction_timeout_secs = 999;
        assert!(long_lived.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.extraction_timeout_secs, 999);
        assert!(
            !reloaded.wildcard_permissions,
            "save() re-wrote a field from a stale load()-time baseline instead of the advanced one, reverting a concurrent external change"
        );
    }

    #[test]
    fn save_advancing_baseline_to_merged_disk_value_does_not_revert_untouched_field_on_next_save() {
        // Regression: save() used to advance the baseline to the *merged*
        // ConfigFile it just wrote -- which, for a field this process never
        // touched, holds whatever was on disk (possibly from another
        // process), not this process's own in-memory value. merge_config_file()
        // detects "did this process change this field?" by comparing `self`
        // against the baseline, so advancing the baseline to the disk value
        // instead of `self`'s value made an untouched field look "changed"
        // relative to that new baseline on the process's *next* save, and the
        // merge would wrongly treat the earlier external change as if this
        // process had just made it -- reverting it right back.
        let _home = test_home();
        let mut config = sample_config();
        config.wildcard_permissions = false;
        assert!(config.save());

        // `a` never touches wildcard_permissions.
        let mut a = UserConfig::load();

        // A concurrent process changes it after `a` loaded.
        let mut b = UserConfig::load();
        b.wildcard_permissions = true;
        assert!(b.save());

        // `a` saves an unrelated field. The merge correctly preserves `b`'s
        // change (this much already worked before this fix).
        a.extraction_timeout_secs = 111;
        assert!(a.save());
        assert!(UserConfig::load().wildcard_permissions);

        // `a` saves a second, different unrelated field, still never having
        // touched wildcard_permissions itself. If the baseline advanced to
        // the merged (disk-sourced) value after the first save instead of
        // `a`'s own in-memory value, `a`'s in-memory `false` now looks
        // "changed" relative to that baseline, and this save wrongly
        // re-asserts `false` over `b`'s `true`.
        a.watcher_debounce = "45s".to_string();
        assert!(a.save());

        let reloaded = UserConfig::load();
        assert_eq!(reloaded.watcher_debounce, "45s");
        assert!(
            reloaded.wildcard_permissions,
            "a second consecutive save() reverted a field `a` never touched, because the baseline advanced to the merged/disk value instead of a's own in-memory value"
        );
    }

    #[test]
    fn config_lock_prevents_lost_updates_across_independent_file_handles() {
        // The cross-process guard is an OS advisory lock (flock via fs2), so
        // it can't be exercised meaningfully by two threads in the same
        // process going through UserConfig::save() -- SAVE_LOCK already
        // fully serializes those and would mask a broken file lock. flock is
        // scoped to the *open file description*, though, not the process, so
        // two independent File handles opened from different threads
        // contend for it exactly as two real OS processes would. This
        // exercises that primitive directly: many threads each acquire the
        // lock, read-increment-write a shared counter file while holding it,
        // and release. A lock that failed to exclude concurrent holders
        // would lose increments to interleaved reads/writes.
        let dir = tempfile::tempdir().expect("tempdir");
        let counter_path = dir.path().join("counter");
        std::fs::write(&counter_path, "0").expect("seed counter");
        let lock_path = dir.path().join("counter.lock");

        let handles: Vec<_> = (0..16_u32)
            .map(|_| {
                let counter_path = counter_path.clone();
                let lock_path = lock_path.clone();
                std::thread::spawn(move || {
                    for _ in 0..25 {
                        let f = std::fs::OpenOptions::new()
                            .create(true)
                            .truncate(false)
                            .write(true)
                            .open(&lock_path)
                            .expect("open lock file");
                        f.lock_exclusive().expect("acquire lock");

                        let contents = std::fs::read_to_string(&counter_path).expect("read");
                        let n: u64 = contents.trim().parse().expect("parse counter");
                        std::fs::write(&counter_path, (n + 1).to_string()).expect("write");

                        let _ = f.unlock();
                    }
                })
            })
            .collect();

        for h in handles {
            h.join().expect("thread panicked");
        }

        let final_contents = std::fs::read_to_string(&counter_path).expect("read final");
        let final_n: u64 = final_contents.trim().parse().expect("parse final counter");
        assert_eq!(
            final_n, 400,
            "lock failed to exclude concurrent holders, losing increments"
        );
    }

    #[test]
    fn concurrent_saves_never_delete_destination_files() {
        // Regression for a same-process race: two threads saving around the
        // same time (plausible for background/blocking MCP work racing a
        // shutdown save) must not share a temp file name. A shared name let
        // one thread's rename win, then the other found its temp file gone,
        // fell into the retry fallback, and deleted the destination the
        // first thread had just written.
        let dir = tempfile::tempdir().expect("tempdir");
        let tokensave_dir = dir.path().to_path_buf();

        let handles: Vec<_> = (0..8_u64)
            .map(|i| {
                let tokensave_dir = tokensave_dir.clone();
                std::thread::spawn(move || {
                    set_test_home_dir(Some(tokensave_dir));
                    let mut config = sample_config();
                    config.pending_upload = i;
                    assert!(config.save(), "save() should not fail under contention");
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("saving thread panicked");
        }

        // config_path()/state_path() key off a thread-local override that
        // isn't set on this (the joining) thread, so check the files
        // directly under the shared tokensave dir instead.
        assert!(tokensave_dir.join("config.toml").exists());
        assert!(tokensave_dir.join("state.toml").exists());
    }

    #[test]
    fn concurrent_saves_do_not_mix_config_and_state() {
        // Regression for interleaving between the state.toml write and the
        // config.toml write of two different same-process saves (e.g. A
        // writes state, B writes state, B writes config, A writes config).
        // Without SAVE_LOCK serializing the pair, load() could combine one
        // caller's config with another caller's state into a value neither
        // of them ever saved. Each thread ties its state field
        // (pending_upload) to its config field (wildcard_permissions) so any
        // such mixing is externally observable: a consistent on-disk pair
        // must have wildcard_permissions == (pending_upload % 2 == 0).
        let dir = tempfile::tempdir().expect("tempdir");
        let tokensave_dir = dir.path().to_path_buf();

        let handles: Vec<_> = (0..8_u64)
            .map(|i| {
                let tokensave_dir = tokensave_dir.clone();
                std::thread::spawn(move || {
                    set_test_home_dir(Some(tokensave_dir));
                    for _ in 0..25 {
                        let mut config = sample_config();
                        config.pending_upload = i;
                        config.wildcard_permissions = i % 2 == 0;
                        assert!(config.save(), "save() should not fail under contention");
                    }
                })
            })
            .collect();

        for handle in handles {
            handle.join().expect("saving thread panicked");
        }

        // Load on a fresh thread rather than this one, so we don't leave the
        // thread-local override set on a test-harness thread that might be
        // reused by a later test.
        let tokensave_dir_for_check = tokensave_dir.clone();
        let loaded = std::thread::spawn(move || {
            set_test_home_dir(Some(tokensave_dir_for_check));
            UserConfig::load()
        })
        .join()
        .expect("checker thread panicked");

        assert_eq!(
            loaded.wildcard_permissions,
            loaded.pending_upload % 2 == 0,
            "config.toml and state.toml came from different saves: pending_upload={}, wildcard_permissions={}",
            loaded.pending_upload,
            loaded.wildcard_permissions,
        );
    }

    #[test]
    fn load_never_returns_torn_config_state_pair_during_concurrent_saves() {
        // Regression: load() didn't hold SAVE_LOCK, so it could read
        // config.toml before a racing save() and state.toml after it (or
        // vice versa), returning a value that mixes two different callers'
        // writes. Each save() below ties its config field
        // (wildcard_permissions) to its state field (pending_upload) so any
        // such tear is externally observable, and the invariant also holds
        // for the pre-save default (pending_upload=0, wildcard_permissions
        // =false), so a load() racing the very first save is covered too.
        let dir = tempfile::tempdir().expect("tempdir");
        let tokensave_dir = dir.path().to_path_buf();

        let saver_handles: Vec<_> = (0..4_u64)
            .map(|i| {
                let tokensave_dir = tokensave_dir.clone();
                std::thread::spawn(move || {
                    set_test_home_dir(Some(tokensave_dir));
                    for iter in 0..25_u64 {
                        let mut config = sample_config();
                        if (i + iter) % 2 == 0 {
                            config.pending_upload = 0;
                            config.wildcard_permissions = false;
                        } else {
                            config.pending_upload = i + 1;
                            config.wildcard_permissions = true;
                        }
                        assert!(config.save(), "save() should not fail under contention");
                    }
                })
            })
            .collect();

        let loader_handles: Vec<_> = (0..4_u64)
            .map(|_| {
                let tokensave_dir = tokensave_dir.clone();
                std::thread::spawn(move || {
                    set_test_home_dir(Some(tokensave_dir));
                    for _ in 0..50 {
                        let loaded = UserConfig::load();
                        assert_eq!(
                            loaded.wildcard_permissions,
                            loaded.pending_upload != 0,
                            "load() returned a torn config/state pair: pending_upload={}, wildcard_permissions={}",
                            loaded.pending_upload,
                            loaded.wildcard_permissions,
                        );
                    }
                })
            })
            .collect();

        for handle in saver_handles {
            handle.join().expect("saving thread panicked");
        }
        for handle in loader_handles {
            handle.join().expect("loading thread panicked");
        }
    }

    #[test]
    fn load_preserves_corrupt_state_file_instead_of_overwriting_it() {
        // Regression: load() used to fall back to defaults for an
        // unparseable state.toml without touching the file itself. A
        // subsequent, entirely routine save() would then overwrite it in
        // place with those defaults, permanently losing pending_upload,
        // installed_agents, and every cached timestamp that had been in the
        // corrupt file. The original content must survive on disk.
        let home = test_home();

        let state_p = state_path().expect("state path");
        if let Some(parent) = state_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        let corrupt_contents = "pending_upload = [not valid toml";
        std::fs::write(&state_p, corrupt_contents).expect("seed corrupt state.toml");

        let loaded = UserConfig::load();
        assert_eq!(
            loaded.pending_upload, 0,
            "unrecoverable state fields should fall back to defaults"
        );
        assert!(
            !state_p.exists(),
            "corrupt state.toml should have been moved aside, not left at the original path"
        );

        let tokensave_dir = state_p.parent().expect("state parent").to_path_buf();
        let backups: Vec<_> = std::fs::read_dir(&tokensave_dir)
            .expect("read tokensave dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("state.toml.corrupt.")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected exactly one preserved backup of the corrupt state.toml"
        );
        let backup_path = backups[0].path();
        assert_eq!(
            std::fs::read_to_string(&backup_path).expect("read preserved backup"),
            corrupt_contents
        );

        // A subsequent, routine save() must not be blocked by the earlier
        // corruption -- it writes a fresh state.toml at the original path...
        assert!(loaded.save());
        assert!(state_p.exists());
        // ...leaving the preserved backup of the original corrupt content
        // untouched.
        assert_eq!(
            std::fs::read_to_string(&backup_path).expect("read preserved backup after save"),
            corrupt_contents
        );

        drop(home);
    }

    #[test]
    fn load_preserves_corrupt_config_file_instead_of_overwriting_it() {
        // Regression: load() used to fall back to defaults for an
        // unparseable config.toml without touching the file itself. A
        // subsequent, entirely routine save() would then overwrite it in
        // place with those defaults, permanently losing preferences like
        // wildcard_permissions. The original content must survive on disk.
        let home = test_home();

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        let corrupt_contents = "wildcard_permissions = [not valid toml";
        std::fs::write(&config_p, corrupt_contents).expect("seed corrupt config.toml");

        let loaded = UserConfig::load();
        assert!(
            !loaded.wildcard_permissions,
            "unrecoverable config fields should fall back to defaults"
        );
        assert!(
            !config_p.exists(),
            "corrupt config.toml should have been moved aside, not left at the original path"
        );

        let tokensave_dir = config_p.parent().expect("config parent").to_path_buf();
        let backups: Vec<_> = std::fs::read_dir(&tokensave_dir)
            .expect("read tokensave dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.corrupt.")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected exactly one preserved backup of the corrupt config.toml"
        );
        let backup_path = backups[0].path();
        assert_eq!(
            std::fs::read_to_string(&backup_path).expect("read preserved backup"),
            corrupt_contents
        );

        // A subsequent, routine save() must not be blocked by the earlier
        // corruption -- it writes a fresh config.toml at the original path...
        assert!(loaded.save());
        assert!(config_p.exists());
        // ...leaving the preserved backup of the original corrupt content
        // untouched.
        assert_eq!(
            std::fs::read_to_string(&backup_path).expect("read preserved backup after save"),
            corrupt_contents
        );

        drop(home);
    }

    #[test]
    fn load_preserves_invalid_utf8_config_file_instead_of_overwriting_it() {
        // Regression: load() read config.toml with `read_to_string`, which
        // fails identically for "file missing" and "file present but not
        // valid UTF-8" -- collapsing both to `None`. That made a
        // byte-corrupted config.toml indistinguishable from a missing one,
        // so it fell back to defaults *without* calling
        // preserve_corrupt_file(), and a subsequent routine save() would
        // overwrite the original bytes in place. The original content must
        // survive on disk exactly as it does for unparseable-but-valid-UTF-8
        // corruption.
        let home = test_home();

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        let corrupt_bytes: &[u8] = &[b'w', b'p', b'=', 0xff, 0xfe, b'x'];
        std::fs::write(&config_p, corrupt_bytes).expect("seed invalid-UTF-8 config.toml");

        let loaded = UserConfig::load();
        assert!(
            !loaded.wildcard_permissions,
            "unrecoverable config fields should fall back to defaults"
        );
        assert!(
            !config_p.exists(),
            "invalid-UTF-8 config.toml should have been moved aside, not left at the original path"
        );

        let tokensave_dir = config_p.parent().expect("config parent").to_path_buf();
        let backups: Vec<_> = std::fs::read_dir(&tokensave_dir)
            .expect("read tokensave dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.corrupt.")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected exactly one preserved backup of the invalid-UTF-8 config.toml"
        );
        let backup_path = backups[0].path();
        assert_eq!(
            std::fs::read(&backup_path).expect("read preserved backup"),
            corrupt_bytes
        );

        // A subsequent, routine save() must not be blocked by the earlier
        // corruption -- it writes a fresh config.toml at the original path...
        assert!(loaded.save());
        assert!(config_p.exists());
        // ...leaving the preserved backup of the original bytes untouched.
        assert_eq!(
            std::fs::read(&backup_path).expect("read preserved backup after save"),
            corrupt_bytes
        );

        drop(home);
    }

    #[test]
    fn load_preserves_invalid_utf8_state_file_instead_of_overwriting_it() {
        // Regression: load() read state.toml with `read_to_string`, which
        // fails identically for "file missing" and "file present but not
        // valid UTF-8". That made a byte-corrupted state.toml indistinguishable
        // from a missing one, so it fell back to defaults *without* calling
        // preserve_corrupt_file(), and a subsequent routine save() would
        // overwrite the original bytes in place.
        let home = test_home();

        let state_p = state_path().expect("state path");
        if let Some(parent) = state_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        let corrupt_bytes: &[u8] = &[b'p', b'u', b'=', 0xff, 0xfe, b'x'];
        std::fs::write(&state_p, corrupt_bytes).expect("seed invalid-UTF-8 state.toml");

        let loaded = UserConfig::load();
        assert_eq!(
            loaded.pending_upload, 0,
            "unrecoverable state fields should fall back to defaults"
        );
        assert!(
            !state_p.exists(),
            "invalid-UTF-8 state.toml should have been moved aside, not left at the original path"
        );

        let tokensave_dir = state_p.parent().expect("state parent").to_path_buf();
        let backups: Vec<_> = std::fs::read_dir(&tokensave_dir)
            .expect("read tokensave dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("state.toml.corrupt.")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected exactly one preserved backup of the invalid-UTF-8 state.toml"
        );
        let backup_path = backups[0].path();
        assert_eq!(
            std::fs::read(&backup_path).expect("read preserved backup"),
            corrupt_bytes
        );

        // A subsequent, routine save() must not be blocked by the earlier
        // corruption -- it writes a fresh state.toml at the original path...
        assert!(loaded.save());
        assert!(state_p.exists());
        // ...leaving the preserved backup of the original bytes untouched.
        assert_eq!(
            std::fs::read(&backup_path).expect("read preserved backup after save"),
            corrupt_bytes
        );

        drop(home);
    }

    #[test]
    fn load_blocks_on_config_lock_instead_of_racing_a_concurrent_writer() {
        // Regression: load()'s config.toml read, parse, and (on parse
        // failure) corrupt-file preservation used to run outside any
        // cross-process lock. A concurrent process performing the same
        // read-modify-write span as save() (which does hold
        // config_lock_path()) could land its own valid write in the gap
        // between load()'s read and its conditional rename, and
        // preserve_corrupt_file would then move that brand new valid file
        // aside instead of the corrupt content it was meant to preserve.
        //
        // This can't be exercised through two threads both calling the real
        // load()/save() API: SAVE_LOCK (a single process-wide mutex) already
        // fully serializes those regardless of the fs2 lock, which would
        // mask a load() that forgot to take config_lock_path() at all. So
        // the "concurrent process" side here holds config_lock_path()
        // directly -- bypassing SAVE_LOCK entirely -- to simulate a second
        // real OS process mid-save, and the assertion is on wall-clock time:
        // load() can only take as long as the lock hold below if it actually
        // blocks waiting for that lock, rather than reading straight through.
        // A content-based assertion alone doesn't distinguish this: the
        // helper thread's write only takes microseconds, so even an unlocked
        // load() reliably observes it by the time its (slower) call chain
        // reaches the read -- passing for the wrong reason and masking a
        // load() that never acquired the lock at all.
        const HOLD: Duration = Duration::from_millis(300);

        let dir = tempfile::tempdir().expect("tempdir");
        let tokensave_dir = dir.path().to_path_buf();
        set_test_home_dir(Some(tokensave_dir.clone()));

        std::fs::create_dir_all(&tokensave_dir).expect("create tokensave dir");
        let config_p = tokensave_dir.join("config.toml");
        std::fs::write(&config_p, "wildcard_permissions = [not valid toml")
            .expect("seed corrupt config.toml");

        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));

        let other_process = {
            let tokensave_dir = tokensave_dir.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                let lock_p = tokensave_dir.join("config.toml.lock");
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&lock_p)
                    .expect("open lock file");
                f.lock_exclusive().expect("acquire lock");
                barrier.wait();
                // Simulate this "other process" being mid-critical-section
                // (e.g. between its own read and rename/write) for a while
                // before releasing the lock.
                std::thread::sleep(HOLD);
                let _ = f.unlock();
            })
        };

        barrier.wait();
        let start = std::time::Instant::now();
        let loaded = UserConfig::load();
        let elapsed = start.elapsed();

        other_process.join().expect("other_process thread panicked");

        assert!(
            elapsed >= HOLD / 2,
            "load() returned in {elapsed:?} without waiting for the concurrent lock holder \
             (held for {HOLD:?}) -- it isn't taking the cross-process config lock at all"
        );
        assert!(
            !loaded.wildcard_permissions,
            "unrecoverable config fields should fall back to defaults"
        );
        assert!(
            !config_p.exists(),
            "corrupt config.toml should have been moved aside only after the lock was free"
        );

        set_test_home_dir(None);
    }

    #[cfg(unix)]
    #[test]
    fn load_preserves_corrupt_config_file_through_symlink_without_detaching_it() {
        // Regression: preserve_corrupt_file() renamed `path` directly. For a
        // dotfiles-managed config.toml (a symlink into a repo elsewhere),
        // `rename` on a symlink moves the *link*, not its target: the real
        // corrupt content would stay behind untouched at the old target
        // (reachable again through the relocated link, so not exactly lost,
        // but not really "preserved" as a backup either), while config.toml
        // itself would go missing until the next save() -- silently
        // recreating it as a plain file instead of writing through the
        // symlink, breaking the dotfiles setup. Resolving the symlink first
        // and preserving the resolved target instead leaves the symlink
        // chain intact but dangling, which write_atomic already knows how to
        // write through on the next save().
        let home = test_home();

        let repo_dir = tempfile::tempdir().expect("repo tempdir");
        let repo_config = repo_dir.path().join("config.toml");
        let corrupt_contents = "wildcard_permissions = [not valid toml";
        std::fs::write(&repo_config, corrupt_contents).expect("seed corrupt repo config");

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        std::os::unix::fs::symlink(&repo_config, &config_p).expect("symlink config");

        let loaded = UserConfig::load();
        assert!(
            !loaded.wildcard_permissions,
            "unrecoverable config fields should fall back to defaults"
        );

        // The symlink itself must survive -- now dangling, since its target
        // was moved aside -- rather than being replaced or removed.
        let meta = std::fs::symlink_metadata(&config_p).expect("symlink metadata");
        assert!(
            meta.file_type().is_symlink(),
            "the config.toml symlink itself should survive corrupt-file preservation"
        );
        assert!(
            !repo_config.exists(),
            "the corrupt content at the symlink's target should have been moved aside"
        );

        // The backup lives next to the resolved target (inside the repo
        // dir), not next to the symlink in ~/.tokensave.
        let backups: Vec<_> = std::fs::read_dir(repo_dir.path())
            .expect("read repo dir")
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.corrupt.")
            })
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "expected exactly one preserved backup of the corrupt repo config"
        );
        assert_eq!(
            std::fs::read_to_string(backups[0].path()).expect("read preserved backup"),
            corrupt_contents
        );

        // The next routine save() writes through the now-dangling symlink,
        // recreating the repo copy rather than replacing the symlink with a
        // plain file in ~/.tokensave.
        assert!(loaded.save());
        let meta = std::fs::symlink_metadata(&config_p).expect("symlink metadata after save");
        assert!(
            meta.file_type().is_symlink(),
            "save() should write through the dangling symlink, not replace it"
        );
        assert!(
            repo_config.exists(),
            "save() should recreate the repo target"
        );

        drop(home);
    }

    #[test]
    fn migrates_legacy_mixed_config_file() {
        let home = test_home();
        let legacy = sample_config();
        let legacy_toml = toml::to_string_pretty(&legacy).expect("serialize legacy config");
        std::fs::write(config_path().expect("config path"), legacy_toml).expect("write legacy");

        assert!(!state_path().expect("state path").exists());

        let loaded = UserConfig::load();
        assert_eq!(loaded.pending_upload, legacy.pending_upload);
        assert_eq!(loaded.previous_version, legacy.previous_version);
        assert_eq!(loaded.cached_latest_version, legacy.cached_latest_version);

        assert!(loaded.save());
        assert!(state_path().expect("state path").exists());

        let config_contents =
            std::fs::read_to_string(config_path().expect("config path")).expect("read config");
        assert!(!config_contents.contains("pending_upload"));
        assert!(!config_contents.contains("previous_version"));

        drop(home);
    }

    #[test]
    fn legacy_migration_retry_after_config_failure_does_not_repeat_delta() {
        let home = test_home();
        let mut legacy = sample_config();
        legacy.pending_upload = 100;
        let legacy_toml = toml::to_string_pretty(&legacy).expect("serialize legacy config");
        let config_p = config_path().expect("config path");
        std::fs::write(&config_p, &legacy_toml).expect("write legacy");

        let mut loaded = UserConfig::load();
        loaded.pending_upload += 10;

        set_test_write_failure(Some(config_p.clone()));
        assert!(
            !loaded.save(),
            "the injected config rewrite failure must make migration fail"
        );

        let state_contents =
            std::fs::read_to_string(state_path().expect("state path")).expect("read state");
        let state: StateFile = toml::from_str(&state_contents).expect("parse state");
        assert_eq!(state.pending_upload, 110);
        assert!(
            std::fs::read_to_string(&config_p)
                .expect("read legacy config")
                .contains("pending_upload"),
            "legacy state must remain recoverable until the config rewrite succeeds"
        );

        set_test_write_failure(None);
        assert!(loaded.save());

        let reloaded = UserConfig::load();
        assert_eq!(
            reloaded.pending_upload, 110,
            "retry applied the migration-time +10 delta more than once"
        );
        assert!(
            !std::fs::read_to_string(config_p)
                .expect("read migrated config")
                .contains("pending_upload"),
            "legacy state key survived the successful retry"
        );

        drop(home);
    }

    #[test]
    fn failed_state_write_does_not_lose_legacy_config_state() {
        let home = test_home();
        let legacy = sample_config();
        let legacy_toml = toml::to_string_pretty(&legacy).expect("serialize legacy config");
        let config_p = config_path().expect("config path");
        std::fs::write(&config_p, &legacy_toml).expect("write legacy");

        // Force the state.toml write to fail: a directory in its place
        // cannot be renamed over, simulating a permission error or full disk.
        let state_p = state_path().expect("state path");
        std::fs::create_dir_all(&state_p).expect("create state dir");

        let loaded = UserConfig::load();
        assert_eq!(loaded.pending_upload, legacy.pending_upload);
        assert_eq!(loaded.previous_version, legacy.previous_version);

        assert!(!loaded.save());

        // config.toml must be untouched: legacy state is still recoverable
        // on the next load rather than lost between the two writes.
        let config_contents = std::fs::read_to_string(&config_p).expect("read config");
        assert_eq!(config_contents, legacy_toml);

        drop(home);
    }

    #[test]
    fn replace_via_backup_replaces_destination_on_success() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("state.toml");
        std::fs::write(&target, "original").expect("seed target");
        let tmp_path = dir.path().join("state.tmp.0");
        std::fs::write(&tmp_path, "updated").expect("seed tmp");

        assert!(replace_via_backup(&tmp_path, &target, 0));

        assert_eq!(
            std::fs::read_to_string(&target).expect("read target"),
            "updated"
        );
        assert!(!tmp_path.exists(), "temp file should be consumed");

        let leftover_count = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .count();
        assert_eq!(leftover_count, 1, "backup file was not cleaned up");
    }

    #[test]
    fn replace_via_backup_restores_destination_if_replacement_fails() {
        // Regression: this used to remove `target` unconditionally before
        // attempting the real rename, so a *second* failure (disk full,
        // permissions, an antivirus lock, another process) left the
        // destination permanently deleted. Force that second rename to fail
        // deterministically by pointing at a temp file that doesn't exist.
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("state.toml");
        std::fs::write(&target, "original").expect("seed target");
        let missing_tmp_path = dir.path().join("state.tmp.missing");

        assert!(!replace_via_backup(&missing_tmp_path, &target, 0));

        assert_eq!(
            std::fs::read_to_string(&target).expect("read target"),
            "original",
            "destination was lost instead of restored"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_through_config_symlink() {
        let home = test_home();

        // Stand in for a dotfiles repo living outside ~/.tokensave.
        let repo_dir = tempfile::tempdir().expect("repo tempdir");
        let repo_config = repo_dir.path().join("config.toml");
        std::fs::write(&repo_config, "upload_enabled = true\n").expect("seed repo config");

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        std::os::unix::fs::symlink(&repo_config, &config_p).expect("symlink config");

        assert!(sample_config().save());

        // The symlink itself must survive the save...
        let meta = std::fs::symlink_metadata(&config_p).expect("symlink metadata");
        assert!(
            meta.file_type().is_symlink(),
            "save() replaced the config.toml symlink with a regular file"
        );

        // ...and the write must have landed on the repo copy it points at.
        let repo_contents = std::fs::read_to_string(&repo_config).expect("read repo config");
        assert!(repo_contents.contains("wildcard_permissions = true"));

        drop(home);
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_through_dangling_config_symlink() {
        // Regression: canonicalize() fails for a symlink whose target doesn't
        // exist yet (e.g. a freshly cloned, still-empty dotfiles repo). The
        // fallback must resolve the link's target explicitly rather than
        // falling back to the symlink path itself, which would make the
        // rename replace the link with a regular file.
        let home = test_home();

        let repo_dir = tempfile::tempdir().expect("repo tempdir");
        let repo_config = repo_dir.path().join("config.toml");
        assert!(!repo_config.exists(), "repo config must start absent");

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        std::os::unix::fs::symlink(&repo_config, &config_p).expect("symlink config");

        assert!(sample_config().save());

        // The (previously dangling) symlink itself must survive the save...
        let meta = std::fs::symlink_metadata(&config_p).expect("symlink metadata");
        assert!(
            meta.file_type().is_symlink(),
            "save() replaced the dangling config.toml symlink with a regular file"
        );

        // ...and the write must have created and landed on the repo target.
        let repo_contents = std::fs::read_to_string(&repo_config).expect("read repo config");
        assert!(repo_contents.contains("wildcard_permissions = true"));

        drop(home);
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_through_nested_dangling_config_symlink() {
        // Regression: resolve_write_target() previously followed only one
        // symlink hop, so a two-level chain (config.toml -> managed-config ->
        // missing-target) resolved to `managed-config` -- the *second* link
        // in the chain, not its real (currently missing) end -- and
        // write_atomic() then renamed over that link, breaking it.
        let home = test_home();

        let repo_dir = tempfile::tempdir().expect("repo tempdir");
        let missing_target = repo_dir.path().join("missing-target");
        assert!(!missing_target.exists(), "chain target must start absent");

        let managed_config = repo_dir.path().join("managed-config");
        std::os::unix::fs::symlink(&missing_target, &managed_config)
            .expect("symlink managed-config -> missing-target");

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        std::os::unix::fs::symlink(&managed_config, &config_p)
            .expect("symlink config.toml -> managed-config");

        assert!(sample_config().save());

        // Both links in the chain must survive...
        let config_meta = std::fs::symlink_metadata(&config_p).expect("config symlink metadata");
        assert!(
            config_meta.file_type().is_symlink(),
            "save() replaced the config.toml symlink with a regular file"
        );
        let managed_meta =
            std::fs::symlink_metadata(&managed_config).expect("managed-config symlink metadata");
        assert!(
            managed_meta.file_type().is_symlink(),
            "save() replaced the managed-config symlink with a regular file"
        );

        // ...and the write must have landed on the chain's real end.
        let contents = std::fs::read_to_string(&missing_target).expect("read chain target");
        assert!(contents.contains("wildcard_permissions = true"));

        drop(home);
    }

    #[cfg(unix)]
    #[test]
    fn save_fails_on_cyclic_config_symlink() {
        // Regression: resolve_write_target() previously returned `current`
        // unconditionally once MAX_SYMLINK_HOPS was exhausted, even though a
        // cyclic chain (config.toml -> other -> config.toml) means every hop
        // resolved is still a live symlink. write_atomic() then renamed the
        // temp file over that path, silently breaking one link in the cycle.
        // save() must fail instead of guessing a target to write through.
        let home = test_home();

        let config_p = config_path().expect("config path");
        let other_p = config_p
            .parent()
            .expect("config parent")
            .join("other-cycle-link");

        std::os::unix::fs::symlink(&other_p, &config_p).expect("symlink config.toml -> other");
        std::os::unix::fs::symlink(&config_p, &other_p).expect("symlink other -> config.toml");

        assert!(
            !sample_config().save(),
            "save() must not succeed on a cyclic symlink chain"
        );

        // Neither link in the cycle should have been replaced with a regular
        // file by a rename that gave up and wrote through the wrong path.
        let config_meta = std::fs::symlink_metadata(&config_p).expect("config symlink metadata");
        assert!(
            config_meta.file_type().is_symlink(),
            "save() replaced the config.toml symlink with a regular file"
        );
        let other_meta = std::fs::symlink_metadata(&other_p).expect("other symlink metadata");
        assert!(
            other_meta.file_type().is_symlink(),
            "save() replaced the other-cycle-link symlink with a regular file"
        );

        drop(home);
    }

    #[cfg(unix)]
    fn mode_of(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn save_preserves_existing_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        // Regression: write_atomic() wrote the temp file with std::fs::write,
        // which uses the process umask (commonly 0o644), then renamed it over
        // the destination — silently widening a config.toml a user (or a
        // dotfiles repo) had deliberately locked down to 0o600.
        let home = test_home();

        assert!(sample_config().save());
        let config_p = config_path().expect("config path");
        let state_p = state_path().expect("state path");
        std::fs::set_permissions(&config_p, std::fs::Permissions::from_mode(0o600))
            .expect("chmod config.toml");
        std::fs::set_permissions(&state_p, std::fs::Permissions::from_mode(0o600))
            .expect("chmod state.toml");

        assert!(sample_config().save());

        assert_eq!(
            mode_of(&config_p),
            0o600,
            "save() widened config.toml's mode away from the caller-set 0o600"
        );
        assert_eq!(
            mode_of(&state_p),
            0o600,
            "save() widened state.toml's mode away from the caller-set 0o600"
        );

        drop(home);
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_files_with_restrictive_mode() {
        // A brand-new config.toml/state.toml (no prior file to inherit a mode
        // from) should default to 0o600 rather than whatever the umask would
        // otherwise produce, since state.toml in particular holds local
        // bookkeeping (pending upload counts, installed agents) that has no
        // reason to be world-readable.
        let home = test_home();

        assert!(sample_config().save());

        let config_p = config_path().expect("config path");
        let state_p = state_path().expect("state path");
        assert_eq!(
            mode_of(&config_p),
            0o600,
            "a freshly created config.toml should default to 0o600"
        );
        assert_eq!(
            mode_of(&state_p),
            0o600,
            "a freshly created state.toml should default to 0o600"
        );

        drop(home);
    }

    #[cfg(unix)]
    #[test]
    fn save_through_symlink_preserves_target_mode() {
        use std::os::unix::fs::PermissionsExt;
        // The finding's motivating case: a dotfiles-managed config.toml is
        // symlinked in and deliberately locked to 0o600. write_atomic()
        // resolves through the symlink to the repo file, so the mode it must
        // preserve is the repo file's, not the symlink's own (meaningless)
        // mode.
        let home = test_home();

        let repo_dir = tempfile::tempdir().expect("repo tempdir");
        let repo_config = repo_dir.path().join("config.toml");
        std::fs::write(&repo_config, "upload_enabled = true\n").expect("seed repo config");
        std::fs::set_permissions(&repo_config, std::fs::Permissions::from_mode(0o600))
            .expect("chmod repo config.toml");

        let config_p = config_path().expect("config path");
        if let Some(parent) = config_p.parent() {
            std::fs::create_dir_all(parent).expect("create tokensave dir");
        }
        std::os::unix::fs::symlink(&repo_config, &config_p).expect("symlink config");

        assert!(sample_config().save());

        let meta = std::fs::symlink_metadata(&config_p).expect("symlink metadata");
        assert!(
            meta.file_type().is_symlink(),
            "save() replaced the config.toml symlink with a regular file"
        );
        assert_eq!(
            mode_of(&repo_config),
            0o600,
            "save() widened the dotfiles repo's config.toml mode away from 0o600"
        );

        drop(home);
    }
}
