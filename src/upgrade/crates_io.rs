//! Crates.io version discovery, Rust toolchain validation, and staged Cargo
//! installation for `tokensave upgrade`.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::cloud;
use crate::errors::{Result, TokenSaveError};
use crate::purge::constants::{
    CARGO_BIN_DIR, CARGO_DEFAULT_HOME_DIR, CARGO_HOME_ENV, PACKAGE_NAME,
};

use super::constants::{
    CRATES_IO_USER_AGENT, LOCAL_COMPILATION_NOTICE, MAX_CRATES_IO_RESPONSE_BYTES,
    MAX_PROBE_OUTPUT_BYTES, METADATA_TIMEOUT, MIN_RUSTC_VERSION, MIN_RUSTC_VERSION_STR,
    PROBE_POLL_INTERVAL, PROBE_TIMEOUT, SPAWN_BUSY_RETRIES, SPAWN_BUSY_RETRY_DELAY,
};
use super::{exe_filename, new_staging_dir};

/// Verified Cargo and `rustc` executables ready for a staged crates.io build.
#[derive(Debug, Clone)]
pub(super) struct CargoToolchain {
    pub cargo: PathBuf,
    pub rustc: PathBuf,
    pub rustc_version: String,
}

/// Optional subprocess environment overrides used by isolated tests.
#[derive(Debug, Clone, Default)]
pub(super) struct ToolEnv {
    pub path: Option<OsString>,
    pub cargo_home: Option<PathBuf>,
    pub rustc: Option<OsString>,
}

impl ToolEnv {
    /// Reads the live process environment for Cargo and `rustc` resolution.
    pub(super) fn from_process() -> Self {
        let cargo_home = std::env::var_os(CARGO_HOME_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| crate::agents::home_dir().map(|h| h.join(CARGO_DEFAULT_HOME_DIR)));
        Self {
            path: std::env::var_os("PATH"),
            cargo_home,
            rustc: std::env::var_os("RUSTC").filter(|v| !v.is_empty()),
        }
    }
}

/// A compiled `tokensave` binary and its Cargo receipts inside a private
/// temporary directory.
pub(super) struct StagedCargoBuild {
    _dir: tempfile::TempDir,
    binary: PathBuf,
    root: PathBuf,
}

impl StagedCargoBuild {
    pub(super) fn binary_path(&self) -> &Path {
        &self.binary
    }

    pub(super) fn root_path(&self) -> &Path {
        &self.root
    }
}

#[derive(Deserialize)]
struct CratesIoResponse {
    versions: Vec<CrateVersionEntry>,
}

#[derive(Deserialize)]
struct CrateVersionEntry {
    num: String,
    yanked: bool,
    rust_version: Option<String>,
}

