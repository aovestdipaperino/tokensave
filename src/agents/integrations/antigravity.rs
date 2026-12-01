//! Google Antigravity agent integration.
//!
//! Handles registration of the tokensave MCP server in Antigravity's native
//! MCP configuration files:
//!
//! - Global (Antigravity CLI `agy`, Antigravity 2.0, and Antigravity IDE):
//!   `~/.gemini/config/mcp_config.json`
//! - Project-local (`--local`):
//!   `<project>/.agents/mcp_config.json`
//!
//! Both use the `{"mcpServers": {"tokensave": {"command": "...", "args": ["serve"]}}}`
//! shape. Older `TokenSave` releases wrote `~/.gemini/antigravity/mcp_config.json`
//! and a flat `~/.gemini/antigravity-cli/plugins/tokensave.json` (#85), which
//! current Antigravity releases ignore (#1261); global `install` and `uninstall`
//! clean up those `TokenSave`-owned legacy artifacts while preserving unrelated
//! user configuration.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::agents::fs;
use crate::agents::preserve_mcp_command;
use crate::agents::traits::{
    AgentIntegration, DoctorCounters, HealthcheckContext, InstallContext, InstallScope,
};
use crate::agents::uninstall::{self, Removal, UninstallPlan};
use crate::errors::{Result, TokenSaveError};

/// Named paths, JSON keys, and diagnostic labels for Antigravity (#1261).
mod constants {
    pub const AGENT_NAME: &str = "Antigravity";
    pub const AGENT_ID: &str = "antigravity";

    pub const GEMINI_DIR: &str = ".gemini";
    pub const CONFIG_DIR: &str = "config";
    pub const LEGACY_APP_DIR: &str = "antigravity";
    pub const LEGACY_CLI_DIR: &str = "antigravity-cli";
    pub const IDE_DIR: &str = "antigravity-ide";
    pub const PLUGINS_DIR: &str = "plugins";
    pub const WORKSPACE_AGENTS_DIR: &str = ".agents";

    pub const MCP_CONFIG_FILE: &str = "mcp_config.json";
    pub const LEGACY_CLI_PLUGIN_FILE: &str = "tokensave.json";

    pub const MCP_SERVERS_KEY: &str = "mcpServers";
    pub const TOKENSAVE_SERVER_KEY: &str = "tokensave";
    pub const TOKENSAVE_COMMAND_POINTER: &str = "/mcpServers/tokensave/command";
    pub const COMMAND_KEY: &str = "command";
    pub const ARGS_KEY: &str = "args";
    pub const DISABLED_KEY: &str = "disabled";
    pub const SERVE_ARG: &str = "serve";

    pub const LEGACY_IDE_LABEL: &str = "Legacy MCP server";
    pub const LEGACY_CLI_PLUGIN_LABEL: &str = "Legacy CLI plugin";
}

/// Google Antigravity agent.
pub struct AntigravityIntegration;

fn global_mcp_config_path(home: &Path) -> PathBuf {
    home.join(constants::GEMINI_DIR)
        .join(constants::CONFIG_DIR)
        .join(constants::MCP_CONFIG_FILE)
}

fn project_mcp_config_path(project_path: &Path) -> PathBuf {
    project_path
        .join(constants::WORKSPACE_AGENTS_DIR)
        .join(constants::MCP_CONFIG_FILE)
}

fn mcp_config_path_for(ctx: &InstallContext) -> PathBuf {
    match &ctx.scope {
        InstallScope::Global => global_mcp_config_path(&ctx.home),
        InstallScope::Local { project_path } => project_mcp_config_path(project_path),
    }
}

/// Obsolete IDE MCP path written by `TokenSave` prior to #1261.
fn legacy_ide_mcp_config_path(home: &Path) -> PathBuf {
    home.join(constants::GEMINI_DIR)
        .join(constants::LEGACY_APP_DIR)
        .join(constants::MCP_CONFIG_FILE)
}

/// Obsolete flat CLI plugin file written by `TokenSave` #85 prior to #1261.
fn legacy_cli_plugin_path(home: &Path) -> PathBuf {
    home.join(constants::GEMINI_DIR)
        .join(constants::LEGACY_CLI_DIR)
        .join(constants::PLUGINS_DIR)
        .join(constants::LEGACY_CLI_PLUGIN_FILE)
}

