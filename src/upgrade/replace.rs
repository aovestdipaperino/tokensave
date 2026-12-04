//! Rollback-safe binary replacement, Cargo install-receipt updates, and the
//! Windows deferred replacement worker.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
#[cfg(windows)]
use std::path::PathBuf;

#[cfg(windows)]
use serde::{Deserialize, Serialize};

use crate::errors::{Result, TokenSaveError};
use crate::purge::constants::{
    CARGO_CRATES2_FILENAME, CARGO_CRATES2_INSTALLS_KEY, CARGO_CRATES_FILENAME,
    CARGO_CRATES_IO_SOURCE, CARGO_CRATES_V1_KEY, PACKAGE_NAME,
};
use crate::purge::provenance::{
    entry_lists_tokensave, is_tokensave_package_id, names_tokensave_binary,
};

use super::constants::BACKUP_SUFFIX;
#[cfg(windows)]
use super::constants::STAGED_BINARY_PREFIX;
use super::{io_err, record_previous_version_value, verify_standalone_bytes};

const MAX_CARGO_RECEIPT_BYTES: u64 = 4 * 1024 * 1024;

/// Prepared atomic update (with rollback snapshot) for `<cargo_root>/.crates2.json`
/// and `<cargo_root>/.crates.toml`.
#[derive(Debug, Clone)]
pub(super) struct CargoReceiptPlan {
    original_crates2: Option<Vec<u8>>,
    original_crates_toml: Option<Vec<u8>>,
    new_crates2: String,
    new_crates_toml: Option<String>,
}

impl CargoReceiptPlan {
    /// Builds a receipt update plan from `cargo_root` and an optional Cargo
    /// staging root before the installed executable is modified.
    pub(super) fn prepare(
        cargo_root: &Path,
        staged_cargo_root: Option<&Path>,
        version: &str,
        bin_name: &str,
    ) -> Result<Self> {
        let crates2_path = cargo_root.join(CARGO_CRATES2_FILENAME);
        let crates_toml_path = cargo_root.join(CARGO_CRATES_FILENAME);

        let original_crates2 = read_optional_bounded(&crates2_path)?;
        let original_crates_toml = read_optional_bounded(&crates_toml_path)?;

        let existing_crates2_str = original_crates2
            .as_deref()
            .map(|bytes| {
                std::str::from_utf8(bytes).map_err(|e| TokenSaveError::Update {
                    message: format!("invalid UTF-8 in '{}': {e}", crates2_path.display()),
                })
            })
            .transpose()?;

        let existing_toml_str = original_crates_toml
            .as_deref()
            .map(|bytes| {
                std::str::from_utf8(bytes).map_err(|e| TokenSaveError::Update {
                    message: format!("invalid UTF-8 in '{}': {e}", crates_toml_path.display()),
                })
            })
            .transpose()?;

        let staged_crates2_bytes = match staged_cargo_root {
            Some(root) => read_optional_bounded(&root.join(CARGO_CRATES2_FILENAME))?,
            None => None,
        };
        let staged_crates2_str = staged_crates2_bytes
            .as_deref()
            .map(|bytes| {
                std::str::from_utf8(bytes).map_err(|e| TokenSaveError::Update {
                    message: format!("invalid UTF-8 in staged {CARGO_CRATES2_FILENAME}: {e}"),
                })
            })
            .transpose()?;

        let staged_toml_bytes = match staged_cargo_root {
            Some(root) => read_optional_bounded(&root.join(CARGO_CRATES_FILENAME))?,
            None => None,
        };
        let staged_toml_str = staged_toml_bytes
            .as_deref()
            .map(|bytes| {
                std::str::from_utf8(bytes).map_err(|e| TokenSaveError::Update {
                    message: format!("invalid UTF-8 in staged {CARGO_CRATES_FILENAME}: {e}"),
                })
            })
            .transpose()?;

        let new_crates2 = merge_crates2_json(existing_crates2_str, staged_crates2_str, version)?;
        let new_crates_toml =
            merge_crates_toml(existing_toml_str, staged_toml_str, version, bin_name)?;

        Ok(Self {
            original_crates2,
            original_crates_toml,
            new_crates2,
            new_crates_toml,
        })
    }

