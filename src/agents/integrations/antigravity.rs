//! Google Antigravity agent integration.
//!
//! Handles registration of the tokensave MCP server, managed steering rules,
//! and lifecycle hooks in Antigravity's native configuration directories:
//!
//! - Global (Antigravity CLI `agy`, Antigravity 2.0, and Antigravity IDE):
//!   - `~/.gemini/config/mcp_config.json`
//!   - `~/.gemini/config/rules/tokensave.md`
//!   - `~/.gemini/config/hooks.json`
//! - Project-local (`--local`):
//!   - `<project>/.agents/mcp_config.json`
//!   - `<project>/.agents/rules/tokensave.md`
//!   - `<project>/.agents/hooks.json`
//!
//! MCP configs use the `{"mcpServers": {"tokensave": {"command": "...", "args": ["serve"]}}}`
//! shape. Lifecycle hooks register a `tokensave` `PreToolUse` entry matching
//! `run_command` that invokes `tokensave hook-pre-tool-use-antigravity`.
//! Older `TokenSave` releases wrote `~/.gemini/antigravity/mcp_config.json`
//! and a flat `~/.gemini/antigravity-cli/plugins/tokensave.json` (#85), which
//! current Antigravity releases ignore (#1261); global `install` and `uninstall`
//! clean up those `TokenSave`-owned legacy artifacts while preserving unrelated
//! user configuration.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::agents::fs;
use crate::agents::preserve_mcp_command;
use crate::agents::rules;
use crate::agents::traits::{
    AgentIntegration, DoctorCounters, HealthcheckContext, InstallContext, InstallScope,
};
use crate::agents::uninstall::{self, Removal, UninstallPlan};
use crate::errors::{Result, TokenSaveError};

/// Named paths, JSON keys, and diagnostic labels for Antigravity (#1261, #1262).
mod constants {
    pub const AGENT_NAME: &str = "Antigravity";
    pub const AGENT_ID: &str = "antigravity";

    pub const GEMINI_DIR: &str = ".gemini";
    pub const CONFIG_DIR: &str = "config";
    pub const RULES_DIR: &str = "rules";
    pub const LEGACY_APP_DIR: &str = "antigravity";
    pub const LEGACY_CLI_DIR: &str = "antigravity-cli";
    pub const IDE_DIR: &str = "antigravity-ide";
    pub const PLUGINS_DIR: &str = "plugins";
    pub const WORKSPACE_AGENTS_DIR: &str = ".agents";

    pub const MCP_CONFIG_FILE: &str = "mcp_config.json";
    pub const RULES_FILE: &str = "tokensave.md";
    pub const HOOKS_FILE: &str = "hooks.json";
    pub const LEGACY_CLI_PLUGIN_FILE: &str = "tokensave.json";

    pub const MCP_SERVERS_KEY: &str = "mcpServers";
    pub const TOKENSAVE_SERVER_KEY: &str = "tokensave";
    pub const TOKENSAVE_COMMAND_POINTER: &str = "/mcpServers/tokensave/command";
    pub const COMMAND_KEY: &str = "command";
    pub const ARGS_KEY: &str = "args";
    pub const DISABLED_KEY: &str = "disabled";
    pub const SERVE_ARG: &str = "serve";

    pub const HOOK_NAME: &str = "tokensave";
    pub const HOOK_ENABLED_KEY: &str = "enabled";
    pub const PRE_TOOL_USE_KEY: &str = "PreToolUse";
    pub const MATCHER_KEY: &str = "matcher";
    pub const HOOKS_KEY: &str = "hooks";
    pub const TYPE_KEY: &str = "type";
    pub const COMMAND_TYPE: &str = "command";
    pub const RUN_COMMAND_MATCHER: &str = "run_command";
    pub const PRE_TOOL_USE_SUBCOMMAND: &str = "hook-pre-tool-use-antigravity";
    pub const LEGACY_PRE_TOOL_USE_SUBCOMMAND: &str = "hook-pre-tool-use";
    pub const TOKENSAVE_COMMAND_STEM: &str = "tokensave";
    #[cfg(windows)]
    pub const HOOK_LAUNCHER_PREFIX: &str = concat!(
        "powershell.exe -NoProfile -NonInteractive -Command \"",
        "$ErrorActionPreference='Stop';",
        "$p=New-Object Diagnostics.ProcessStartInfo;",
        "$p.FileName=[Text.Encoding]::UTF8.GetString([byte[]]([regex]::Matches('",
    );
    #[cfg(windows)]
    pub const HOOK_LAUNCHER_ARGUMENTS: &str = concat!(
        "','..')|ForEach-Object{[Convert]::ToByte($_.Value,16)}));",
        "$p.Arguments='",
    );
    #[cfg(windows)]
    pub const HOOK_LAUNCHER_SUFFIX: &str = concat!(
        "';",
        "$p.UseShellExecute=$false;",
        "$c=[Diagnostics.Process]::Start($p);",
        "$c.WaitForExit();exit $c.ExitCode\"",
    );