impl AgentIntegration for AntigravityIntegration {
    fn name(&self) -> &'static str {
        constants::AGENT_NAME
    }

    fn id(&self) -> &'static str {
        constants::AGENT_ID
    }

    fn supports_local(&self) -> bool {
        true
    }

    fn install(&self, ctx: &InstallContext) -> Result<()> {
        let mcp_path = mcp_config_path_for(ctx);
        if let Some(parent) = mcp_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| TokenSaveError::Config {
                message: format!("failed to create directory {}: {e}", parent.display()),
            })?;
        }

        let backup = fs::backup_config_file(&mcp_path)?;
        let mut settings = match fs::load_json_file_strict(&mcp_path) {
            Ok(v) => v,
            Err(e) => {
                if let Some(ref b) = backup {
                    crate::agent_note!("  Backup preserved at: {}", b.display());
                }
                return Err(e);
            }
        };

        let Some(root) = settings.as_object_mut() else {
            if let Some(ref b) = backup {
                crate::agent_note!("  Backup preserved at: {}", b.display());
            }
            return Err(TokenSaveError::Config {
                message: format!("expected a JSON object in {}", mcp_path.display()),
            });
        };

        if root
            .get(constants::MCP_SERVERS_KEY)
            .is_some_and(|v| !v.is_object())
        {
            if let Some(ref b) = backup {
                crate::agent_note!("  Backup preserved at: {}", b.display());
            }
            return Err(TokenSaveError::Config {
                message: format!(
                    "expected `{}` to be a JSON object in {}",
                    constants::MCP_SERVERS_KEY,
                    mcp_path.display()
                ),
            });
        }

        let legacy_cmd = if ctx.is_local() {
            None
        } else {
            fs::load_json_file(&legacy_ide_mcp_config_path(&ctx.home))
                .pointer(constants::TOKENSAVE_COMMAND_POINTER)
                .cloned()
        };
        let existing_cmd = settings
            .pointer(constants::TOKENSAVE_COMMAND_POINTER)
            .or(legacy_cmd.as_ref());
        let bin = preserve_mcp_command(existing_cmd, &ctx.tokensave_bin);

        let mut entry = settings
            .get(constants::MCP_SERVERS_KEY)
            .and_then(|v| v.get(constants::TOKENSAVE_SERVER_KEY))
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        entry[constants::COMMAND_KEY] = json!(bin);
        entry[constants::ARGS_KEY] = json!([constants::SERVE_ARG]);
        settings[constants::MCP_SERVERS_KEY][constants::TOKENSAVE_SERVER_KEY] = entry;

        fs::safe_write_json_file(&mcp_path, &settings, backup.as_deref())?;
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Added tokensave MCP server to {}",
            mcp_path.display()
        );

        if !ctx.is_local() {
            cleanup_legacy_install(&ctx.home);
        }

        crate::agent_note!();
        crate::agent_note!("Setup complete. Next steps:");
        crate::agent_note!("  1. cd into your project and run: tokensave init");
        crate::agent_note!(
            "  2. Restart Antigravity (IDE, App, or `agy` CLI) — tokensave tools are now available"
        );
        Ok(())
    }

    fn uninstall(&self, ctx: &InstallContext) -> Result<()> {
        let mcp_path = mcp_config_path_for(ctx);
        uninstall_mcp_server(&mcp_path);

        if !ctx.is_local() {
            let legacy_ide = legacy_ide_mcp_config_path(&ctx.home);
            if legacy_ide.exists() {
                uninstall_mcp_server(&legacy_ide);
            }
            let legacy_plugin = legacy_cli_plugin_path(&ctx.home);
            if legacy_plugin.exists() {
                uninstall_legacy_cli_plugin(&legacy_plugin);
            }
        }

        crate::agent_note!();
        crate::agent_note!("Uninstall complete. Tokensave has been removed from Antigravity.");
        crate::agent_note!(
            "Restart Antigravity (IDE, App, or `agy` CLI) for changes to take effect."
        );
        Ok(())
    }

    fn plan_uninstall(&self, ctx: &InstallContext, plan: &mut UninstallPlan) -> Result<()> {
        let mcp_path = mcp_config_path_for(ctx);
        plan.mcp(&mcp_path, &[constants::MCP_SERVERS_KEY], false);

        if !ctx.is_local() {
            let legacy_ide = legacy_ide_mcp_config_path(&ctx.home);
            if path_present(&legacy_ide) {
                plan.json(constants::LEGACY_IDE_LABEL, &legacy_ide, false, |config| {
                    uninstall::remove_mcp(config, &[constants::MCP_SERVERS_KEY])
                });
            }

            let legacy_plugin = legacy_cli_plugin_path(&ctx.home);
            if path_present(&legacy_plugin) {
                plan.inspect(constants::LEGACY_CLI_PLUGIN_LABEL, &legacy_plugin, |text| {
                    Ok(is_exclusive_legacy_plugin(text).then_some(Removal::Delete))
                });
            }
        }
        Ok(())
    }

    fn healthcheck(&self, dc: &mut DoctorCounters, ctx: &HealthcheckContext) {
        crate::agent_note!("\n\x1b[1mAntigravity integration\x1b[0m");
        let project_ok = self.healthcheck_project(dc, ctx);
        doctor_check_global_settings(dc, &ctx.home, project_ok);
        doctor_check_legacy_locations(dc, &ctx.home);
    }

    fn healthcheck_project(&self, dc: &mut DoctorCounters, ctx: &HealthcheckContext) -> bool {
        if ctx.project_path == ctx.home {
            return false;
        }
        let mcp_path = project_mcp_config_path(&ctx.project_path);
        match inspect_mcp_config(&mcp_path) {
            ConfigReadOutcome::Missing => false,
            ConfigReadOutcome::ReadError(err) => {
                dc.fail(&format!("cannot read {}: {err}", mcp_path.display()));
                false
            }
            ConfigReadOutcome::ParseError(err) => {
                dc.fail(&format!(
                    "cannot parse {} as JSON: {err}",
                    mcp_path.display()
                ));
                false
            }
            ConfigReadOutcome::NotObject => {
                dc.fail(&format!("expected a JSON object in {}", mcp_path.display()));
                false
            }
            ConfigReadOutcome::Loaded(settings) => {
                let Some(server) = tokensave_server_object(&settings) else {
                    return false;
                };
                if !has_serve_arg(server) {
                    dc.fail(&format!(
                        "Antigravity project MCP server in {} is missing \"{}\" in args — \
                         run `tokensave install --local --agent {}`",
                        mcp_path.display(),
                        constants::SERVE_ARG,
                        constants::AGENT_ID
                    ));
                    return false;
                }
                if is_server_disabled(server) {
                    dc.warn(&format!(
                        "Antigravity project MCP server is disabled in {}",
                        mcp_path.display()
                    ));
                }
                dc.pass(&format!(
                    "Antigravity project MCP server registered in {}",
                    mcp_path.display()
                ));
                true
            }
        }
    }

    fn is_detected(&self, home: &Path) -> bool {
        let gemini = home.join(constants::GEMINI_DIR);
        gemini.join(constants::CONFIG_DIR).is_dir()
            || gemini.join(constants::LEGACY_APP_DIR).is_dir()
            || gemini.join(constants::LEGACY_CLI_DIR).is_dir()
            || gemini.join(constants::IDE_DIR).is_dir()
    }

    fn primary_config_path(&self, home: &Path) -> Option<PathBuf> {
        Some(global_mcp_config_path(home))
    }

    fn has_tokensave(&self, home: &Path) -> bool {
        [
            global_mcp_config_path(home),
            legacy_ide_mcp_config_path(home),
            legacy_cli_plugin_path(home),
        ]
        .iter()
        .any(|path| has_tokensave_entry(path))
    }
}