    /// Writes the updated receipts atomically into `cargo_root`, rolling back
    /// if either write fails.
    pub(super) fn apply(&self, cargo_root: &Path) -> Result<()> {
        let crates2_path = cargo_root.join(CARGO_CRATES2_FILENAME);
        if read_optional_bounded(&crates2_path)? != self.original_crates2
            || read_optional_bounded(&cargo_root.join(CARGO_CRATES_FILENAME))?
                != self.original_crates_toml
        {
            return Err(TokenSaveError::Update {
                message: "Cargo install records changed during the upgrade; retry".into(),
            });
        }
        write_atomic_file(&crates2_path, self.new_crates2.as_bytes())?;

        if let Some(toml_body) = &self.new_crates_toml {
            let crates_toml_path = cargo_root.join(CARGO_CRATES_FILENAME);
            if let Err(err) = write_atomic_file(&crates_toml_path, toml_body.as_bytes()) {
                self.rollback(cargo_root);
                return Err(err);
            }
        }
        Ok(())
    }

    /// Best-effort rollback restoring the exact bytes observed before `apply`.
    pub(super) fn rollback(&self, cargo_root: &Path) {
        let crates2_path = cargo_root.join(CARGO_CRATES2_FILENAME);
        match &self.original_crates2 {
            Some(bytes) => {
                let _ = write_atomic_file(&crates2_path, bytes);
            }
            None => {
                let _ = fs::remove_file(&crates2_path);
            }
        }
        if self.new_crates_toml.is_some() {
            let crates_toml_path = cargo_root.join(CARGO_CRATES_FILENAME);
            match &self.original_crates_toml {
                Some(bytes) => {
                    let _ = write_atomic_file(&crates_toml_path, bytes);
                }
                None => {
                    let _ = fs::remove_file(&crates_toml_path);
                }
            }
        }
    }
}

fn read_optional_bounded(path: &Path) -> Result<Option<Vec<u8>>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(TokenSaveError::Update {
                message: format!("cannot inspect '{}': {err}", path.display()),
            });
        }
    };
    if !metadata.file_type().is_file() {
        return Err(TokenSaveError::Update {
            message: format!("expected '{}' to be a regular file", path.display()),
        });
    }
    let file = fs::File::open(path).map_err(io_err("cannot open Cargo receipt"))?;
    let mut buf = Vec::new();
    file.take(MAX_CARGO_RECEIPT_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(io_err("cannot read Cargo receipt"))?;
    if buf.len() as u64 > MAX_CARGO_RECEIPT_BYTES {
        return Err(TokenSaveError::Update {
            message: format!("Cargo receipt '{}' exceeds size limit", path.display()),
        });
    }
    Ok(Some(buf))
}

fn write_atomic_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    let dir = dest.parent().ok_or_else(|| TokenSaveError::Update {
        message: format!("cannot determine parent directory for '{}'", dest.display()),
    })?;
    let mut temp =
        tempfile::NamedTempFile::new_in(dir).map_err(io_err("cannot stage metadata file"))?;
    temp.write_all(bytes)
        .map_err(io_err("cannot write metadata file"))?;
    temp.as_file()
        .sync_all()
        .map_err(io_err("cannot flush metadata file"))?;
    temp.persist(dest)
        .map_err(|e| io_err("cannot commit metadata file")(e.error))?;
    Ok(())
}

/// Merges a `tokensave` install entry into `.crates2.json`, preserving all
/// other installed crates.
pub(super) fn merge_crates2_json(
    existing: Option<&str>,
    staged: Option<&str>,
    version: &str,
) -> Result<String> {
    let mut root: serde_json::Value = match existing {
        Some(raw) => serde_json::from_str(raw).map_err(|e| TokenSaveError::Update {
            message: format!("failed to parse existing {CARGO_CRATES2_FILENAME}: {e}"),
        })?,
        None => serde_json::json!({ CARGO_CRATES2_INSTALLS_KEY: {} }),
    };

    let Some(root_obj) = root.as_object_mut() else {
        return Err(TokenSaveError::Update {
            message: format!("{CARGO_CRATES2_FILENAME} root must be a JSON object"),
        });
    };
    let installs_val = root_obj
        .entry(CARGO_CRATES2_INSTALLS_KEY.to_string())
        .or_insert_with(|| serde_json::json!({}));
    let Some(installs) = installs_val.as_object_mut() else {
        return Err(TokenSaveError::Update {
            message: format!(
                "'{CARGO_CRATES2_INSTALLS_KEY}' in {CARGO_CRATES2_FILENAME} must be an object"
            ),
        });
    };

    installs.retain(|id, entry| !(is_tokensave_package_id(id) && entry_lists_tokensave(entry)));
    let package_id = format!("{PACKAGE_NAME} {version} ({CARGO_CRATES_IO_SOURCE})");
    let staged = staged.ok_or_else(|| TokenSaveError::Update {
        message: format!("staged install has no {CARGO_CRATES2_FILENAME}"),
    })?;
    let staged_value: serde_json::Value =
        serde_json::from_str(staged).map_err(|error| TokenSaveError::Update {
            message: format!("failed to parse staged {CARGO_CRATES2_FILENAME}: {error}"),
        })?;
    let entry = staged_value
        .get(CARGO_CRATES2_INSTALLS_KEY)
        .and_then(|installs| installs.get(&package_id))
        .filter(|entry| entry_lists_tokensave(entry))
        .ok_or_else(|| TokenSaveError::Update {
            message: format!("staged Cargo receipt does not identify {package_id}"),
        })?;
    installs.insert(package_id, entry.clone());
    let mut formatted =
        serde_json::to_string_pretty(&root).map_err(|e| TokenSaveError::Update {
            message: format!("failed to serialize {CARGO_CRATES2_FILENAME}: {e}"),
        })?;
    formatted.push('\n');
    Ok(formatted)
}