    pub const HOOKS_LABEL: &str = "Hooks";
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

/// Path to the user-level managed tokensave rules file for Antigravity.
pub fn antigravity_managed_rules_path(home: &Path) -> PathBuf {
    global_rules_path(home)
}

fn global_rules_path(home: &Path) -> PathBuf {
    home.join(constants::GEMINI_DIR)
        .join(constants::CONFIG_DIR)
        .join(constants::RULES_DIR)
        .join(constants::RULES_FILE)
}

fn project_rules_path(project_path: &Path) -> PathBuf {
    project_path
        .join(constants::WORKSPACE_AGENTS_DIR)
        .join(constants::RULES_DIR)
        .join(constants::RULES_FILE)
}

fn rules_path_for(ctx: &InstallContext) -> PathBuf {
    match &ctx.scope {
        InstallScope::Global => global_rules_path(&ctx.home),
        InstallScope::Local { project_path } => project_rules_path(project_path),
    }
}

fn global_hooks_path(home: &Path) -> PathBuf {
    home.join(constants::GEMINI_DIR)
        .join(constants::CONFIG_DIR)
        .join(constants::HOOKS_FILE)
}

fn project_hooks_path(project_path: &Path) -> PathBuf {
    project_path
        .join(constants::WORKSPACE_AGENTS_DIR)
        .join(constants::HOOKS_FILE)
}

fn hooks_path_for(ctx: &InstallContext) -> PathBuf {
    match &ctx.scope {
        InstallScope::Global => global_hooks_path(&ctx.home),
        InstallScope::Local { project_path } => project_hooks_path(project_path),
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

        let rules_body = rules::rules_for_agent(constants::AGENT_ID)?;
        rules::write_managed_rules_file(&rules_path_for(ctx), &rules_body)?;

        install_hooks(&hooks_path_for(ctx), &bin)?;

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
        rules::remove_managed_rules_file(&rules_path_for(ctx));
        uninstall_hooks(&hooks_path_for(ctx));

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
        plan.managed_rules(&rules_path_for(ctx));
        plan.json(
            constants::HOOKS_LABEL,
            &hooks_path_for(ctx),
            false,
            remove_tokensave_hook,
        );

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
        print_doctor_heading();
        let project_ok = inspect_project_registration(ctx)
            .is_some_and(|(path, outcome)| report_project_registration(dc, ctx, &path, outcome));
        let global_mcp_present = doctor_check_global_settings(dc, &ctx.home, project_ok);
        if global_mcp_present || !project_ok {
            rules::check_managed_rules_file(dc, &global_rules_path(&ctx.home), constants::AGENT_ID);
            doctor_check_hooks(dc, &global_hooks_path(&ctx.home), false);
        }
        doctor_check_legacy_locations(dc, &ctx.home);
        print_live_mcp_note(dc);
    }

    /// Checks a project-local registration on its own. `doctor` calls this
    /// when no global integration is present, so it prints the same heading
    /// and live-check note as [`Self::healthcheck`] whenever there is a
    /// project registration to report, and stays silent otherwise.
    fn healthcheck_project(&self, dc: &mut DoctorCounters, ctx: &HealthcheckContext) -> bool {
        let Some((mcp_path, outcome)) = inspect_project_registration(ctx) else {
            return false;
        };
        print_doctor_heading();
        let project_ok = report_project_registration(dc, ctx, &mcp_path, outcome);
        print_live_mcp_note(dc);
        project_ok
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
// Doctor helpers
// ---------------------------------------------------------------------------

fn print_doctor_heading() {
    crate::agent_note!("\n\x1b[1mAntigravity integration (configuration checks)\x1b[0m");
}

fn print_live_mcp_note(dc: &DoctorCounters) {
    dc.info(
        "Live MCP checks require an Antigravity session. Use /mcp in the CLI or Manage MCP Servers in the IDE, then verify a tool call in the session.",
    );
}

/// Reads the project-local config. Returns `None` when there is no
/// tokensave registration to report: no project, no file, or a readable file
/// without a tokensave server.
fn inspect_project_registration(ctx: &HealthcheckContext) -> Option<(PathBuf, ConfigReadOutcome)> {
    if ctx.project_path == ctx.home {
        return None;
    }
    let mcp_path = project_mcp_config_path(&ctx.project_path);
    let outcome = inspect_mcp_config(&mcp_path);
    match &outcome {
        ConfigReadOutcome::Missing => None,
        ConfigReadOutcome::Loaded(settings) if tokensave_server_object(settings).is_none() => None,
        _ => Some((mcp_path, outcome)),
    }
}

/// Reports a registration found by [`inspect_project_registration`] and
/// returns whether it is valid.
fn report_project_registration(
    dc: &mut DoctorCounters,
    ctx: &HealthcheckContext,
    mcp_path: &Path,
    outcome: ConfigReadOutcome,
) -> bool {
    match outcome {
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
            rules::check_managed_rules_file(
                dc,
                &project_rules_path(&ctx.project_path),
                constants::AGENT_ID,
            );
            doctor_check_hooks(dc, &project_hooks_path(&ctx.project_path), true);
            true
        }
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
// Lifecycle hooks helpers (hooks.json)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_hook_launcher(binary: &str) -> String {
    let prefix = constants::HOOK_LAUNCHER_PREFIX;
    let suffix = constants::HOOK_LAUNCHER_SUFFIX;
    let arguments = constants::HOOK_LAUNCHER_ARGUMENTS;
    let subcommand = constants::PRE_TOOL_USE_SUBCOMMAND;
    // Keep characters interpreted by cmd.exe out of the command line.
    // ProcessStartInfo inherits stdin, stdout, and stderr from the hook runner.
    let binary = hex::encode(binary);
    format!("{prefix}{binary}{arguments}{subcommand}{suffix}")
}

fn format_hook_command(binary: &str) -> String {
    #[cfg(windows)]
    if binary.contains(['%', '!']) {
        return windows_hook_launcher(binary);
    }

    let quoted = if cfg!(windows) {
        if binary.chars().any(|c| {
            c.is_whitespace()
                || matches!(c, '"' | '&' | '^' | '(' | ')' | '%' | '!' | '|' | '<' | '>')
        }) {
            format!("\"{}\"", binary.replace('"', "\\\""))
        } else {
            binary.to_string()
        }
    } else if binary.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | '$' | '`' | '\\' | ';' | '&' | '|' | '<' | '>' | '(' | ')'
            )
    }) {
        format!("'{}'", binary.replace('\'', "'\\''"))
    } else {
        binary.to_string()
    };
    format!("{quoted} {}", constants::PRE_TOOL_USE_SUBCOMMAND)
}

