//! The version tokensave-core ships for hosts that never register one.
//!
//! This target deliberately does not declare `mod common`, so nothing calls
//! `tokensave::host::set_version` before the tests run (the shared helpers
//! register the CLI version, as `main` does). It therefore sees what an
//! embedder of the library sees: core's `DEFAULT_HOST_VERSION`, whatever the
//! version of this CLI crate is, including a prerelease such as `8.0.0-rc.1`.

use std::cmp::Ordering;
use std::path::Path;

use tokensave_core::host::{parse_version, CORE_VERSION, DEFAULT_HOST_VERSION};

/// Project state directory name in the stable layout.
const STATE_DIR_NAME: &str = ".tokensave";

#[test]
fn unregistered_hosts_use_the_cli_version_shipped_with_core() {
    assert_eq!(tokensave::host::version(), DEFAULT_HOST_VERSION);
    // It is a stable CLI release, never the core crate's own version.
    assert!(matches!(
        parse_version(DEFAULT_HOST_VERSION),
        Some((_, _, _, None))
    ));
    assert_ne!(DEFAULT_HOST_VERSION, CORE_VERSION);
    // It is not newer than the CLI it ships with.
    assert_ne!(
        tokensave::cloud::compare_versions(DEFAULT_HOST_VERSION, env!("CARGO_PKG_VERSION")),
        Some(Ordering::Greater)
    );
}

#[test]
fn unregistered_hosts_use_the_stable_state_layout() {
    assert!(!tokensave::host::is_beta());
    let root = Path::new("project");
    assert_eq!(
        tokensave::config::get_tokensave_dir(root),
        root.join(STATE_DIR_NAME)
    );
}