/// Parses a strict stable `MAJOR.MINOR.PATCH` version string, rejecting
/// prereleases (`-beta.1`), build metadata (`+...`), and malformed inputs.
pub(super) fn parse_stable_semver(version: &str) -> Option<(u64, u64, u64)> {
    if version.contains('-') || version.contains('+') {
        return None;
    }
    let mut parts = version.split('.');
    let mut next = || {
        let field = parts.next()?;
        if (field.len() > 1 && field.starts_with('0'))
            || !field.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        field.parse::<u64>().ok()
    };
    let major = next()?;
    let minor = next()?;
    let patch = next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[derive(Debug)]
pub(super) struct CrateRelease {
    pub version: String,
    pub rust_version: Option<String>,
}

/// Selects the newest non-yanked stable version from a crates.io crate payload.
pub(super) fn select_latest_stable_crate_version(json: &str) -> Result<CrateRelease> {
    let parsed: CratesIoResponse =
        serde_json::from_str(json).map_err(|e| TokenSaveError::Update {
            message: format!("failed to parse crates.io metadata: {e}"),
        })?;

    let mut best: Option<((u64, u64, u64), CrateVersionEntry)> = None;
    for entry in parsed.versions {
        if entry.yanked {
            continue;
        }
        let Some(tuple) = parse_stable_semver(&entry.num) else {
            continue;
        };
        if best.as_ref().is_none_or(|(prev, _)| tuple > *prev) {
            best = Some((tuple, entry));
        }
    }

    best.map(|(_, entry)| CrateRelease {
        version: entry.num,
        rust_version: entry.rust_version,
    })
    .ok_or_else(|| TokenSaveError::Update {
        message: format!("crates.io lists no non-yanked stable release for {PACKAGE_NAME}"),
    })
}

/// Selects the newest non-yanked prerelease (for example `8.0.0-rc.2`), by
/// semver precedence, from a crates.io crate payload. Build metadata and
/// malformed versions are skipped. `None` when crates.io lists none.
pub(super) fn select_latest_prerelease_crate_version(json: &str) -> Result<Option<CrateRelease>> {
    let parsed: CratesIoResponse =
        serde_json::from_str(json).map_err(|e| TokenSaveError::Update {
            message: format!("failed to parse crates.io metadata: {e}"),
        })?;
    let mut best: Option<CrateVersionEntry> = None;
    for entry in parsed.versions {
        let Some((core, _)) = entry.num.split_once('-') else {
            continue;
        };
        if entry.yanked || entry.num.contains('+') || parse_stable_semver(core).is_none() {
            continue;
        }
        let newer = best.as_ref().is_none_or(|prev| {
            cloud::compare_versions(&entry.num, &prev.num) == Some(std::cmp::Ordering::Greater)
        });
        if newer {
            best = Some(entry);
        }
    }
    Ok(best.map(|entry| CrateRelease {
        version: entry.num,
        rust_version: entry.rust_version,
    }))
}

/// The newest stable and prerelease versions crates.io offers.
pub(super) struct CrateChoices {
    /// Newest non-yanked stable release.
    pub stable: CrateRelease,
    /// Newest non-yanked prerelease, newer or not.
    pub candidate: Option<CrateRelease>,
}

/// Queries crates.io once for the newest stable and prerelease versions.
pub(super) fn fetch_crates_choices(api_url: &str) -> Result<CrateChoices> {
    let body = fetch_crates_metadata(api_url)?;
    Ok(CrateChoices {
        stable: select_latest_stable_crate_version(&body)?,
        candidate: select_latest_prerelease_crate_version(&body)?,
    })
}

/// Downloads the bounded crates.io metadata for `tokensave`.
fn fetch_crates_metadata(api_url: &str) -> Result<String> {
    let agent = cloud::agent_with_timeout(METADATA_TIMEOUT);
    agent
        .get(api_url)
        .header("User-Agent", CRATES_IO_USER_AGENT)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| TokenSaveError::Update {
            message: format!("failed to reach crates.io: {e}"),
        })?
        .body_mut()
        .with_config()
        .limit(MAX_CRATES_IO_RESPONSE_BYTES)
        .read_to_string()
        .map_err(|e| TokenSaveError::Update {
            message: format!("failed to read crates.io response: {e}"),
        })
}

fn candidate_filenames(stem: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![format!("{stem}.exe")]
    }
    #[cfg(not(windows))]
    {
        vec![stem.to_string()]
    }
}

fn find_in_dir(dir: &Path, stem: &str) -> Option<PathBuf> {
    for name in candidate_filenames(stem) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return std::path::absolute(candidate).ok();
        }
    }
    None
}

fn find_tool_binary(
    stem: &str,
    path_var: Option<&OsStr>,
    cargo_home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            if let Some(found) = find_in_dir(&dir, stem) {
                return Some(found);
            }
        }
    }
    if let Some(home) = cargo_home {
        let bin_dir = home.join(CARGO_BIN_DIR);
        if let Some(found) = find_in_dir(&bin_dir, stem) {
            return Some(found);
        }
    }
    None
}

fn resolve_rustc_path(cargo_path: &Path, tool_env: &ToolEnv) -> Option<PathBuf> {
    if let Some(explicit) = tool_env.rustc.as_deref() {
        let path = PathBuf::from(explicit);
        if path.components().count() > 1 {
            return std::path::absolute(path).ok().filter(|path| path.is_file());
        }
        if let Some(stem) = explicit.to_str() {
            return find_tool_binary(
                stem,
                tool_env.path.as_deref(),
                tool_env.cargo_home.as_deref(),
            );
        }
    }
    if let Some(sibling_dir) = cargo_path.parent() {
        if let Some(found) = find_in_dir(sibling_dir, "rustc") {
            return Some(found);
        }
    }
    find_tool_binary(
        "rustc",
        tool_env.path.as_deref(),
        tool_env.cargo_home.as_deref(),
    )
}

/// Extracts `(major, minor, patch, raw_version)` from `rustc --version` output.
pub(super) fn parse_rustc_version_output(output: &str) -> Option<((u64, u64, u64), String)> {
    for line in output.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("rustc ") else {
            continue;
        };
        let raw_token = rest.split_whitespace().next()?;
        let core = raw_token
            .split_once('-')
            .map_or(raw_token, |(base, _)| base);
        let core = core.split_once('+').map_or(core, |(base, _)| base);
        let tuple = parse_stable_semver(core)?;
        return Some((tuple, raw_token.to_string()));
    }
    None
}