fn is_tokensave_hook_command(command: &str) -> bool {
    #[cfg(windows)]
    if let Some(script) = command.trim().strip_prefix(constants::HOOK_LAUNCHER_PREFIX) {
        return script
            .split_once(constants::HOOK_LAUNCHER_ARGUMENTS)
            .and_then(|(encoded, _)| hex::decode(encoded).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .is_some_and(|binary| command.trim() == windows_hook_launcher(&binary));
    }

    let Some((binary, subcommand)) = command.trim().rsplit_once(' ') else {
        return false;
    };
    if subcommand != constants::PRE_TOOL_USE_SUBCOMMAND
        && subcommand != constants::LEGACY_PRE_TOOL_USE_SUBCOMMAND
    {
        return false;
    }
    let unquoted = binary.trim().trim_matches(['\'', '"']);
    Path::new(unquoted)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case(constants::TOKENSAVE_COMMAND_STEM))
}

fn matches_run_command(group: &Value) -> bool {
    group.get(constants::MATCHER_KEY).and_then(Value::as_str)
        == Some(constants::RUN_COMMAND_MATCHER)
}

fn is_tokensave_handler(handler: &Value) -> bool {
    handler
        .get(constants::TYPE_KEY)
        .is_none_or(|value| value.as_str() == Some(constants::COMMAND_TYPE))
        && handler
            .get(constants::COMMAND_KEY)
            .and_then(Value::as_str)
            .is_some_and(is_tokensave_hook_command)
}