/// Merges a `tokensave` install entry into `.crates.toml` when present,
/// preserving all other `[v1]` crate entries.
pub(super) fn merge_crates_toml(
    existing: Option<&str>,
    staged: Option<&str>,
    version: &str,
    bin_name: &str,
) -> Result<Option<String>> {
    if existing.is_none() && staged.is_none() {
        return Ok(None);
    }

    let mut doc: toml::Table = match existing {
        Some(raw) => raw
            .parse::<toml::Table>()
            .map_err(|e| TokenSaveError::Update {
                message: format!("failed to parse existing {CARGO_CRATES_FILENAME}: {e}"),
            })?,
        None => toml::Table::new(),
    };

    let v1_val = doc
        .entry(CARGO_CRATES_V1_KEY.to_string())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    let Some(v1) = v1_val.as_table_mut() else {
        return Err(TokenSaveError::Update {
            message: format!("'{CARGO_CRATES_V1_KEY}' in {CARGO_CRATES_FILENAME} must be a table"),
        });
    };

    v1.retain(|id, bins| {
        let matches_bin = bins.as_array().is_some_and(|entries| {
            entries
                .iter()
                .filter_map(toml::Value::as_str)
                .any(names_tokensave_binary)
        });
        !(is_tokensave_package_id(id) && matches_bin)
    });
    let package_id = format!("{PACKAGE_NAME} {version} ({CARGO_CRATES_IO_SOURCE})");
    let staged = staged.ok_or_else(|| TokenSaveError::Update {
        message: format!("staged install has no {CARGO_CRATES_FILENAME}"),
    })?;
    let staged_doc = staged
        .parse::<toml::Table>()
        .map_err(|error| TokenSaveError::Update {
            message: format!("failed to parse staged {CARGO_CRATES_FILENAME}: {error}"),
        })?;
    let bins = staged_doc
        .get(CARGO_CRATES_V1_KEY)
        .and_then(|table| table.get(&package_id))
        .and_then(toml::Value::as_array)
        .filter(|bins| bins.iter().any(|entry| entry.as_str() == Some(bin_name)))
        .ok_or_else(|| TokenSaveError::Update {
            message: format!("staged Cargo receipt does not identify {package_id}"),
        })?;
    v1.insert(package_id, toml::Value::Array(bins.clone()));

    let serialized = toml::to_string(&doc).map_err(|e| TokenSaveError::Update {
        message: format!("failed to serialize {CARGO_CRATES_FILENAME}: {e}"),
    })?;
    Ok(Some(serialized))
}

#[cfg(windows)]
fn receipt_digest(bytes: Option<&[u8]>) -> Option<[u8; 32]> {
    use sha2::Digest;
    bytes.map(|bytes| sha2::Sha256::digest(bytes).into())
}

fn restore_backup(backup: &Path, target: &Path) -> Result<()> {
    fs::rename(backup, target).map_err(|error| TokenSaveError::Update {
        message: format!(
            "could not restore '{}' from '{}': {error}",
            target.display(),
            backup.display()
        ),
    })
}