// ---------------------------------------------------------------------------
// Inspection & ownership helpers
// ---------------------------------------------------------------------------

enum ConfigReadOutcome {
    Missing,
    ReadError(io::Error),
    ParseError(serde_json::Error),
    NotObject,
    Loaded(Value),
}

fn inspect_mcp_config(path: &Path) -> ConfigReadOutcome {
    let contents = match std::fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return ConfigReadOutcome::Missing,
        Err(err) => return ConfigReadOutcome::ReadError(err),
    };
    if contents.trim().is_empty() {
        return ConfigReadOutcome::Loaded(json!({}));
    }
    match serde_json::from_str::<Value>(&contents) {
        Ok(value) if value.is_object() => ConfigReadOutcome::Loaded(value),
        Ok(_) => ConfigReadOutcome::NotObject,
        Err(err) => ConfigReadOutcome::ParseError(err),
    }
}

fn path_present(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(err) => err.kind() != io::ErrorKind::NotFound,
    }
}

fn tokensave_server_object(settings: &Value) -> Option<&serde_json::Map<String, Value>> {
    settings
        .get(constants::MCP_SERVERS_KEY)
        .and_then(|v| v.get(constants::TOKENSAVE_SERVER_KEY))
        .and_then(Value::as_object)
}

fn has_tokensave_entry(path: &Path) -> bool {
    matches!(
        inspect_mcp_config(path),
        ConfigReadOutcome::Loaded(ref settings) if tokensave_server_object(settings).is_some()
    )
}

