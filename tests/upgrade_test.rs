//! Exercise the CLI with a disposable managed installation.

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn cargo_upgrade_and_channel_switch_preserve_the_managed_executable() {
    let fixture = tempfile::tempdir().expect("fixture");
    let home = fixture.path();
    let root = home.join("cargo-root");
    let bin = root.join("bin");
    fs::create_dir_all(&bin).expect("Cargo bin");
    let binary = bin.join(format!("tokensave{}", std::env::consts::EXE_SUFFIX));
    let source = Path::new(env!("CARGO_BIN_EXE_tokensave"));
    // Give the running executable its own install path and independent contents.
    fs::copy(source, &binary).expect("copy test binary");
    let manifest = root.join(".crates2.json");
    let id = format!(
        "tokensave {} (registry+https://github.com/rust-lang/crates.io-index)",
        env!("CARGO_PKG_VERSION")
    );
    let receipt = serde_json::json!({"installs": { (id): {
        "bins": [binary.file_name().expect("executable name").to_string_lossy()],
        "profile": "release",
        "features": [],
        "all_features": false,
        "no_default_features": false
    }}})
    .to_string();
    fs::write(&manifest, &receipt).expect("write receipt");
    let original = fs::metadata(&binary).expect("binary metadata");
    let run = |args: &[&str]| {
        Command::new(&binary)
            .args(args)
            .current_dir(home)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("CARGO_HOME", &root)
            .output()
            .expect("run TokenSave")
    };

    for args in [
        &["upgrade", "--dry-run"][..],
        &["upgrade", "--standalone", "--kill"][..],
    ] {
        let output = run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        if args.contains(&"--dry-run") {
            // Prerelease builds use the same Cargo path; selection keeps them
            // from downgrading and asks before any newer prerelease (#1319).
            assert!(
                stderr
                    .contains("build a newer crates.io release and update this Cargo installation"),
                "{stderr}"
            );
            assert!(stderr.contains("Releases: stable only"), "{stderr}");
        } else if tokensave::cloud::is_beta() {
            assert!(
                stderr.contains("Repeat the original cargo install command"),
                "{stderr}"
            );
        } else {
            assert!(
                stderr.contains("cargo install tokensave --locked --force"),
                "{stderr}"
            );
        }
    }
    let other_channel = if tokensave::cloud::is_beta() {
        "stable"
    } else {
        "beta"
    };
    let output = run(&["channel", other_channel, "--standalone"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("Cannot switch this installation in place"));
    let final_metadata = fs::metadata(binary).expect("managed executable");
    assert_eq!(final_metadata.len(), original.len());
    assert_eq!(final_metadata.modified().ok(), original.modified().ok());
    assert_eq!(fs::read_to_string(manifest).expect("receipt"), receipt);
    assert!(!home.join(".tokensave").exists());
}

#[cfg(feature = "test-transport")]
mod crates_smoke {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::path::Path;
    use std::process::{Command, Output};
    use std::time::{Duration, Instant};

    const NEXT: &str = "9999.1.0";
    /// Mirrors `UPGRADE_PRERELEASE_ENV` in `src/upgrade/constants.rs`.
    const PRERELEASE_ENV: &str = "TOKENSAVE_UPGRADE_PRERELEASE";
    const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

    #[cfg(windows)]
    mod windows {
        use std::time::Duration;

        pub(super) const WORKER_LOG: &str = "upgrade-worker.log";
        // The detached worker rehashes the full debug CLI before committing
        // the transaction, which can be slow on shared Windows runners.
        pub(super) const COMPLETION_TIMEOUT: Duration = Duration::from_secs(90);
    }

    const TOOLS: &str = r#"
use std::{env, fs, path::PathBuf};

fn main() {
    let path = env::current_exe().unwrap();
    let name = path.file_stem().unwrap().to_str().unwrap();
    let args: Vec<_> = env::args().skip(1).collect();
    let version = env::var("TOKENSAVE_UPGRADE_SMOKE_VERSION").unwrap();
    if args == ["--version"] {
        match name {
            "cargo" => println!("cargo 1.100.1"),
            "rustc" => println!("rustc 1.100.1"),
            _ => println!("tokensave {version}"),
        }
        return;
    }
    assert_eq!(name, "cargo");
    assert_eq!(&args[..2], ["install", "tokensave"]);
    assert_eq!(argument(&args, "--version"), version);
    assert_eq!(argument(&args, "--registry"), "crates-io");
    assert!(args.contains(&"--locked".to_string()));
    assert!(args.contains(&"--force".to_string()));
    if env::var_os("TOKENSAVE_UPGRADE_SMOKE_FAIL").is_some() {
        std::process::exit(1);
    }
    let root = PathBuf::from(argument(&args, "--root"));
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let exe = format!("tokensave{}", env::consts::EXE_SUFFIX);
    fs::copy(path, bin.join(&exe)).unwrap();
    let id = format!("tokensave {version} (registry+https://github.com/rust-lang/crates.io-index)");
    fs::write(root.join(".crates2.json"), format!(
        "{{\"installs\":{{\"{id}\":{{\"bins\":[\"{exe}\"],\"profile\":\"release\",\"features\":[],\"all_features\":false,\"no_default_features\":false}}}}}}"
    )).unwrap();
    fs::write(root.join(".crates.toml"), format!("[v1]\n\"{id}\" = [\"{exe}\"]\n")).unwrap();
}

fn argument<'a>(args: &'a [String], key: &str) -> &'a str {
    let index = args.iter().position(|arg| arg == key).unwrap();
    &args[index + 1]
}
"#;

    fn executable(name: &str) -> String {
        format!("{name}{}", std::env::consts::EXE_SUFFIX)
    }

    fn serve_registry(listener: TcpListener) {
        let response = format!(
            r#"{{"versions":[{{"num":"{NEXT}","yanked":false}},{{"num":"9999.2.0","yanked":true}},{{"num":"9999.3.0-beta.1","yanked":false}}]}}"#
        );
        listener
            .set_nonblocking(true)
            .expect("nonblocking registry");
        for _ in 0..2 {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "missing registry request");
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(error) => panic!("registry request: {error}"),
                }
            };
            stream.set_nonblocking(false).expect("blocking connection");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let mut reader = BufReader::new(&stream);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).expect("HTTP header") == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            ).expect("registry response");
        }
    }

    fn copy_fixture_tools(dir: &Path) {
        let source = dir.join("tools.rs");
        let cargo = dir.join(executable("cargo"));
        fs::write(&source, TOOLS).expect("fixture source");
        let output = Command::new("rustc")
            .arg(source)
            .arg("-o")
            .arg(&cargo)
            .output()
            .expect("compile fixture");
        assert_success(&output);
        fs::copy(cargo, dir.join(executable("rustc"))).expect("fixture compiler");
    }

    fn assert_success(output: &Output) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn crates_upgrade_stages_exact_version_and_preserves_cargo_ownership() {
        if tokensave::cloud::is_beta() {
            return;
        }

        let temp = tempfile::tempdir().expect("fixture");
        let home = temp.path();
        let tools = home.join("tools");
        let root = home.join("cargo-root");
        let bin = root.join("bin");
        let binary = bin.join(executable("tokensave"));
        fs::create_dir_all(&bin).expect("Cargo bin");
        fs::create_dir(&tools).expect("tool directory");
        copy_fixture_tools(&tools);
        fs::copy(env!("CARGO_BIN_EXE_tokensave"), &binary).expect("copy test binary");
        let current = format!("tokensave {} ({REGISTRY})", env!("CARGO_PKG_VERSION"));
        let selected = format!("tokensave {NEXT} ({REGISTRY})");
        let other = format!("unrelated 1.0.0 ({REGISTRY})");
        let receipt = root.join(".crates2.json");
        let legacy = root.join(".crates.toml");
        let metadata = serde_json::json!({"installs": {
            (&current): {
                "bins": [executable("tokensave")],
                "profile": "release",
                "features": [],
                "all_features": false,
                "no_default_features": false
            },
            (&other): {"bins": ["unrelated"]}
        }})
        .to_string();
        fs::write(&receipt, &metadata).expect("write Cargo receipt");
        fs::write(
            &legacy,
            format!(
                "[v1]\n\"{current}\" = [\"{}\"]\n\"{other}\" = [\"unrelated\"]\n",
                executable("tokensave")
            ),
        )
        .expect("write legacy receipt");
        let listener = TcpListener::bind("127.0.0.1:0").expect("local registry");
        let url = format!(
            "http://{}",
            listener.local_addr().expect("registry address")
        );
        let server = std::thread::spawn(|| serve_registry(listener));
        let command = || {
            let mut command = Command::new(&binary);
            command
                .current_dir(home)
                .env("HOME", home)
                .env("USERPROFILE", home)
                .env("TOKENSAVE_USER_CONFIG_DIR", home.join(".tokensave"))
                .env("CARGO_HOME", &root)
                .env("PATH", &tools)
                .env("RUSTC", tools.join(executable("rustc")))
                .env("TOKENSAVE_UPGRADE_TEST_CRATES_URL", &url)
                .env("TOKENSAVE_UPGRADE_SMOKE_VERSION", NEXT)
                .env("NO_PROXY", "127.0.0.1")
                .env_remove(PRERELEASE_ENV);
            command
        };

        let preview = command()
            .args(["upgrade", "--source", "crates", "--dry-run"])
            .output()
            .expect("preview crates upgrade");
        assert_success(&preview);
        assert!(String::from_utf8_lossy(&preview.stderr).contains("Plan: build"));
        assert!(
            String::from_utf8_lossy(&preview.stderr).contains("Releases: stable only"),
            "release candidates are off by default"
        );

        // `upgrade_prerelease = true` in the user config opts in, and the
        // environment variable overrides it (#1319).
        let config_dir = home.join(".tokensave");
        fs::create_dir_all(&config_dir).expect("user config directory");
        let config = config_dir.join("config.toml");
        fs::write(&config, "upgrade_prerelease = true\n").expect("write user config");
        let opted_in = |output: &Output| {
            String::from_utf8_lossy(&output.stderr)
                .contains("Releases: newest stable release or newer release candidate")
        };
        let configured = command()
            .args(["upgrade", "--source", "crates", "--dry-run"])
            .output()
            .expect("preview with configured opt-in");
        assert_success(&configured);
        assert!(opted_in(&configured));
        let overridden = command()
            .args(["upgrade", "--source", "crates", "--dry-run"])
            .env(PRERELEASE_ENV, "0")
            .output()
            .expect("preview with the opt-in overridden");
        assert_success(&overridden);
        assert!(!opted_in(&overridden));
        fs::remove_file(&config).expect("remove user config");
        // The opt-in is a configuration setting, not a CLI option.
        let flag = command()
            .args(["upgrade", "--prerelease", "--dry-run"])
            .output()
            .expect("run with the removed flag");
        assert!(!flag.status.success(), "--prerelease is not a CLI option");
        let from_env = command()
            .args(["upgrade", "--source", "crates", "--dry-run"])
            .env(PRERELEASE_ENV, "1")
            .output()
            .expect("preview with the environment opt-in");
        assert_success(&from_env);
        assert!(opted_in(&from_env));

        let github = command()
            .args(["upgrade", "--source", "github"])
            .output()
            .expect("GitHub selection on a Cargo install");
        assert!(!github.status.success());

        let failed = command()
            .args(["upgrade", "--source", "crates"])
            .env("TOKENSAVE_UPGRADE_SMOKE_FAIL", "1")
            .output()
            .expect("simulated compile failure");
        assert!(!failed.status.success());
        assert!(String::from_utf8_lossy(&failed.stderr)
            .contains("existing installation was left unchanged"));
        assert_eq!(
            fs::read_to_string(&receipt).expect("existing Cargo receipt"),
            metadata
        );
        let version = command()
            .arg("--version")
            .output()
            .expect("old binary remains runnable");
        assert_success(&version);
        assert_eq!(
            String::from_utf8_lossy(&version.stdout).trim(),
            concat!("tokensave ", env!("CARGO_PKG_VERSION"))
        );

        #[cfg(windows)]
        let locked = {
            use std::os::windows::fs::OpenOptionsExt;
            const SHARE_READ_WRITE: u32 = 0x3;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(SHARE_READ_WRITE)
                .open(&binary)
                .expect("deny rename while an executable handle is open")
        };
        #[cfg(windows)]
        let worker_log = home.join(windows::WORKER_LOG);
        #[cfg(windows)]
        {
            let log = fs::File::create(&worker_log).expect("worker diagnostics file");
            let status = command()
                .arg("upgrade")
                .env(tokensave::upgrade::TEST_WORKER_STDERR_ENV, "1")
                .stderr(log)
                .status()
                .expect("automatic Cargo upgrade");
            let diagnostics = fs::read_to_string(&worker_log).expect("upgrade diagnostics");
            assert!(status.success(), "{diagnostics}");
            assert!(
                diagnostics.contains("scheduled deferred replacement"),
                "{diagnostics}"
            );
            drop(locked);
        }
        #[cfg(not(windows))]
        {
            // Without a terminal and without the opt-in, the newer
            // prerelease in the registry is reported but never selected.
            let upgrade = command()
                .arg("upgrade")
                .output()
                .expect("automatic Cargo upgrade");
            assert_success(&upgrade);
            let stderr = String::from_utf8_lossy(&upgrade.stderr);
            assert!(
                stderr.contains("Release candidate v9999.3.0-beta.1 is available"),
                "{stderr}"
            );
            assert!(!stderr.contains("[y/N]"), "{stderr}");
        }
        server.join().expect("registry server");

        #[cfg(windows)]
        let deadline = Instant::now() + windows::COMPLETION_TIMEOUT;
        #[cfg(not(windows))]
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let receipts = fs::read_to_string(&receipt).expect("Cargo receipt after upgrade");
            if receipts.contains(&selected) {
                assert!(receipts.contains(&other));
                assert!(!receipts.contains(&current));
                let legacy = fs::read_to_string(&legacy).expect("legacy receipt after upgrade");
                if legacy.contains(&selected) {
                    assert!(legacy.contains(&other));
                    assert!(!legacy.contains(&current));
                    break;
                }
            }
            if Instant::now() >= deadline {
                #[cfg(windows)]
                panic!(
                    "deferred installation did not finish\n{}",
                    fs::read_to_string(&worker_log).expect("worker diagnostics")
                );
                #[cfg(not(windows))]
                panic!("installation did not update both Cargo receipts");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let version = command()
            .arg("--version")
            .output()
            .expect("version after upgrade");
        assert_success(&version);
        assert_eq!(
            String::from_utf8_lossy(&version.stdout).trim(),
            format!("tokensave {NEXT}")
        );
    }
}