fn random_hex_token() -> Result<String> {
    use std::fmt::Write;
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|e| TokenSaveError::Update {
        message: format!("failed to generate random token: {e}"),
    })?;
    let mut out = String::with_capacity(64);
    for byte in raw {
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

/// Replaces `target_exe` with `staged_binary`, preserving a backup and
/// restoring it automatically if replacement or metadata updates fail.
pub(super) fn replace_binary_with_rollback(
    staged_binary: &Path,
    target_exe: &Path,
    expected_published: Option<&Path>,
    cargo_update: Option<(&Path, &CargoReceiptPlan)>,
    previous_version: Option<&str>,
    simulate_post_backup_failure: bool,
) -> Result<()> {
    let meta = fs::symlink_metadata(target_exe).map_err(io_err("cannot inspect executable"))?;
    if !meta.file_type().is_file() {
        return Err(TokenSaveError::Update {
            message: format!(
                "refusing to replace non-regular executable '{}'",
                target_exe.display()
            ),
        });
    }

    #[cfg(unix)]
    {
        replace_unix(
            staged_binary,
            target_exe,
            expected_published,
            cargo_update,
            previous_version,
            simulate_post_backup_failure,
        )
    }

    #[cfg(windows)]
    {
        replace_windows(
            staged_binary,
            target_exe,
            expected_published,
            cargo_update,
            previous_version,
            simulate_post_backup_failure,
        )
    }
}

#[cfg(unix)]
fn replace_unix(
    staged_binary: &Path,
    target_exe: &Path,
    expected_published: Option<&Path>,
    cargo_update: Option<(&Path, &CargoReceiptPlan)>,
    previous_version: Option<&str>,
    simulate_post_backup_failure: bool,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let bin_dir = target_exe.parent().ok_or_else(|| TokenSaveError::Config {
        message: "cannot determine target directory".into(),
    })?;
    let exe_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(PACKAGE_NAME);
    let token = random_hex_token()?;
    let short_id = &token[..16];
    let backup_path = bin_dir.join(format!("{exe_name}{BACKUP_SUFFIX}.{short_id}"));

    fs::copy(target_exe, &backup_path).map_err(io_err("cannot create executable backup"))?;
    let _ = fs::set_permissions(&backup_path, fs::Permissions::from_mode(0o755));

    let temp = match tempfile::NamedTempFile::new_in(bin_dir) {
        Ok(file) => file,
        Err(err) => {
            let _ = fs::remove_file(&backup_path);
            return Err(io_err("cannot stage new binary")(err));
        }
    };
    if let Err(err) = fs::copy(staged_binary, temp.path()) {
        let _ = fs::remove_file(&backup_path);
        return Err(io_err("cannot copy new binary")(err));
    }
    if let Err(err) = temp
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))
    {
        let _ = fs::remove_file(&backup_path);
        return Err(io_err("cannot set executable mode")(err));
    }

    if let Some(published) = expected_published {
        if let Err(err) = verify_standalone_bytes(target_exe, published) {
            let _ = fs::remove_file(&backup_path);
            return Err(err);
        }
    }

    if simulate_post_backup_failure {
        restore_backup(&backup_path, target_exe)?;
        return Err(TokenSaveError::Update {
            message: "simulated replacement failure; restored previous executable".into(),
        });
    }

    if let Err(persist_err) = temp.persist(target_exe) {
        if !target_exe.exists() {
            restore_backup(&backup_path, target_exe)?;
        } else {
            let _ = fs::remove_file(&backup_path);
        }
        return Err(io_err("cannot replace binary")(persist_err.error));
    }

    if let Some((cargo_root, plan)) = cargo_update {
        if let Err(err) = plan.apply(cargo_root) {
            restore_backup(&backup_path, target_exe)?;
            return Err(err);
        }
    }

    let _ = fs::remove_file(&backup_path);
    if let Some(prev) = previous_version {
        record_previous_version_value(prev);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Windows replacement & deferred lock worker
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[derive(Serialize, Deserialize)]
struct WorkerCargoPayload {
    cargo_root: PathBuf,
    new_crates2: String,
    new_crates_toml: Option<String>,
    crates2_digest: Option<[u8; 32]>,
    crates_toml_digest: Option<[u8; 32]>,
}

#[cfg(windows)]
#[derive(Serialize, Deserialize)]
struct WorkerJob {
    token_hex: String,
    wait_pid: u32,
    staged: Option<PathBuf>,
    target: PathBuf,
    backup: PathBuf,
    cargo: Option<WorkerCargoPayload>,
    previous_version: Option<String>,
    target_digest: Option<[u8; 32]>,
    staged_digest: Option<[u8; 32]>,
}

#[cfg(windows)]
fn is_windows_lock_error(err: &std::io::Error) -> bool {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    };
    matches!(
        err.raw_os_error(),
        Some(code)
            if code == ERROR_SHARING_VIOLATION as i32
                || code == ERROR_LOCK_VIOLATION as i32
                || code == ERROR_ACCESS_DENIED as i32
    )
}

#[cfg(windows)]
fn acquire_windows_upgrade_lock(bin_dir: &Path, timeout: std::time::Duration) -> Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Instant;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    use super::constants::{WINDOWS_COOPERATIVE_LOCK_FILE, WINDOWS_POLL_INTERVAL};

    let marker = bin_dir.join(WINDOWS_COOPERATIVE_LOCK_FILE);
    let deadline = Instant::now() + timeout;
    loop {
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&marker)
        {
            Ok(file) => return Ok(file),
            Err(err)
                if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(WINDOWS_POLL_INTERVAL);
            }
            Err(err) => {
                return Err(TokenSaveError::Update {
                    message: format!(
                        "cannot acquire upgrade lock at '{}': {err}",
                        marker.display()
                    ),
                });
            }
        }
    }
}

