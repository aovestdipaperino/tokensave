//! Named constants for binary upgrades, crates.io discovery, Cargo staging,
//! and rollback-safe executable replacement.

use std::time::Duration;

/// Upstream GitHub repository slug (`owner/name`).
pub(super) const GITHUB_REPO: &str = "tokensave-dev/tokensave-cli";

/// Default GitHub REST API base URL.
pub(super) const GITHUB_API_BASE: &str = "https://api.github.com";

/// Default crates.io API endpoint for the `tokensave` crate.
pub(super) const CRATES_IO_API_URL: &str = "https://crates.io/api/v1/crates/tokensave";

/// Descriptive `User-Agent` required by the crates.io data-access policy.
// `env!` requires a string literal; Cargo supplies `CARGO_PKG_VERSION`.
pub(super) const CRATES_IO_USER_AGENT: &str = concat!(
    "tokensave/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/tokensave-dev/tokensave-cli)"
);

/// Environment variable that overrides the `upgrade_prerelease` setting for
/// one run, parsed like `TOKENSAVE_AUTO_TRACK` (#1319).
pub(super) const UPGRADE_PRERELEASE_ENV: &str = "TOKENSAVE_UPGRADE_PRERELEASE";

/// Standard `User-Agent` header for GitHub release requests.
pub(super) const GITHUB_USER_AGENT: &str = "tokensave";

/// Release asset publishing SHA-256 digests in `sha256sum` format.
pub(super) const SUMS_ASSET: &str = "SHA256SUMS";

/// Prefix for private temporary staging directories.
pub(super) const STAGING_DIR_PREFIX: &str = "tokensave_upgrade_";

/// Prefix for private temporary helper directories on Windows.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const HELPER_DIR_PREFIX: &str = "tokensave_upgrade_helper_";

/// Prefix for staged replacement binaries inside the target directory.
#[cfg(windows)]
pub(super) const STAGED_BINARY_PREFIX: &str = ".tokensave-staged-";

/// Suffix for the backup copy kept during replacement and rollback.
pub(super) const BACKUP_SUFFIX: &str = ".upgrade-backup";

/// Hidden CLI subcommand used by the Windows deferred replacement helper.
#[cfg(any(windows, test))]
#[cfg(windows)]
pub const WORKER_SUBCOMMAND: &str = "upgrade-worker";

/// Environment variable carrying the one-time 256-bit worker authentication token.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WORKER_TOKEN_ENV: &str = "TOKENSAVE_UPGRADE_WORKER_TOKEN";

/// Environment variable pointing to the private worker job manifest.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WORKER_JOB_ENV: &str = "TOKENSAVE_UPGRADE_WORKER_JOB";

/// Filename of the private worker job manifest inside the helper directory.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const HELPER_JOB_FILENAME: &str = "upgrade-job.json";

/// Filename of the helper executable copied from the running binary on Windows.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const HELPER_EXE_NAME: &str = "tokensave-upgrade-helper.exe";

/// Cooperative Windows upgrade lock shared with `src/windows_upgrade/constants.rs`
/// and `scripts/upgrade-windows.ps1`.
#[cfg(any(windows, test))]
#[cfg(windows)]
pub(super) const WINDOWS_COOPERATIVE_LOCK_FILE: &str = "tokensave.cargo-upgrade.lock";

/// Timeout for release metadata and checksum manifest requests.
pub(super) const METADATA_TIMEOUT: Duration = Duration::from_secs(30);

/// Timeout for downloading precompiled release archives.
pub(super) const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(5);

/// Timeout for short subprocess probes (`cargo --version`, `rustc --version`,
/// and staged `tokensave --version`).
pub(super) const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum response body accepted from crates.io metadata queries (4 MiB).
pub(super) const MAX_CRATES_IO_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum text size accepted for `SHA256SUMS` listings (256 KiB).
pub(super) const MAX_SUMS_BYTES: u64 = 256 * 1024;

/// Maximum bytes read from stdout or stderr of a version probe (64 KiB).
pub(super) const MAX_PROBE_OUTPUT_BYTES: u64 = 64 * 1024;

/// Minimum supported Rust compiler version (`rust-version` in `Cargo.toml`).
pub(super) const MIN_RUSTC_VERSION: (u64, u64, u64) = (1, 95, 0);

/// Human-readable minimum Rust compiler version string.
pub(super) const MIN_RUSTC_VERSION_STR: &str = "1.95.0";

/// Poll interval when waiting for short subprocess probes.
pub(super) const PROBE_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Retry count when spawning a freshly written executable hits `ETXTBSY`.
pub(super) const SPAWN_BUSY_RETRIES: usize = 4;

/// Backoff between `ETXTBSY` spawn retries.
pub(super) const SPAWN_BUSY_RETRY_DELAY: Duration = Duration::from_millis(20);

/// Maximum wait to acquire `tokensave.cargo-upgrade.lock` on Windows.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WINDOWS_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);

/// Grace period for cooperative `tokensave` servers to exit on Windows.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WINDOWS_PROCESS_EXIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Short in-process retry window for transient rename locks on Windows.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WINDOWS_RENAME_RETRY_WINDOW: Duration = Duration::from_millis(600);

/// Default timeout for the Windows deferred replacement helper.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WINDOWS_DEFERRED_TIMEOUT: Duration = Duration::from_secs(30);

/// Poll interval while waiting on Windows process exit or file locks.
#[cfg(windows)]
#[cfg(windows)]
pub(super) const WINDOWS_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Notice displayed whenever an upgrade compiles `tokensave` locally via Cargo.
pub(super) const LOCAL_COMPILATION_NOTICE: &str = "\
  Note: building from crates.io compiles tokensave locally with Cargo;\n  \
  locally compiled binaries are not equivalent to signed release assets.";

/// Test-only loopback override for the GitHub API base URL.
#[cfg(any(test, feature = "test-transport"))]
#[cfg(feature = "test-transport")]
pub const TEST_GITHUB_API_ENV: &str = "TOKENSAVE_UPGRADE_TEST_GITHUB_API";

/// Test-only loopback override for the crates.io crate metadata endpoint.
#[cfg(any(test, feature = "test-transport"))]
#[cfg(feature = "test-transport")]
pub const TEST_CRATES_URL_ENV: &str = "TOKENSAVE_UPGRADE_TEST_CRATES_URL";

/// Test-only override for the Windows deferred lock wait timeout in milliseconds.
#[cfg(all(windows, any(test, feature = "test-transport")))]
#[cfg(all(windows, any(test, feature = "test-transport")))]
pub const TEST_LOCK_WAIT_MS_ENV: &str = "TOKENSAVE_UPGRADE_TEST_LOCK_WAIT_MS";

/// Let the Windows integration test capture deferred worker errors.
#[cfg(all(windows, feature = "test-transport"))]
pub const TEST_WORKER_STDERR_ENV: &str = "TOKENSAVE_UPGRADE_TEST_WORKER_STDERR";

/// Maximum bytes read for the interactive release-candidate prompt answer.
pub(super) const MAX_PROMPT_ANSWER_BYTES: u64 = 256;