fn install_hooks(hooks_path: &Path, binary: &str) -> Result<()> {
    if let Some(parent) = hooks_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| TokenSaveError::Config {
            message: format!("failed to create directory {}: {e}", parent.display()),
        })?;
    }

    let backup = fs::backup_config_file(hooks_path)?;
    let mut hooks = match fs::load_json_file_strict(hooks_path) {
        Ok(v) => v,
        Err(e) => {
            if let Some(ref b) = backup {
                crate::agent_note!("  Backup preserved at: {}", b.display());
            }
            return Err(e);
        }
    };

    let Some(root) = hooks.as_object_mut() else {
        if let Some(ref b) = backup {
            crate::agent_note!("  Backup preserved at: {}", b.display());
        }
        return Err(TokenSaveError::Config {
            message: format!("expected a JSON object in {}", hooks_path.display()),
        });
    };

    let groups = root
        .entry(constants::HOOK_NAME)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .and_then(|entry| {
            entry
                .entry(constants::PRE_TOOL_USE_KEY)
                .or_insert_with(|| json!([]))
                .as_array_mut()
        })
        .ok_or_else(|| TokenSaveError::Config {
            message: format!(
                "expected an array at {}.{} in {}",
                constants::HOOK_NAME,
                constants::PRE_TOOL_USE_KEY,
                hooks_path.display()
            ),
        })?;
    let command = format_hook_command(binary);
    if let Some(handler) = groups
        .iter_mut()
        .filter(|group| matches_run_command(group))
        .filter_map(|group| group.get_mut(constants::HOOKS_KEY)?.as_array_mut())
        .flatten()
        .find(|handler| is_tokensave_handler(handler))
    {
        handler[constants::COMMAND_KEY] = json!(command);
    } else {
        groups.push(json!({
            constants::MATCHER_KEY: constants::RUN_COMMAND_MATCHER,
            constants::HOOKS_KEY: [
                {
                    constants::TYPE_KEY: constants::COMMAND_TYPE,
                    constants::COMMAND_KEY: command,
                }
            ]
        }));
    }

    fs::safe_write_json_file(hooks_path, &hooks, backup.as_deref())?;
    crate::agent_note!(
        "\x1b[32m✔\x1b[0m Configured Antigravity PreToolUse hook in {}",
        hooks_path.display()
    );
    Ok(())
}

fn remove_tokensave_hook(config: &mut Value) -> bool {
    let Some(root) = config.as_object_mut() else {
        return false;
    };
    let Some(entry) = root
        .get_mut(constants::HOOK_NAME)
        .and_then(Value::as_object_mut)
    else {
        return false;
    };
    let Some(groups) = entry
        .get_mut(constants::PRE_TOOL_USE_KEY)
        .and_then(Value::as_array_mut)
    else {
        return false;
    };

    let mut removed = false;
    groups.retain_mut(|group| {
        if !matches_run_command(group) {
            return true;
        }
        let Some(handlers) = group
            .get_mut(constants::HOOKS_KEY)
            .and_then(Value::as_array_mut)
        else {
            return true;
        };
        let before = handlers.len();
        handlers.retain(|handler| !is_tokensave_handler(handler));
        if handlers.len() == before {
            return true;
        }
        removed = true;
        !handlers.is_empty()
            || group.as_object().is_some_and(|group| {
                group
                    .keys()
                    .any(|key| key != constants::MATCHER_KEY && key != constants::HOOKS_KEY)
            })
    });

    if removed && groups.is_empty() {
        entry.remove(constants::PRE_TOOL_USE_KEY);
        if entry.is_empty()
            || (entry.len() == 1
                && entry
                    .get(constants::HOOK_ENABLED_KEY)
                    .is_some_and(Value::is_boolean))
        {
            root.remove(constants::HOOK_NAME);
        }
    }
    removed
}

fn uninstall_hooks(hooks_path: &Path) {
    if !hooks_path.exists() {
        crate::agent_note!("  {} not found, skipping", hooks_path.display());
        return;
    }

    let Ok(contents) = std::fs::read_to_string(hooks_path) else {
        return;
    };
    let Ok(mut hooks) = serde_json::from_str::<Value>(&contents) else {
        return;
    };

    if !remove_tokensave_hook(&mut hooks) {
        crate::agent_note!("  No tokensave hook in {}, skipping", hooks_path.display());
        return;
    }

    let is_empty = hooks.as_object().is_some_and(serde_json::Map::is_empty);
    if is_empty {
        std::fs::remove_file(hooks_path).ok();
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Removed {} (was empty)",
            hooks_path.display()
        );
    } else if fs::backup_and_write_json(hooks_path, &hooks) {
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Removed tokensave hook from {}",
            hooks_path.display()
        );
    }
}