/// Detects `cargo` and verifies that `rustc` meets `MIN_RUSTC_VERSION`.
pub(super) fn detect_cargo_toolchain(
    tool_env: &ToolEnv,
    release: &CrateRelease,
) -> Result<CargoToolchain> {
    let (minimum_rustc, minimum_display) = release
        .rust_version
        .as_deref()
        .and_then(|version| {
            let parsed = if version.bytes().filter(|&byte| byte == b'.').count() == 1 {
                parse_stable_semver(&format!("{version}.0"))
            } else {
                parse_stable_semver(version)
            }?;
            Some((parsed, version))
        })
        .unwrap_or((MIN_RUSTC_VERSION, MIN_RUSTC_VERSION_STR));
    let Some(cargo) = find_tool_binary(
        "cargo",
        tool_env.path.as_deref(),
        tool_env.cargo_home.as_deref(),
    ) else {
        return Err(TokenSaveError::Update {
            message: format!(
                "Cargo was not found on PATH.\n  \
                 Install Rust {minimum_display}+ via https://rustup.rs and ensure ~/.cargo/bin \
                 is on PATH, then retry `tokensave upgrade --source crates`."
            ),
        });
    };

    let cargo_probe = run_bounded_probe(&cargo, &["--version"], tool_env, &[], PROBE_TIMEOUT)
        .map_err(|e| TokenSaveError::Update {
            message: format!(
                "Cargo at '{}' could not be executed ({e}).\n  \
                 Reinstall or repair your Rust toolchain via https://rustup.rs (`rustup update stable`).",
                cargo.display()
            ),
        })?;
    if !cargo_probe.status.success() {
        return Err(TokenSaveError::Update {
            message: format!(
                "`cargo --version` failed ({}).\n  \
                 Repair your Rust toolchain with `rustup update stable` or https://rustup.rs.",
                cargo_probe.status
            ),
        });
    }

    let Some(rustc) = resolve_rustc_path(&cargo, tool_env) else {
        return Err(TokenSaveError::Update {
            message: format!(
                "Cargo is installed at '{}', but `rustc` was not found.\n  \
                 Install a compatible Rust compiler ({minimum_display}+) with \
                 `rustup toolchain install stable` or https://rustup.rs.",
                cargo.display()
            ),
        });
    };

    let rustc_probe = run_bounded_probe(&rustc, &["--version"], tool_env, &[], PROBE_TIMEOUT)
        .map_err(|e| TokenSaveError::Update {
            message: format!(
                "`rustc --version` at '{}' failed ({e}).\n  \
                 Install or repair Rust {minimum_display}+ via `rustup update stable`.",
                rustc.display()
            ),
        })?;
    if !rustc_probe.status.success() {
        return Err(TokenSaveError::Update {
            message: format!(
                "`rustc --version` exited with {}.\n  \
                 Ensure an active Rust {minimum_display}+ toolchain is configured (`rustup default stable`).",
                rustc_probe.status
            ),
        });
    }

    let combined = format!("{}\n{}", rustc_probe.stdout, rustc_probe.stderr);
    let Some((version_tuple, raw_version)) = parse_rustc_version_output(&combined) else {
        return Err(TokenSaveError::Update {
            message: format!(
                "could not determine Rust compiler version from `rustc --version` ({:?}).\n  \
                 Rust {minimum_display}+ is required; run `rustup update stable`.",
                combined.trim()
            ),
        });
    };

    if version_tuple < minimum_rustc {
        return Err(TokenSaveError::Update {
            message: format!(
                "Rust compiler {raw_version} is older than the minimum required version \
                 ({minimum_display}).\n  \
                 Update your toolchain with `rustup update stable`, then retry the upgrade."
            ),
        });
    }

    Ok(CargoToolchain {
        cargo,
        rustc,
        rustc_version: raw_version,
    })
}

struct ProbeOutput {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn spawn_with_busy_retry(cmd: &mut Command) -> std::io::Result<std::process::Child> {
    let mut attempts = 0usize;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err)
                if err.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && attempts < SPAWN_BUSY_RETRIES =>
            {
                attempts += 1;
                thread::sleep(SPAWN_BUSY_RETRY_DELAY);
            }
            Err(err) => return Err(err),
        }
    }
}

fn read_probe_output(mut file: fs::File) -> std::io::Result<String> {
    use std::io::Seek;
    file.rewind()?;
    let mut buf = Vec::new();
    file.take(MAX_PROBE_OUTPUT_BYTES).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn apply_tool_env(cmd: &mut Command, tool_env: &ToolEnv) {
    if let Some(path) = &tool_env.path {
        cmd.env("PATH", path);
    }
    if let Some(cargo_home) = &tool_env.cargo_home {
        cmd.env(CARGO_HOME_ENV, cargo_home);
    }
    if let Some(rustc) = &tool_env.rustc {
        cmd.env("RUSTC", rustc);
    }
}

fn run_bounded_probe(
    program: &Path,
    args: &[&str],
    tool_env: &ToolEnv,
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> std::result::Result<ProbeOutput, String> {
    let stdout_file = tempfile::tempfile().map_err(|error| error.to_string())?;
    let stderr_file = tempfile::tempfile().map_err(|error| error.to_string())?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(stdout_file.try_clone().map_err(|error| error.to_string())?)
        .stderr(stderr_file.try_clone().map_err(|error| error.to_string())?);
    apply_tool_env(&mut cmd, tool_env);
    for (key, value) in extra_env {
        cmd.env(key, value);
    }

    let mut child = spawn_with_busy_retry(&mut cmd).map_err(|e| e.to_string())?;

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {}s", timeout.as_secs()));
                }
                thread::sleep(PROBE_POLL_INTERVAL);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(err.to_string());
            }
        }
    };

    let stdout = read_probe_output(stdout_file).map_err(|error| error.to_string())?;
    let stderr = read_probe_output(stderr_file).map_err(|error| error.to_string())?;
    Ok(ProbeOutput {
        status,
        stdout,
        stderr,
    })
}