fn has_serve_arg(server: &serde_json::Map<String, Value>) -> bool {
    server
        .get(constants::ARGS_KEY)
        .and_then(Value::as_array)
        .is_some_and(|args| {
            args.iter()
                .any(|v| v.as_str() == Some(constants::SERVE_ARG))
        })
}

fn is_server_disabled(server: &serde_json::Map<String, Value>) -> bool {
    server
        .get(constants::DISABLED_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_exclusive_legacy_plugin(text: &str) -> bool {
    let Ok(mut config) = fs::parse_config_json(text, false) else {
        return false;
    };
    let is_owned = uninstall::remove_mcp(&mut config, &[constants::MCP_SERVERS_KEY]);
    let only_empty_servers = config.as_object().is_some_and(|obj| obj.len() == 1)
        && config
            .get(constants::MCP_SERVERS_KEY)
            .and_then(Value::as_object)
            .is_some_and(serde_json::Map::is_empty);
    is_owned && only_empty_servers
}

// ---------------------------------------------------------------------------
// Legacy cleanup & uninstall helpers
// ---------------------------------------------------------------------------

/// Remove obsolete pre-#1261 `TokenSave` artifacts on global reinstall/upgrade
/// without failing if they are absent or contain unrelated user content.
fn cleanup_legacy_install(home: &Path) {
    let legacy_ide = legacy_ide_mcp_config_path(home);
    if legacy_ide.exists() {
        uninstall_mcp_server(&legacy_ide);
    }
    let legacy_plugin = legacy_cli_plugin_path(home);
    if legacy_plugin.exists() {
        uninstall_legacy_cli_plugin(&legacy_plugin);
    }
}

fn uninstall_mcp_server(mcp_path: &Path) {
    if !mcp_path.exists() {
        crate::agent_note!("  {} not found, skipping", mcp_path.display());
        return;
    }

    let Ok(contents) = std::fs::read_to_string(mcp_path) else {
        return;
    };
    let Ok(mut settings) = serde_json::from_str::<Value>(&contents) else {
        return;
    };

    if !uninstall::remove_mcp(&mut settings, &[constants::MCP_SERVERS_KEY]) {
        crate::agent_note!(
            "  No tokensave MCP server in {}, skipping",
            mcp_path.display()
        );
        return;
    }

    let is_empty = settings.as_object().is_some_and(|o| {
        o.iter().all(|(k, v)| {
            k == constants::MCP_SERVERS_KEY && v.as_object().is_some_and(serde_json::Map::is_empty)
        })
    });

    if is_empty {
        std::fs::remove_file(mcp_path).ok();
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Removed {} (was empty)",
            mcp_path.display()
        );
    } else if fs::backup_and_write_json(mcp_path, &settings) {
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Removed tokensave MCP server from {}",
            mcp_path.display()
        );
    }
}

/// Remove the obsolete flat CLI plugin file only when it contains exclusively
/// a TokenSave-owned `mcpServers.tokensave` entry.
fn uninstall_legacy_cli_plugin(plugin_path: &Path) {
    if !plugin_path.exists() {
        crate::agent_note!("  {} not found, skipping", plugin_path.display());
        return;
    }
    let Ok(contents) = std::fs::read_to_string(plugin_path) else {
        return;
    };
    if !is_exclusive_legacy_plugin(&contents) {
        crate::agent_note!(
            "  {} has non-tokensave content, leaving untouched",
            plugin_path.display()
        );
        return;
    }
    if std::fs::remove_file(plugin_path).is_ok() {
        crate::agent_note!("\x1b[32m✔\x1b[0m Removed {}", plugin_path.display());
    }
}

