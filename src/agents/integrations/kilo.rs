//! Kilo CLI agent integration.
//!
//! Handles registration of the tokensave MCP server in Kilo CLI's config
//! file (`~/.config/kilo/kilo.jsonc`). Kilo uses the `mcp` key (not
//! `mcpServers`) with entries having `type`, `command` (as array), and
//! `enabled` fields.
//!
//! Kilo also reads `~/.config/kilo/kilo.json` and merges it with
//! `kilo.jsonc`, with `kilo.jsonc` taking precedence. Install only writes
//! `kilo.jsonc`; the doctor check, `has_tokensave` and uninstall also handle a
//! registration found in `kilo.json` (#1259).

use std::path::Path;

use serde_json::json;

use crate::errors::Result;

use super::*;

/// Kilo CLI agent.
pub struct KiloIntegration;

fn kilo_config_dir(home: &Path) -> std::path::PathBuf {
    home.join(".config").join("kilo")
}

/// Config file the installer writes. Kilo gives it precedence over
/// [`KILO_JSON_FILE`].
const KILO_JSONC_FILE: &str = "kilo.jsonc";

/// Plain JSON global config that Kilo also reads. The installer never writes
/// it, but a user may have registered tokensave there.
const KILO_JSON_FILE: &str = "kilo.json";

fn kilo_config_path(home: &Path) -> std::path::PathBuf {
    kilo_config_dir(home).join(KILO_JSONC_FILE)
}

fn kilo_json_path(home: &Path) -> std::path::PathBuf {
    kilo_config_dir(home).join(KILO_JSON_FILE)
}

/// Global config files Kilo reads that can hold the tokensave registration,
/// in precedence order (highest first).
fn kilo_registration_paths(home: &Path) -> [std::path::PathBuf; 2] {
    let dir = kilo_config_dir(home);
    [dir.join(KILO_JSONC_FILE), dir.join(KILO_JSON_FILE)]
}

/// Whether `config_path` exists and has a `mcp.tokensave` entry.
fn registers_tokensave(config_path: &Path) -> bool {
    config_path.exists()
        && load_jsonc_file(config_path)
            .get("mcp")
            .and_then(|v| v.get("tokensave"))
            .is_some()
}

impl AgentIntegration for KiloIntegration {
    fn name(&self) -> &'static str {
        "Kilo CLI"
    }

    fn id(&self) -> &'static str {
        "kilo"
    }

    fn install(&self, ctx: &InstallContext) -> Result<()> {
        let config_dir = kilo_config_dir(&ctx.home);
        std::fs::create_dir_all(&config_dir).ok();
        let config_path = kilo_config_path(&ctx.home);

        let backup = backup_config_file(&config_path)?;
        let mut settings = match load_jsonc_file_strict(&config_path) {
            Ok(v) => v,
            Err(e) => {
                if let Some(ref b) = backup {
                    crate::agent_note!("  Backup preserved at: {}", b.display());
                }
                return Err(e);
            }
        };

        let bin = crate::agents::preserve_mcp_command(
            settings.pointer("/mcp/tokensave/command"),
            &ctx.tokensave_bin,
        );
        settings["mcp"]["tokensave"] = json!({
            "type": "local",
            "command": [bin, "serve"],
            "enabled": true
        });

        safe_write_json_file(&config_path, &settings, backup.as_deref())?;
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Added tokensave MCP server to {}",
            config_path.display()
        );

        crate::agent_note!();
        crate::agent_note!("Setup complete. Next steps:");
        crate::agent_note!("  1. cd into your project and run: tokensave init");
        crate::agent_note!("  2. Start a new Kilo CLI session — tokensave tools are now available");
        Ok(())
    }

    fn uninstall(&self, ctx: &InstallContext) -> Result<()> {
        let config_path = kilo_config_path(&ctx.home);
        uninstall_mcp_server(&config_path);
        let json_path = kilo_json_path(&ctx.home);
        if json_path.exists() {
            uninstall_mcp_server(&json_path);
        }

        crate::agent_note!();
        crate::agent_note!("Uninstall complete. Tokensave has been removed from Kilo CLI.");
        crate::agent_note!("Start a new Kilo CLI session for changes to take effect.");
        Ok(())
    }

    fn plan_uninstall(
        &self,
        ctx: &InstallContext,
        plan: &mut crate::agents::uninstall::UninstallPlan,
    ) -> Result<()> {
        let config_path = kilo_config_path(&ctx.home);
        plan.mcp(&config_path, &["mcp"], true);
        plan.mcp(&kilo_json_path(&ctx.home), &["mcp"], true);
        Ok(())
    }

    fn healthcheck(&self, dc: &mut DoctorCounters, ctx: &HealthcheckContext) {
        crate::agent_note!("\n\x1b[1mKilo CLI integration\x1b[0m");
        doctor_check_settings(dc, &ctx.home);
    }

    fn is_detected(&self, home: &Path) -> bool {
        kilo_config_dir(home).is_dir()
    }

    fn primary_config_path(&self, home: &Path) -> Option<std::path::PathBuf> {
        Some(kilo_config_path(home))
    }

    fn has_tokensave(&self, home: &Path) -> bool {
        kilo_registration_paths(home)
            .iter()
            .any(|path| registers_tokensave(path))
    }
}