/// Parses `tokensave <version>` from `--version` stdout.
pub(super) fn parse_tokensave_version_output(output: &str) -> Option<&str> {
    for line in output.lines() {
        if let Some(rest) = line.trim().strip_prefix("tokensave ") {
            if !rest.is_empty() && !rest.chars().any(char::is_whitespace) {
                return Some(rest);
            }
        }
    }
    None
}

/// Validates that `binary` is a regular non-empty executable whose `--version`
/// output matches `expected_version`.
pub(super) fn validate_staged_binary(
    binary: &Path,
    expected_version: &str,
    tool_env: &ToolEnv,
) -> Result<()> {
    let metadata = fs::symlink_metadata(binary).map_err(|e| TokenSaveError::Update {
        message: format!(
            "staged executable '{}' is missing or inaccessible: {e}",
            binary.display()
        ),
    })?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        return Err(TokenSaveError::Update {
            message: format!(
                "staged executable '{}' is not a valid regular binary",
                binary.display()
            ),
        });
    }

    let probe = run_bounded_probe(
        binary,
        &["--version"],
        tool_env,
        &[
            ("TOKENSAVE_TELEMETRY", "off"),
            ("TOKENSAVE_UPDATE_CHECK", "off"),
            ("TOKENSAVE_SKIP_AGENT_MAINTENANCE", "1"),
        ],
        PROBE_TIMEOUT,
    )
    .map_err(|e| TokenSaveError::Update {
        message: format!("staged binary failed validation (`--version`): {e}"),
    })?;

    if !probe.status.success() {
        return Err(TokenSaveError::Update {
            message: format!(
                "staged binary exited with {} during `--version` validation",
                probe.status
            ),
        });
    }

    let reported = parse_tokensave_version_output(&probe.stdout);
    if reported != Some(expected_version) {
        return Err(TokenSaveError::Update {
            message: format!(
                "staged binary reported version {:?}, expected '{expected_version}' — \
                 refusing to replace the existing installation",
                reported.unwrap_or_else(|| probe.stdout.trim())
            ),
        });
    }

    Ok(())
}

/// Builds and stages `tokensave` v`version` from crates.io in a private staging
/// root and validates the compiled binary before returning it.
pub(super) fn stage_crates_io_install(
    toolchain: &CargoToolchain,
    version: &str,
    tool_env: &ToolEnv,
) -> Result<StagedCargoBuild> {
    let staging_dir = new_staging_dir()?;
    let root = staging_dir.path().to_path_buf();
    eprintln!("{LOCAL_COMPILATION_NOTICE}");
    eprintln!(
        "  Building v{version} from crates.io with rustc {} (`cargo install {PACKAGE_NAME} --version {version} --locked --force`)...",
        toolchain.rustc_version
    );

    let mut cmd = Command::new(&toolchain.cargo);
    cmd.args([
        "install",
        PACKAGE_NAME,
        "--version",
        version,
        "--locked",
        "--force",
        "--registry",
        "crates-io",
        "--root",
    ])
    .arg(&root)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::inherit());
    apply_tool_env(&mut cmd, tool_env);
    cmd.env("RUSTC", &toolchain.rustc);

    let mut child = spawn_with_busy_retry(&mut cmd).map_err(|e| TokenSaveError::Update {
        message: format!("failed to launch Cargo build: {e}"),
    })?;
    let status = child.wait().map_err(|e| TokenSaveError::Update {
        message: format!("failed while waiting for Cargo build: {e}"),
    })?;
    if !status.success() {
        return Err(TokenSaveError::Update {
            message: format!(
                "`cargo install {PACKAGE_NAME} --version {version} --locked --force` failed ({status}); \
                 the existing installation was left unchanged"
            ),
        });
    }

    let binary = root.join(CARGO_BIN_DIR).join(exe_filename());
    validate_staged_binary(&binary, version, tool_env)?;

    Ok(StagedCargoBuild {
        _dir: staging_dir,
        binary,
        root,
    })
}