#[cfg(windows)]
fn wait_for_sibling_target_processes(target_exe: &Path, timeout: std::time::Duration) {
    use std::time::Instant;
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

    use super::constants::WINDOWS_POLL_INTERVAL;

    let self_pid = std::process::id();
    let canonical_target = target_exe
        .canonicalize()
        .unwrap_or_else(|_| target_exe.to_path_buf());
    let deadline = Instant::now() + timeout;

    while Instant::now() < deadline {
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::new().with_exe(sysinfo::UpdateKind::Always),
        );
        let any_running = sys.processes().values().any(|proc| {
            proc.pid().as_u32() != self_pid
                && proc.exe().is_some_and(|exe| {
                    exe.as_os_str()
                        .eq_ignore_ascii_case(canonical_target.as_os_str())
                        || exe.as_os_str().eq_ignore_ascii_case(target_exe.as_os_str())
                        || exe.canonicalize().is_ok_and(|c| {
                            c.as_os_str()
                                .eq_ignore_ascii_case(canonical_target.as_os_str())
                        })
                })
        });
        if !any_running {
            return;
        }
        std::thread::sleep(WINDOWS_POLL_INTERVAL);
    }
}

#[cfg(windows)]
fn rename_with_retry(from: &Path, to: &Path, window: std::time::Duration) -> std::io::Result<()> {
    use super::constants::WINDOWS_POLL_INTERVAL;
    use std::time::Instant;

    let deadline = Instant::now() + window;
    loop {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if is_windows_lock_error(&err) && Instant::now() < deadline => {
                std::thread::sleep(WINDOWS_POLL_INTERVAL);
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(windows)]
fn replace_windows(
    staged_binary: &Path,
    target_exe: &Path,
    expected_published: Option<&Path>,
    cargo_update: Option<(&Path, &CargoReceiptPlan)>,
    previous_version: Option<&str>,
    simulate_post_backup_failure: bool,
) -> Result<()> {
    use super::constants::{
        WINDOWS_LOCK_ACQUIRE_TIMEOUT, WINDOWS_PROCESS_EXIT_TIMEOUT, WINDOWS_RENAME_RETRY_WINDOW,
    };

    let bin_dir = target_exe.parent().ok_or_else(|| TokenSaveError::Config {
        message: "cannot determine target directory".into(),
    })?;

    let lock_guard = acquire_windows_upgrade_lock(bin_dir, WINDOWS_LOCK_ACQUIRE_TIMEOUT)?;
    wait_for_sibling_target_processes(target_exe, WINDOWS_PROCESS_EXIT_TIMEOUT);

    if let Some(published) = expected_published {
        verify_standalone_bytes(target_exe, published)?;
    }

    let token = random_hex_token()?;
    let short_id = &token[..16];
    let staged_in_bin = bin_dir.join(format!("{STAGED_BINARY_PREFIX}{short_id}.exe"));
    fs::copy(staged_binary, &staged_in_bin).map_err(io_err("cannot stage binary in target dir"))?;

    let exe_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("tokensave.exe");
    let backup_path = bin_dir.join(format!("{exe_name}{BACKUP_SUFFIX}.{short_id}"));

    match rename_with_retry(target_exe, &backup_path, WINDOWS_RENAME_RETRY_WINDOW) {
        Ok(()) => {
            let swap_result = if simulate_post_backup_failure {
                Err(std::io::Error::other(
                    "simulated post-backup replacement failure",
                ))
            } else {
                fs::rename(&staged_in_bin, target_exe)
            };

            if let Err(err) = swap_result {
                restore_backup(&backup_path, target_exe)?;
                let _ = fs::remove_file(&staged_in_bin);
                return Err(TokenSaveError::Update {
                    message: format!(
                        "binary replacement failed ({err}); restored previous executable"
                    ),
                });
            }

            if let Some((cargo_root, plan)) = cargo_update {
                if let Err(err) = plan.apply(cargo_root) {
                    let _ = fs::remove_file(target_exe);
                    restore_backup(&backup_path, target_exe)?;
                    return Err(err);
                }
            }

            if let Some(prev) = previous_version {
                record_previous_version_value(prev);
            }
            drop(lock_guard);

            if fs::remove_file(&backup_path).is_err() {
                let _ = spawn_windows_worker(
                    std::process::id(),
                    None,
                    target_exe,
                    &backup_path,
                    None,
                    None,
                );
            }
            Ok(())
        }
        Err(lock_err) if is_windows_lock_error(&lock_err) => {
            if simulate_post_backup_failure {
                let _ = fs::remove_file(&staged_in_bin);
                return Err(TokenSaveError::Update {
                    message: "simulated replacement failure while target executable was locked"
                        .into(),
                });
            }

            if let Err(spawn_err) = spawn_windows_worker(
                std::process::id(),
                Some(&staged_in_bin),
                target_exe,
                &backup_path,
                cargo_update,
                previous_version,
            ) {
                let _ = fs::remove_file(&staged_in_bin);
                return Err(TokenSaveError::Update {
                    message: format!(
                        "executable '{}' is locked ({lock_err}) and deferred replacement \
                         could not be scheduled ({spawn_err}); existing installation is unchanged",
                        target_exe.display()
                    ),
                });
            }

            eprintln!(
                "  Executable is currently locked; scheduled deferred replacement to \
                 complete once the lock is released."
            );
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(&staged_in_bin);
            Err(TokenSaveError::Update {
                message: format!(
                    "cannot move '{}' for replacement: {err}",
                    target_exe.display()
                ),
            })
        }
    }
}

#[cfg(windows)]
fn spawn_windows_worker(
    wait_pid: u32,
    staged_in_bin: Option<&Path>,
    target_exe: &Path,
    backup_path: &Path,
    cargo_update: Option<(&Path, &CargoReceiptPlan)>,
    previous_version: Option<&str>,
) -> Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    use super::constants::{
        HELPER_DIR_PREFIX, HELPER_EXE_NAME, HELPER_JOB_FILENAME, WORKER_JOB_ENV, WORKER_SUBCOMMAND,
        WORKER_TOKEN_ENV,
    };

    let target_digest = staged_in_bin
        .map(|_| super::binary_digest(target_exe).map(Into::into))
        .transpose()?;
    let staged_digest = staged_in_bin
        .map(|path| super::binary_digest(path).map(Into::into))
        .transpose()?;
    let current_exe = std::env::current_exe().map_err(io_err("cannot locate current exe"))?;
    let helper_dir = tempfile::Builder::new()
        .prefix(HELPER_DIR_PREFIX)
        .tempdir()
        .map_err(io_err("cannot create helper temp dir"))?
        .keep();

    let helper_exe = helper_dir.join(HELPER_EXE_NAME);
    if let Err(err) = fs::copy(
        if staged_in_bin.is_some() {
            current_exe.as_path()
        } else {
            backup_path
        },
        &helper_exe,
    ) {
        let _ = fs::remove_dir_all(&helper_dir);
        return Err(io_err("cannot copy upgrade helper executable")(err));
    }

    let token_hex = match random_hex_token() {
        Ok(tok) => tok,
        Err(err) => {
            let _ = fs::remove_dir_all(&helper_dir);
            return Err(err);
        }
    };

    let job = WorkerJob {
        token_hex: token_hex.clone(),
        wait_pid,
        staged: staged_in_bin.map(Path::to_path_buf),
        target: target_exe.to_path_buf(),
        backup: backup_path.to_path_buf(),
        cargo: cargo_update.map(|(root, plan)| WorkerCargoPayload {
            cargo_root: root.to_path_buf(),
            new_crates2: plan.new_crates2.clone(),
            new_crates_toml: plan.new_crates_toml.clone(),
            crates2_digest: receipt_digest(plan.original_crates2.as_deref()),
            crates_toml_digest: receipt_digest(plan.original_crates_toml.as_deref()),
        }),
        previous_version: previous_version.map(str::to_string),
        target_digest,
        staged_digest,
    };

    let job_path = helper_dir.join(HELPER_JOB_FILENAME);
    let serialized = match serde_json::to_vec(&job) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = fs::remove_dir_all(&helper_dir);
            return Err(TokenSaveError::Update {
                message: format!("cannot serialize helper job: {err}"),
            });
        }
    };
    if let Err(err) = write_atomic_file(&job_path, &serialized) {
        let _ = fs::remove_dir_all(&helper_dir);
        return Err(err);
    }

    let mut cmd = Command::new(&helper_exe);
    cmd.arg(WORKER_SUBCOMMAND)
        .env(WORKER_TOKEN_ENV, &token_hex)
        .env(WORKER_JOB_ENV, &job_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);

    #[cfg(feature = "test-transport")]
    if std::env::var_os(super::constants::TEST_WORKER_STDERR_ENV).is_some() {
        cmd.stderr(Stdio::inherit());
    }

    #[cfg(any(test, feature = "test-transport"))]
    {
        use super::constants::TEST_LOCK_WAIT_MS_ENV;
        if let Some(val) = std::env::var_os(TEST_LOCK_WAIT_MS_ENV) {
            cmd.env(TEST_LOCK_WAIT_MS_ENV, val);
        }
    }

    if let Err(err) = cmd.spawn() {
        let _ = fs::remove_dir_all(&helper_dir);
        return Err(io_err("cannot spawn upgrade helper")(err));
    }
    Ok(())
}

