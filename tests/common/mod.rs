//! Shared helpers for integration tests.
//!
//! Compiled once into the shared `integration` test binary and once into each
//! isolated `[[test]]` target that declares it, so not every helper is used by
//! every binary.
#![allow(dead_code)]

use std::path::Path;
use std::process::Command;

use tokensave::agents::{expected_tool_perms, InstallContext, InstallScope};
use tokensave::types::{ExtractionResult, NodeKind};

/// Registers this package's version with tokensave-core before any test runs,
/// as `main` does before its first engine call.
///
/// Without it the test process falls back to core's default host version, a
/// stable release, while the `tokensave` binary under test reports the
/// package version. On a prerelease such as `8.0.0-rc.1` the binary keeps its
/// state under `.tokensave/beta/` and helpers like `config::get_tokensave_dir`
/// would look in `.tokensave/`.
// SAFETY: runs before `main`. The body only stores a `&'static str` in a
// `OnceLock`: no I/O, environment access, allocation-dependent runtime state
// or panics, so it does not rely on anything the Rust runtime sets up later.
#[ctor::ctor(unsafe)]
fn register_host_version() {
    tokensave::host::set_version(env!("CARGO_PKG_VERSION"));
}

/// Names of all extracted nodes of the given kind, in extraction order.
pub fn names_of(result: &ExtractionResult, kind: NodeKind) -> Vec<String> {
    result
        .nodes
        .iter()
        .filter(|n| n.kind == kind)
        .map(|n| n.name.clone())
        .collect()
}

/// A global-scope install context rooted at `home` with the default tool
/// permissions.
pub fn make_install_ctx(home: &Path) -> InstallContext {
    InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: "/usr/local/bin/tokensave".to_string(),
        tool_permissions: expected_tool_perms(),
        scope: InstallScope::Global,
        force_permission_style: false,
    }
}

/// Like [`make_install_ctx`], but creates a fake executable tokensave binary
/// under `home/bin` so healthcheck binary-exists checks pass.
pub fn make_install_ctx_with_real_bin(home: &Path) -> InstallContext {
    let bin_dir = home.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin_path = bin_dir.join("tokensave");
    std::fs::write(&bin_path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: bin_path.to_string_lossy().to_string(),
        tool_permissions: expected_tool_perms(),
        scope: InstallScope::Global,
        force_permission_style: false,
    }
}

/// Reads and parses a JSON file, panicking on I/O or parse errors.
pub fn read_json(path: &Path) -> serde_json::Value {
    let contents = std::fs::read_to_string(path).unwrap();
    serde_json::from_str(&contents).unwrap()
}

/// The libtest name of `test` declared in the module at `module_path`, for a
/// test that re-runs its own binary with `--exact`. libtest names omit the
/// crate, so `integration::sync_test` + `foo` is `sync_test::foo`, while a
/// test at the root of its own binary is just `foo`.
pub fn qualified_test_name(module_path: &str, test: &str) -> String {
    match module_path.split_once("::") {
        Some((_, module)) => format!("{module}::{test}"),
        None => test.to_string(),
    }
}

mod user_config_constants {
    pub(super) const CHILD_CONFIG_DIR_ENV: &str = "TOKENSAVE_MIGRATION_TEST_CONFIG_DIR";
    pub(super) const USER_CONFIG_DIR_ENV: &str = "TOKENSAVE_USER_CONFIG_DIR";
}

/// Re-run one test with a temporary user config directory. Only the child
/// returns true and may run code that loads or saves user state.
pub fn in_isolated_user_config(module_path: &str, test: &str) -> bool {
    use tokensave::user_config::{config_path, state_path};
    use user_config_constants::{CHILD_CONFIG_DIR_ENV, USER_CONFIG_DIR_ENV};

    if let Some(dir) = std::env::var_os(CHILD_CONFIG_DIR_ENV) {
        let dir = Path::new(&dir);
        for path in [config_path(), state_path()] {
            assert_eq!(
                path.as_deref().and_then(Path::parent),
                Some(dir),
                "migration must use the child test's configuration directory"
            );
        }
        return true;
    }

    let dir = tempfile::tempdir().expect("create isolated user config directory");
    let config_dir = dir
        .path()
        .canonicalize()
        .expect("resolve user config directory");
    let test_name = qualified_test_name(module_path, test);
    let output = Command::new(std::env::current_exe().expect("locate test executable"))
        .args(["--exact", &test_name, "--nocapture"])
        .env(CHILD_CONFIG_DIR_ENV, &config_dir)
        .env(USER_CONFIG_DIR_ENV, &config_dir)
        .output()
        .expect("run migration test with isolated user config");
    assert!(
        output.status.success(),
        "isolated {test_name} failed ({}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// `path` canonicalized and spelled the way tokensave reports a root: without
/// the `\\?\` verbatim prefix that [`Path::canonicalize`] adds on Windows.
/// Identical to `canonicalize` elsewhere (macOS still resolves `/var` to
/// `/private/var`).
pub fn reported_root(path: &Path) -> String {
    let canonical = path.canonicalize().unwrap().to_string_lossy().into_owned();
    if let Some(rest) = canonical.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = canonical.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        canonical
    }
}

/// `value` as it appears inside a JSON string or a JSON-quoted message, without
/// the surrounding quotes. A Windows path's backslashes come out doubled.
pub fn json_escaped(value: &str) -> String {
    let quoted = serde_json::to_string(value).unwrap();
    quoted[1..quoted.len() - 1].to_string()
}

#[allow(dead_code)]
pub mod stability;