// ---------------------------------------------------------------------------
// Healthcheck helpers
// ---------------------------------------------------------------------------

fn doctor_check_global_settings(dc: &mut DoctorCounters, home: &Path, project_ok: bool) {
    let mcp_path = global_mcp_config_path(home);

    match inspect_mcp_config(&mcp_path) {
        ConfigReadOutcome::Missing => {
            if project_ok {
                dc.info(&format!(
                    "Global Antigravity config {} not present (project-local registration is active)",
                    mcp_path.display()
                ));
            } else {
                dc.fail(&format!(
                    "{} not found — run `tokensave install --agent {}`",
                    mcp_path.display(),
                    constants::AGENT_ID
                ));
            }
        }
        ConfigReadOutcome::ReadError(err) => {
            dc.fail(&format!("cannot read {}: {err}", mcp_path.display()));
        }
        ConfigReadOutcome::ParseError(err) => {
            dc.fail(&format!(
                "cannot parse {} as JSON: {err}",
                mcp_path.display()
            ));
        }
        ConfigReadOutcome::NotObject => {
            dc.fail(&format!("expected a JSON object in {}", mcp_path.display()));
        }
        ConfigReadOutcome::Loaded(settings) => {
            let Some(server) = tokensave_server_object(&settings) else {
                if project_ok {
                    dc.info(&format!(
                        "Global Antigravity config {} has no tokensave entry \
                         (project-local registration is active)",
                        mcp_path.display()
                    ));
                } else {
                    dc.fail(&format!(
                        "MCP server NOT registered in {} — run `tokensave install --agent {}`",
                        mcp_path.display(),
                        constants::AGENT_ID
                    ));
                }
                return;
            };

            if !has_serve_arg(server) {
                dc.fail(&format!(
                    "MCP server in {} is missing \"{}\" in args — \
                     run `tokensave install --agent {}`",
                    mcp_path.display(),
                    constants::SERVE_ARG,
                    constants::AGENT_ID
                ));
                return;
            }

            if is_server_disabled(server) {
                dc.warn(&format!(
                    "MCP server is disabled in {} — enable it via `agy mcp enable {}`",
                    mcp_path.display(),
                    constants::TOKENSAVE_SERVER_KEY
                ));
            }

            dc.pass(&format!("MCP server registered in {}", mcp_path.display()));
        }
    }
}

fn doctor_check_legacy_locations(dc: &mut DoctorCounters, home: &Path) {
    let legacy_ide = legacy_ide_mcp_config_path(home);
    match inspect_mcp_config(&legacy_ide) {
        ConfigReadOutcome::ReadError(err) => {
            dc.warn(&format!(
                "cannot inspect legacy Antigravity config {}: {err}",
                legacy_ide.display()
            ));
        }
        ConfigReadOutcome::Loaded(ref settings) if tokensave_server_object(settings).is_some() => {
            dc.warn(&format!(
                "Obsolete legacy Antigravity MCP entry found in {} (ignored by current Antigravity) — \
                 run `tokensave install --agent {}` to migrate and clean up",
                legacy_ide.display(),
                constants::AGENT_ID
            ));
        }
        ConfigReadOutcome::Missing
        | ConfigReadOutcome::ParseError(_)
        | ConfigReadOutcome::NotObject
        | ConfigReadOutcome::Loaded(_) => {}
    }

    let legacy_plugin = legacy_cli_plugin_path(home);
    match inspect_mcp_config(&legacy_plugin) {
        ConfigReadOutcome::ReadError(err) => {
            dc.warn(&format!(
                "cannot inspect legacy Antigravity CLI plugin {}: {err}",
                legacy_plugin.display()
            ));
        }
        ConfigReadOutcome::Loaded(ref settings) if tokensave_server_object(settings).is_some() => {
            dc.warn(&format!(
                "Obsolete flat Antigravity CLI plugin found at {} (ignored by `agy`) — \
                 run `tokensave install --agent {}` to migrate and clean up",
                legacy_plugin.display(),
                constants::AGENT_ID
            ));
        }
        ConfigReadOutcome::Missing
        | ConfigReadOutcome::ParseError(_)
        | ConfigReadOutcome::NotObject
        | ConfigReadOutcome::Loaded(_) => {}
    }
}