// ---------------------------------------------------------------------------
// Uninstall helpers
// ---------------------------------------------------------------------------

fn uninstall_mcp_server(config_path: &Path) {
    if !config_path.exists() {
        crate::agent_note!("  {} not found, skipping", config_path.display());
        return;
    }

    let Ok(contents) = std::fs::read_to_string(config_path) else {
        return;
    };
    let Ok(mut settings) = serde_json::from_str::<serde_json::Value>(&contents) else {
        // Try JSONC parsing
        let mut settings = super::parse_jsonc(&contents);
        let Some(servers) = settings.get_mut("mcp").and_then(|v| v.as_object_mut()) else {
            return;
        };
        if servers.remove("tokensave").is_some() && backup_and_write_json(config_path, &settings) {
            crate::agent_note!(
                "\x1b[32m✔\x1b[0m Removed tokensave MCP server from {}",
                config_path.display()
            );
        }
        return;
    };

    let Some(servers) = settings.get_mut("mcp").and_then(|v| v.as_object_mut()) else {
        crate::agent_note!(
            "  No tokensave MCP server in {}, skipping",
            config_path.display()
        );
        return;
    };

    if servers.remove("tokensave").is_none() {
        crate::agent_note!(
            "  No tokensave MCP server in {}, skipping",
            config_path.display()
        );
        return;
    }

    if backup_and_write_json(config_path, &settings) {
        crate::agent_note!(
            "\x1b[32m✔\x1b[0m Removed tokensave MCP server from {}",
            config_path.display()
        );
    }
}

// ---------------------------------------------------------------------------
// Healthcheck helpers
// ---------------------------------------------------------------------------

fn doctor_check_settings(dc: &mut DoctorCounters, home: &Path) {
    let paths = kilo_registration_paths(home);
    let existing: Vec<&std::path::PathBuf> = paths.iter().filter(|p| p.exists()).collect();

    let Some(first) = existing.first() else {
        dc.warn(&format!(
            "{} not found — run `tokensave install --agent kilo` if you use Kilo CLI",
            kilo_config_path(home).display()
        ));
        return;
    };

    for path in &existing {
        let settings = load_jsonc_file(path);
        let server = settings.get("mcp").and_then(|v| v.get("tokensave"));
        if server.and_then(|v| v.as_object()).is_some() {
            dc.pass(&format!("MCP server registered in {}", path.display()));
            return;
        }
    }

    dc.fail(&format!(
        "MCP server NOT registered in {} — run `tokensave install --agent kilo`",
        first.display()
    ));
}