fn has_valid_pre_tool_use_hook(entry: &serde_json::Map<String, Value>) -> bool {
    entry
        .get(constants::PRE_TOOL_USE_KEY)
        .and_then(Value::as_array)
        .is_some_and(|groups| {
            groups.iter().any(|group| {
                matches_run_command(group)
                    && group
                        .get(constants::HOOKS_KEY)
                        .and_then(Value::as_array)
                        .is_some_and(|handlers| handlers.iter().any(is_tokensave_handler))
            })
        })
}

// ---------------------------------------------------------------------------
// Healthcheck helpers
// ---------------------------------------------------------------------------

fn doctor_check_global_settings(dc: &mut DoctorCounters, home: &Path, project_ok: bool) -> bool {
    let mcp_path = global_mcp_config_path(home);

    match inspect_mcp_config(&mcp_path) {
        ConfigReadOutcome::Missing => {
            if project_ok {
                dc.info(&format!(
                    "Global Antigravity config {} not present (project-local registration found)",
                    mcp_path.display()
                ));
            } else {
                dc.fail(&format!(
                    "{} not found — run `tokensave install --agent {}`",
                    mcp_path.display(),
                    constants::AGENT_ID
                ));
            }
            false
        }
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
                if project_ok {
                    dc.info(&format!(
                        "Global Antigravity config {} has no tokensave entry \
                         (project-local registration found)",
                        mcp_path.display()
                    ));
                } else {
                    dc.fail(&format!(
                        "MCP server NOT registered in {} — run `tokensave install --agent {}`",
                        mcp_path.display(),
                        constants::AGENT_ID
                    ));
                }
                return false;
            };

            if !has_serve_arg(server) {
                dc.fail(&format!(
                    "MCP server in {} is missing \"{}\" in args — \
                     run `tokensave install --agent {}`",
                    mcp_path.display(),
                    constants::SERVE_ARG,
                    constants::AGENT_ID
                ));
                return true;
            }

            if is_server_disabled(server) {
                dc.warn(&format!(
                    "MCP server is disabled in {} — enable it via `agy mcp enable {}`",
                    mcp_path.display(),
                    constants::TOKENSAVE_SERVER_KEY
                ));
            }

            dc.pass(&format!("MCP server registered in {}", mcp_path.display()));
            true
        }
    }
}

fn doctor_check_hooks(dc: &mut DoctorCounters, hooks_path: &Path, is_local: bool) {
    let install_cmd = if is_local {
        format!("tokensave install --local --agent {}", constants::AGENT_ID)
    } else {
        format!("tokensave install --agent {}", constants::AGENT_ID)
    };
    match inspect_mcp_config(hooks_path) {
        ConfigReadOutcome::Missing => {
            dc.warn(&format!(
                "Antigravity PreToolUse hook not found at {} — run `{install_cmd}`",
                hooks_path.display()
            ));
        }
        ConfigReadOutcome::ReadError(err) => {
            dc.fail(&format!("cannot read {}: {err}", hooks_path.display()));
        }
        ConfigReadOutcome::ParseError(err) => {
            dc.fail(&format!(
                "cannot parse {} as JSON: {err}",
                hooks_path.display()
            ));
        }
        ConfigReadOutcome::NotObject => {
            dc.fail(&format!(
                "expected a JSON object in {}",
                hooks_path.display()
            ));
        }
        ConfigReadOutcome::Loaded(hooks) => {
            let Some(entry) = hooks.get(constants::HOOK_NAME).and_then(Value::as_object) else {
                dc.warn(&format!(
                    "Antigravity PreToolUse hook missing in {} — run `{install_cmd}`",
                    hooks_path.display()
                ));
                return;
            };
            if entry
                .get(constants::HOOK_ENABLED_KEY)
                .and_then(Value::as_bool)
                == Some(false)
            {
                dc.warn(&format!(
                    "Antigravity PreToolUse hook is disabled in {}",
                    hooks_path.display()
                ));
            }
            if has_valid_pre_tool_use_hook(entry) {
                dc.pass(&format!(
                    "Antigravity PreToolUse hook configured in {}",
                    hooks_path.display()
                ));
            } else {
                dc.warn(&format!(
                    "Antigravity PreToolUse hook in {} is incomplete — run `{install_cmd}`",
                    hooks_path.display()
                ));
            }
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