#[cfg(windows)]
fn constant_time_hex_eq(a: &str, b: &str) -> bool {
    if a.len() != 64 || b.len() != 64 || !a.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let diff = a
        .as_bytes()
        .iter()
        .zip(b.as_bytes().iter())
        .fold(0u8, |acc, (lhs, rhs)| acc | (lhs ^ rhs));
    diff == 0
}

#[cfg(windows)]
fn worker_timeout() -> std::time::Duration {
    #[cfg(any(test, feature = "test-transport"))]
    {
        use super::constants::TEST_LOCK_WAIT_MS_ENV;
        if let Some(ms) = std::env::var(TEST_LOCK_WAIT_MS_ENV)
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
        {
            return std::time::Duration::from_millis(ms.clamp(50, 60_000));
        }
    }
    super::constants::WINDOWS_DEFERRED_TIMEOUT
}

#[cfg(windows)]
fn wait_for_pid_exit(pid: u32, deadline: std::time::Instant) {
    use super::constants::WINDOWS_POLL_INTERVAL;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    if pid == 0 {
        return;
    }
    let target_pid = Pid::from_u32(pid);
    while std::time::Instant::now() < deadline {
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target_pid]),
            true,
            ProcessRefreshKind::new(),
        );
        if sys.process(target_pid).is_none() {
            return;
        }
        std::thread::sleep(WINDOWS_POLL_INTERVAL);
    }
}

