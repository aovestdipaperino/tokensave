use std::path::Path;
use std::process::Command;

use tokensave::config::TOKENSAVE_DIR;
use tokensave::user_config::{self, UserConfig};

mod constants {
    pub(super) const HOME_ENV: &str = "HOME";
    pub(super) const PROFILE_ENV: &str = "USERPROFILE";
    pub(super) const USER_CONFIG_DIR_ENV: &str = "TOKENSAVE_USER_CONFIG_DIR";
    pub(super) const EXPECTED_CONFIG_DIR_ENV: &str = "TOKENSAVE_TEST_EXPECTED_HOME_CONFIG_DIR";
    pub(super) const TEST_NAME: &str = "config_and_state_follow_agent_home";
}

#[test]
fn config_and_state_follow_agent_home() {
    use constants::{
        EXPECTED_CONFIG_DIR_ENV, HOME_ENV, PROFILE_ENV, TEST_NAME, USER_CONFIG_DIR_ENV,
    };

    if let Some(expected) = std::env::var_os(EXPECTED_CONFIG_DIR_ENV) {
        // Check paths only so a regression cannot touch the real profile.
        for path in [user_config::config_path(), user_config::state_path()] {
            assert_eq!(
                path.as_deref().and_then(Path::parent),
                Some(Path::new(&expected))
            );
        }
        return;
    }

    let home = tempfile::tempdir().expect("create HOME fixture");
    let profile = tempfile::tempdir().expect("create USERPROFILE fixture");
    let override_dir = tempfile::tempdir().expect("create explicit config directory");
    let executable = std::env::current_exe().expect("locate test executable");
    let test_name = crate::common::qualified_test_name(module_path!(), TEST_NAME);
    let mut command = Command::new(executable);
    command
        .args(["--exact", &test_name])
        .env(PROFILE_ENV, profile.path())
        .env_remove(USER_CONFIG_DIR_ENV);

    command.env(HOME_ENV, home.path());
    check_config_directory(&mut command, &home.path().join(TOKENSAVE_DIR));

    command.env_remove(HOME_ENV);
    check_config_directory(&mut command, &profile.path().join(TOKENSAVE_DIR));

    command.env(HOME_ENV, "");
    check_config_directory(&mut command, &profile.path().join(TOKENSAVE_DIR));

    command
        .env(HOME_ENV, home.path())
        .env(USER_CONFIG_DIR_ENV, override_dir.path());
    check_config_directory(&mut command, override_dir.path());
}

fn check_config_directory(command: &mut Command, expected: &Path) {
    let output = command
        .env(constants::EXPECTED_CONFIG_DIR_ENV, expected)
        .output()
        .expect("run user config path check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "user config directory {} was not verified:\n{stdout}\n{}",
        expected.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn defaults_when_no_file() {
    let config = UserConfig::default();
    assert!(config.upload_enabled);
    assert_eq!(config.pending_upload, 0);
    assert_eq!(config.last_upload_at, 0);
    assert_eq!(config.last_worldwide_total, 0);
    assert_eq!(config.last_worldwide_fetch_at, 0);
    assert_eq!(config.last_flush_attempt_at, 0);
}

#[test]
fn round_trip_serialization() {
    let mut config = UserConfig::default();
    config.upload_enabled = false;
    config.pending_upload = 12345;
    config.last_upload_at = 1711375200;
    config.last_worldwide_total = 2847561;
    config.last_worldwide_fetch_at = 1711375200;
    config.last_flush_attempt_at = 1711375100;
    config.installed_agents = vec!["claude".to_string()];
    config.watcher_debounce = "30s".to_string();
    config.last_installed_version = "1.2.3".to_string();
    config.extraction_timeout_secs = 60;
    let toml_str = toml::to_string_pretty(&config).unwrap();
    let parsed: UserConfig = toml::from_str(&toml_str).unwrap();
    assert!(!parsed.upload_enabled);
    assert_eq!(parsed.pending_upload, 12345);
    assert_eq!(parsed.last_worldwide_total, 2847561);
}

#[test]
fn missing_fields_use_defaults() {
    let toml_str = "upload_enabled = false\n";
    let parsed: UserConfig = toml::from_str(toml_str).unwrap();
    assert!(!parsed.upload_enabled);
    assert_eq!(parsed.pending_upload, 0);
    assert_eq!(parsed.last_upload_at, 0);
}

#[test]
fn unknown_fields_ignored() {
    let toml_str = "upload_enabled = true\nsome_future_field = 42\n";
    let parsed: UserConfig = toml::from_str(toml_str).unwrap();
    assert!(parsed.upload_enabled);
}

#[test]
fn old_daemon_debounce_field_still_deserializes() {
    let toml = r#"daemon_debounce = "30s""#;
    let cfg: tokensave::user_config::UserConfig = toml::from_str(toml).unwrap();
    assert_eq!(cfg.watcher_debounce, "30s");
}

#[test]
fn new_watcher_debounce_field_works() {
    let toml = r#"watcher_debounce = "45s""#;
    let cfg: tokensave::user_config::UserConfig = toml::from_str(toml).unwrap();
    assert_eq!(cfg.watcher_debounce, "45s");
}
