//! Opt-in performance profiling.
//!
//! The profiler itself (recorder, storage, reports, analysis) is part of
//! `tokensave-core` and is re-exported here under its original path. Two
//! pieces stay in the CLI because they depend on application layers:
//!
//! - [`export`]: the sanitized export, which needs the MCP tool list.
//! - [`sharing`]: opt-in uploads, the only profiling code that may touch the
//!   network. It runs through [`install_sharing_hook`], which the binary calls
//!   at startup.
pub use tokensave_core::profile::*;

pub mod export;
pub mod sharing;

/// Registers [`sharing::after_flush`] as the core profiler's post-flush hook.
///
/// Before the extraction the flush thread called it directly; the engine now
/// calls whatever the host registers. Returns whether this call registered it.
pub fn install_sharing_hook() -> bool {
    set_flush_hook(sharing::after_flush)
}

#[cfg(test)]
mod tests {
    #[test]
    fn cli_profile_sources_do_not_reach_the_network() {
        // `sharing` is the one module allowed to upload, behind consent.
        let sources = [
            include_str!("export.rs"),
            include_str!("../profile_command.rs"),
        ];
        // Built with concat! so this test's own source does not match.
        let forbidden = [
            concat!("ur", "eq"),
            concat!("crate::", "cloud"),
            concat!("std::net", "::"),
            concat!("Tcp", "Stream"),
        ];
        for source in sources {
            for needle in forbidden {
                assert!(!source.contains(needle), "profile code uses {needle}");
            }
        }
    }
}