#[cfg(windows)]
struct DeferredHelper<'a>(&'a Path);

#[cfg(windows)]
impl Drop for DeferredHelper<'_> {
    fn drop(&mut self) {
        if self_replace::self_delete_outside_path(self.0).is_ok() {
            let _ = fs::remove_dir(self.0);
        }
    }
}

#[cfg(windows)]
struct DeferredStage<'a>(&'a Path);

#[cfg(windows)]
impl Drop for DeferredStage<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

/// Entry point for the hidden Windows `upgrade-worker` subcommand.
///
/// Requires a one-time 256-bit token matching the private job manifest, refuses
/// symlinks and non-`tokensave.exe` targets, and rolls back the previous binary
/// if replacement or metadata updates fail.
#[cfg(windows)]
pub fn run_windows_upgrade_worker() -> Result<()> {
    use super::constants::{
        HELPER_EXE_NAME, HELPER_JOB_FILENAME, WINDOWS_POLL_INTERVAL, WORKER_JOB_ENV,
        WORKER_TOKEN_ENV,
    };
    use super::is_tokensave_process_name;
    use std::time::Instant;

    let token_env = std::env::var(WORKER_TOKEN_ENV).map_err(|_| TokenSaveError::Update {
        message: "missing upgrade worker authentication token".into(),
    })?;
    let job_path = std::env::var_os(WORKER_JOB_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| TokenSaveError::Update {
            message: "missing upgrade worker job path".into(),
        })?;

    let helper = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .map_err(io_err("cannot locate upgrade helper"))?;
    let helper_dir = helper.parent().ok_or_else(|| TokenSaveError::Update {
        message: "upgrade helper has no directory".into(),
    })?;
    if helper.file_name().and_then(|name| name.to_str()) != Some(HELPER_EXE_NAME)
        || !helper_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(super::constants::HELPER_DIR_PREFIX))
        || job_path.file_name().and_then(|name| name.to_str()) != Some(HELPER_JOB_FILENAME)
        || job_path
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .as_deref()
            != Some(helper_dir)
    {
        return Err(TokenSaveError::Update {
            message: "upgrade job is outside its helper directory".into(),
        });
    }

    let job_path = helper_dir.join(HELPER_JOB_FILENAME);
    let job_bytes = read_optional_bounded(&job_path)?.ok_or_else(|| TokenSaveError::Update {
        message: "upgrade worker job manifest not found".into(),
    })?;
    let job: WorkerJob =
        serde_json::from_slice(&job_bytes).map_err(|e| TokenSaveError::Update {
            message: format!("invalid upgrade worker job manifest: {e}"),
        })?;

    if !constant_time_hex_eq(&token_env, &job.token_hex) {
        return Err(TokenSaveError::Update {
            message: "upgrade worker token mismatch".into(),
        });
    }

    fs::remove_file(&job_path).map_err(io_err("cannot consume upgrade job manifest"))?;
    let _helper_cleanup = DeferredHelper(helper_dir);

    let target_name = job
        .target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if !is_tokensave_process_name(target_name) {
        return Err(TokenSaveError::Update {
            message: "upgrade worker refused non-tokensave target".into(),
        });
    }
    let Some(bin_dir) = job.target.parent() else {
        return Err(TokenSaveError::Update {
            message: "upgrade worker target has no parent directory".into(),
        });
    };
    if job.backup.parent() != Some(bin_dir) {
        return Err(TokenSaveError::Update {
            message: "upgrade worker backup must reside next to target".into(),
        });
    }
    if fs::symlink_metadata(bin_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return Err(TokenSaveError::Update {
            message: "upgrade worker refused symlinked bin directory".into(),
        });
    }

    let timeout = worker_timeout();
    let deadline = Instant::now() + timeout;
    let _lock_guard = acquire_windows_upgrade_lock(bin_dir, timeout)?;
    wait_for_pid_exit(job.wait_pid, deadline);

    let Some(staged) = &job.staged else {
        // Cleanup-only mode: remove the leftover backup once the parent exits.
        while Instant::now() < deadline {
            if !job.backup.exists() || fs::remove_file(&job.backup).is_ok() {
                break;
            }
            std::thread::sleep(WINDOWS_POLL_INTERVAL);
        }
        return Ok(());
    };

    if job
        .cargo
        .as_ref()
        .is_some_and(|cargo| bin_dir.parent() != Some(cargo.cargo_root.as_path()))
    {
        return Err(TokenSaveError::Update {
            message: "upgrade worker refused Cargo records outside the install root".into(),
        });
    }
    if staged.parent() != Some(bin_dir) {
        return Err(TokenSaveError::Update {
            message: "upgrade worker staged file must reside next to target".into(),
        });
    }
    let _staged_cleanup = DeferredStage(staged);
    if !fs::symlink_metadata(staged)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
    {
        return Err(TokenSaveError::Update {
            message: "upgrade worker staged binary is missing or not a regular file".into(),
        });
    }
    if !fs::symlink_metadata(&job.target)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
    {
        let _ = fs::remove_file(staged);
        return Err(TokenSaveError::Update {
            message: "upgrade worker target is missing or not a regular file".into(),
        });
    }

    if Some(<[u8; 32]>::from(super::binary_digest(&job.target)?)) != job.target_digest
        || Some(<[u8; 32]>::from(super::binary_digest(staged)?)) != job.staged_digest
    {
        let _ = fs::remove_file(staged);
        return Err(TokenSaveError::Update {
            message: "executable changed before deferred replacement; retry".into(),
        });
    }

    let receipt_plan = job
        .cargo
        .as_ref()
        .map(|cargo| {
            let original_crates2 =
                read_optional_bounded(&cargo.cargo_root.join(CARGO_CRATES2_FILENAME))?;
            let original_crates_toml =
                read_optional_bounded(&cargo.cargo_root.join(CARGO_CRATES_FILENAME))?;
            if receipt_digest(original_crates2.as_deref()) != cargo.crates2_digest
                || receipt_digest(original_crates_toml.as_deref()) != cargo.crates_toml_digest
            {
                let _ = fs::remove_file(staged);
                return Err(TokenSaveError::Update {
                    message: "Cargo install records changed before deferred replacement; retry"
                        .into(),
                });
            }
            Ok((
                &cargo.cargo_root,
                CargoReceiptPlan {
                    original_crates2,
                    original_crates_toml,
                    new_crates2: cargo.new_crates2.clone(),
                    new_crates_toml: cargo.new_crates_toml.clone(),
                },
            ))
        })
        .transpose()?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if let Err(err) = rename_with_retry(&job.target, &job.backup, remaining) {
        let _ = fs::remove_file(staged);
        return Err(TokenSaveError::Update {
            message: format!(
                "timed out waiting for lock on '{}': {err}",
                job.target.display()
            ),
        });
    }

    if let Err(err) = fs::rename(staged, &job.target) {
        restore_backup(&job.backup, &job.target)?;
        let _ = fs::remove_file(staged);
        return Err(TokenSaveError::Update {
            message: format!("deferred replacement failed ({err}); restored previous executable"),
        });
    }

    if let Some((root, plan)) = &receipt_plan {
        if let Err(error) = plan.apply(root) {
            let _ = fs::remove_file(&job.target);
            restore_backup(&job.backup, &job.target)?;
            return Err(error);
        }
    }

    if let Some(prev) = &job.previous_version {
        record_previous_version_value(prev);
    }

    let cleanup_deadline = Instant::now() + std::time::Duration::from_secs(2);
    while Instant::now() < cleanup_deadline {
        if !job.backup.exists() || fs::remove_file(&job.backup).is_ok() {
            break;
        }
        std::thread::sleep(WINDOWS_POLL_INTERVAL);
    }

    Ok(())
}
