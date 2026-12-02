use std::path::Path;

use tempfile::TempDir;
use tokensave::agents::{
    all_integrations, available_integrations, backup_config_file, expected_tool_perms,
    get_integration, home_dir, load_json_file, load_json_file_strict, load_jsonc_file,
    load_jsonc_file_strict, load_toml_file, migrate_installed_agents, parse_jsonc,
    pick_integrations_interactive, read_only_tool_names, restore_config_backup,
    safe_write_json_file, tool_names, which_tokensave, write_json_file, write_toml_file,
    AgentIntegration, AntigravityIntegration, ClaudeIntegration, ClineIntegration,
    CodexIntegration, CopilotIntegration, CursorIntegration, DoctorCounters, GeminiIntegration,
    HealthcheckContext, InstallContext, KiloIntegration, KimiIntegration, KiroIntegration,
    OpenCodeIntegration, QwenIntegration, RooCodeIntegration, VibeIntegration, ZedIntegration,
};

use crate::common::{in_isolated_user_config, make_install_ctx, make_install_ctx_with_real_bin};

// ---------------------------------------------------------------------------
// 1. Registry tests
// ---------------------------------------------------------------------------

#[test]
fn test_get_all_integrations() {
    let all = all_integrations();
    assert_eq!(all.len(), 21);
}

#[test]
fn test_available_integrations() {
    let ids = available_integrations();
    assert!(ids.contains(&"claude"));
    assert!(ids.contains(&"copilot"));
    assert!(ids.contains(&"codex"));
    assert!(ids.contains(&"gemini"));
    assert!(ids.contains(&"qwen"));
    assert!(ids.contains(&"opencode"));
    assert!(ids.contains(&"cursor"));
    assert!(ids.contains(&"droid"));
    assert!(ids.contains(&"zed"));
    assert!(ids.contains(&"cline"));
    assert!(ids.contains(&"roo-code"));
    assert!(ids.contains(&"antigravity"));
    assert!(ids.contains(&"kilo"));
    assert!(ids.contains(&"kiro"));
    assert!(ids.contains(&"kimi"));
    assert!(ids.contains(&"vibe"));
    assert!(ids.contains(&"grok"));
    assert!(ids.contains(&"omp"));
    assert!(ids.contains(&"pi"));
    assert!(ids.contains(&"plank"));
    assert!(ids.contains(&"qwen"));
    assert!(ids.contains(&"auggie"));
    assert_eq!(ids.len(), 21);
}

#[test]
fn test_get_integration_valid() {
    for id in &[
        "claude",
        "opencode",
        "codex",
        "gemini",
        "qwen",
        "copilot",
        "cursor",
        "droid",
        "zed",
        "cline",
        "roo-code",
        "antigravity",
        "kilo",
        "kiro",
        "kimi",
        "vibe",
        "grok",
        "omp",
        "pi",
        "plank",
        "auggie",
    ] {
        let agent = get_integration(id).unwrap();
        assert_eq!(agent.id(), *id);
    }
}

#[test]
fn test_get_integration_invalid() {
    assert!(get_integration("nonexistent").is_err());
    assert!(get_integration("").is_err());
    assert!(get_integration("CLAUDE").is_err()); // case-sensitive
}

// ---------------------------------------------------------------------------
// 2. Agent trait tests (name/id)
// ---------------------------------------------------------------------------

#[test]
fn test_agent_names_and_ids() {
    for agent in all_integrations() {
        assert!(!agent.name().is_empty(), "agent name should not be empty");
        assert!(!agent.id().is_empty(), "agent id should not be empty");
    }
}

#[test]
fn test_agent_names_are_human_readable() {
    // Names should have at least one space or capital letter (human-readable, not slug)
    let expected_names: Vec<(&str, &str)> = vec![
        ("claude", "Claude Code"),
        ("copilot", "GitHub Copilot"),
        ("codex", "Codex CLI"),
        ("gemini", "Gemini CLI"),
        ("qwen", "Qwen Code"),
        ("opencode", "OpenCode"),
        ("cursor", "Cursor"),
        ("droid", "Factory Droid"),
        ("zed", "Zed"),
        ("cline", "Cline"),
        ("roo-code", "Roo Code"),
        ("antigravity", "Antigravity"),
        ("kilo", "Kilo CLI"),
        ("kiro", "Kiro"),
        ("kimi", "Kimi CLI"),
        ("vibe", "Mistral Vibe"),
        ("grok", "Grok Build"),
        ("pi", "Pi"),
        ("plank", "Plank"),
        ("auggie", "AugmentCode"),
    ];
    for (id, expected_name) in expected_names {
        let agent = get_integration(id).unwrap();
        assert_eq!(agent.name(), expected_name, "name mismatch for agent {id}");
    }
}

// ---------------------------------------------------------------------------
// 3. Install / config creation tests (with tempdir)
// ---------------------------------------------------------------------------

#[test]
fn test_claude_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    ClaudeIntegration.install(&ctx).unwrap();

    // Check ~/.claude.json exists and has mcpServers.tokensave
    let claude_json = home.join(".claude.json");
    assert!(
        claude_json.exists(),
        "~/.claude.json should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_json).unwrap()).unwrap();
    assert!(
        content.get("mcpServers").is_some(),
        "mcpServers key should exist"
    );
    assert!(
        content["mcpServers"]["tokensave"].is_object(),
        "mcpServers.tokensave should be an object"
    );
    // Verify args contain "serve"
    let args = content["mcpServers"]["tokensave"]["args"]
        .as_array()
        .unwrap();
    assert!(args.iter().any(|v| v.as_str() == Some("serve")));

    // Check ~/.claude/settings.json exists with hook and permissions
    let settings_path = home.join(".claude").join("settings.json");
    assert!(
        settings_path.exists(),
        "settings.json should exist after install"
    );
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    // Check hook
    assert!(
        settings["hooks"]["PreToolUse"].is_array(),
        "PreToolUse hook should be an array"
    );
    // Check permissions
    assert!(
        settings["permissions"]["allow"].is_array(),
        "permissions.allow should be an array"
    );

    // Issue #256: rules live in a tokensave-owned managed file, not
    // appended to the user's CLAUDE.md.
    assert!(
        !home.join(".claude").join("CLAUDE.md").exists(),
        "install should not create/touch CLAUDE.md"
    );
    let rules_path = home.join(".claude").join("rules").join("tokensave.md");
    assert!(
        rules_path.exists(),
        "managed rules file should exist after install"
    );
    let rules_content = std::fs::read_to_string(&rules_path).unwrap();
    assert!(
        rules_content.contains("tokensave"),
        "managed rules file should mention tokensave"
    );
}

#[test]
fn test_gemini_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    GeminiIntegration.install(&ctx).unwrap();

    // Check ~/.gemini/settings.json
    let settings_path = home.join(".gemini").join("settings.json");
    assert!(
        settings_path.exists(),
        "settings.json should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(
        content["mcpServers"]["tokensave"].is_object(),
        "mcpServers.tokensave should exist"
    );
    // Verify trust flag
    assert_eq!(
        content["mcpServers"]["tokensave"]["trust"],
        serde_json::Value::Null,
        "Gemini should leave trust unset"
    );

    // Check GEMINI.md
    let gemini_md = home.join(".gemini").join("GEMINI.md");
    assert!(gemini_md.exists(), "GEMINI.md should exist after install");
    let md_content = std::fs::read_to_string(&gemini_md).unwrap();
    assert!(
        md_content.contains("<!-- tokensave rules begin"),
        "rules should use the managed marker block"
    );
}

#[test]
fn test_qwen_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    QwenIntegration.install(&ctx).unwrap();

    // Check ~/.qwen/settings.json
    let settings_path = home.join(".qwen").join("settings.json");
    assert!(
        settings_path.exists(),
        "settings.json should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(
        content["mcpServers"]["tokensave"].is_object(),
        "mcpServers.tokensave should exist"
    );
    // Verify trust flag
    assert_eq!(
        content["mcpServers"]["tokensave"]["trust"],
        serde_json::Value::Null,
        "Qwen should leave trust unset"
    );

    // Check QWEN.md
    let qwen_md = home.join(".qwen").join("QWEN.md");
    assert!(qwen_md.exists(), "QWEN.md should exist after install");
    let md_content = std::fs::read_to_string(&qwen_md).unwrap();
    assert!(
        md_content.contains("<!-- tokensave rules begin"),
        "rules should use the managed marker block"
    );
}

#[test]
fn test_codex_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    CodexIntegration.install(&ctx).unwrap();

    // Check ~/.codex/config.toml
    let config_path = home.join(".codex").join("config.toml");
    assert!(
        config_path.exists(),
        "config.toml should exist after install"
    );
    // Verify the file contains the expected content as text (the TOML output from
    // toml::to_string_pretty uses dotted headers which may not round-trip through
    // toml::Value::parse in all crate versions)
    let content = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        content.contains("[mcp_servers.tokensave]"),
        "config.toml should contain [mcp_servers.tokensave]"
    );
    assert!(
        content.contains("\"serve\""),
        "config.toml should contain \"serve\" in args"
    );

    // Check AGENTS.md
    let agents_md = home.join(".codex").join("AGENTS.md");
    assert!(agents_md.exists(), "AGENTS.md should exist after install");
    let md_content = std::fs::read_to_string(&agents_md).unwrap();
    assert!(md_content.contains("tokensave"));
}

#[test]
fn test_kimi_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    KimiIntegration.install(&ctx).unwrap();

    let mcp_path = home.join(".kimi").join("mcp.json");
    assert!(mcp_path.exists(), "mcp.json should exist after install");
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert!(
        content["mcpServers"]["tokensave"].is_object(),
        "mcpServers.tokensave should be an object"
    );
    let args = content["mcpServers"]["tokensave"]["args"]
        .as_array()
        .unwrap();
    assert!(args.iter().any(|v| v.as_str() == Some("serve")));

    let agents_md = home.join(".kimi").join("AGENTS.md");
    assert!(agents_md.exists(), "AGENTS.md should exist after install");
    let md_content = std::fs::read_to_string(&agents_md).unwrap();
    assert!(
        md_content.contains("<!-- tokensave rules begin"),
        "rules should use the managed marker block"
    );
}

#[test]
fn test_kimi_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    KimiIntegration.install(&ctx).unwrap();
    let mcp_path = home.join(".kimi").join("mcp.json");
    assert!(mcp_path.exists());

    KimiIntegration.uninstall(&ctx).unwrap();

    assert!(
        !mcp_path.exists(),
        "mcp.json with only tokensave should be removed on uninstall"
    );

    let agents_md = home.join(".kimi").join("AGENTS.md");
    if agents_md.exists() {
        let content = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !content.contains("## Prefer tokensave MCP tools"),
            "AGENTS.md should not have tokensave rules after uninstall"
        );
    }
}

#[test]
fn test_kimi_is_detected_and_has_tokensave() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    assert!(!KimiIntegration.is_detected(home));
    assert!(!KimiIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    KimiIntegration.install(&ctx).unwrap();

    assert!(KimiIntegration.is_detected(home));
    assert!(KimiIntegration.has_tokensave(home));
}

#[test]
fn test_cursor_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    CursorIntegration.install(&ctx).unwrap();

    let mcp_path = home.join(".cursor").join("mcp.json");
    assert!(mcp_path.exists(), "mcp.json should exist after install");
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert!(content["mcpServers"]["tokensave"].is_object());

    let hooks_path = home.join(".cursor").join("hooks.json");
    assert!(hooks_path.exists(), "hooks.json should exist after install");
    let hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    let pre = hooks["hooks"]["preToolUse"].as_array().unwrap();
    assert!(pre.iter().any(|e| {
        e["matcher"].as_str() == Some("Grep|Shell")
            && e["command"]
                .as_str()
                .is_some_and(|c| c.contains("hook-pre-tool-use"))
    }));
}

#[test]
fn test_cursor_install_preserves_foreign_hooks() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let hooks_path = home.join(".cursor").join("hooks.json");
    std::fs::create_dir_all(hooks_path.parent().unwrap()).unwrap();
    std::fs::write(
        &hooks_path,
        r#"{
            "version": 1,
            "hooks": {
                "preToolUse": [
                    {"command": "rtk hook cursor", "matcher": "Shell"},
                    {"command": "/opt/custom/limit.py", "matcher": "Task"}
                ]
            }
        }"#,
    )
    .unwrap();

    let ctx = make_install_ctx(home);
    CursorIntegration.install(&ctx).unwrap();

    let hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
    let pre = hooks["hooks"]["preToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 3, "should append tokensave, keep rtk + custom");
    assert!(pre
        .iter()
        .any(|e| e["command"].as_str() == Some("rtk hook cursor")));
    assert!(pre.iter().any(|e| {
        e["command"]
            .as_str()
            .is_some_and(|c| c.contains("hook-pre-tool-use"))
    }));
}

#[test]
fn test_cursor_uninstall_removes_only_tokensave_hooks() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    CursorIntegration.install(&ctx).unwrap();
    CursorIntegration.uninstall(&ctx).unwrap();

    let hooks_path = home.join(".cursor").join("hooks.json");
    assert!(
        !hooks_path.exists() || {
            let hooks: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&hooks_path).unwrap()).unwrap();
            hooks["hooks"]["preToolUse"]
                .as_array()
                .map(|a| {
                    !a.iter().any(|e| {
                        e["command"]
                            .as_str()
                            .is_some_and(|c| c.contains("tokensave"))
                    })
                })
                .unwrap_or(true)
        }
    );
}

#[test]
fn test_zed_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    ZedIntegration.install(&ctx).unwrap();

    // On macOS: ~/Library/Application Support/Zed/settings.json
    // On linux: ~/.config/zed/settings.json
    #[cfg(target_os = "macos")]
    let settings_path = home
        .join("Library")
        .join("Application Support")
        .join("Zed")
        .join("settings.json");
    #[cfg(not(target_os = "macos"))]
    let settings_path = home.join(".config").join("zed").join("settings.json");

    assert!(
        settings_path.exists(),
        "Zed settings.json should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(content["context_servers"]["tokensave"].is_object());
}

#[test]
fn test_cline_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    ClineIntegration.install(&ctx).unwrap();

    // Cline uses VS Code extension global storage
    #[cfg(target_os = "macos")]
    let settings_path = home
        .join("Library")
        .join("Application Support")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("saoudrizwan.claude-dev")
        .join("settings")
        .join("cline_mcp_settings.json");
    #[cfg(target_os = "linux")]
    let settings_path = home.join(
        ".config/Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
    );
    #[cfg(target_os = "windows")]
    let settings_path = home
        .join("AppData")
        .join("Roaming")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("saoudrizwan.claude-dev")
        .join("settings")
        .join("cline_mcp_settings.json");
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let settings_path = home.join(
        ".config/Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
    );

    assert!(
        settings_path.exists(),
        "Cline settings should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(content["mcpServers"]["tokensave"].is_object());
}

#[test]
fn test_roo_code_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    RooCodeIntegration.install(&ctx).unwrap();

    #[cfg(target_os = "macos")]
    let settings_path = home
        .join("Library")
        .join("Application Support")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("rooveterinaryinc.roo-cline")
        .join("settings")
        .join("cline_mcp_settings.json");
    #[cfg(target_os = "linux")]
    let settings_path = home
        .join(".config")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("rooveterinaryinc.roo-cline")
        .join("settings")
        .join("cline_mcp_settings.json");
    #[cfg(target_os = "windows")]
    let settings_path = home
        .join("AppData")
        .join("Roaming")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("rooveterinaryinc.roo-cline")
        .join("settings")
        .join("cline_mcp_settings.json");
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let settings_path = home
        .join(".config")
        .join("Code")
        .join("User")
        .join("globalStorage")
        .join("rooveterinaryinc.roo-cline")
        .join("settings")
        .join("cline_mcp_settings.json");

    assert!(
        settings_path.exists(),
        "Roo Code settings should exist after install"
    );
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(content["mcpServers"]["tokensave"].is_object());
}

#[test]
fn test_copilot_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    CopilotIntegration.install(&ctx).unwrap();

    // Check VS Code's dedicated mcp.json (1.102+, GA MCP — issue #266)
    #[cfg(target_os = "macos")]
    let vscode_mcp_json = home
        .join("Library")
        .join("Application Support")
        .join("Code")
        .join("User")
        .join("mcp.json");
    #[cfg(target_os = "linux")]
    let vscode_mcp_json = home
        .join(".config")
        .join("Code")
        .join("User")
        .join("mcp.json");
    #[cfg(target_os = "windows")]
    let vscode_mcp_json = home
        .join("AppData")
        .join("Roaming")
        .join("Code")
        .join("User")
        .join("mcp.json");
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    let vscode_mcp_json = home
        .join(".config")
        .join("Code")
        .join("User")
        .join("mcp.json");

    assert!(vscode_mcp_json.exists(), "VS Code mcp.json should exist");
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&vscode_mcp_json).unwrap()).unwrap();
    assert!(content["servers"]["tokensave"].is_object());

    // Check CLI config
    let cli_config = home.join(".copilot").join("mcp-config.json");
    assert!(cli_config.exists(), "Copilot CLI config should exist");
    let cli_content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cli_config).unwrap()).unwrap();
    assert!(cli_content["mcpServers"]["tokensave"].is_object());
}

#[test]
fn test_vibe_install_creates_config() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    VibeIntegration.install(&ctx).unwrap();

    let config_path = home.join(".vibe").join("config.toml");
    assert!(
        config_path.exists(),
        "config.toml should exist after install"
    );
    let content = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        content.contains("name = \"tokensave\""),
        "config should contain tokensave MCP server"
    );
    assert!(
        content.contains("transport = \"stdio\""),
        "config should use stdio transport"
    );
    assert!(
        content.contains("args = [\"serve\"]"),
        "config should have serve arg"
    );

    // Check prompt rules
    let prompt_path = home.join(".vibe").join("prompts").join("cli.md");
    assert!(
        prompt_path.exists(),
        "Vibe prompt should exist after install"
    );
    let prompt = std::fs::read_to_string(&prompt_path).unwrap();
    assert!(
        prompt.contains("<!-- tokensave rules begin"),
        "rules should use the managed marker block"
    );
}

// ---------------------------------------------------------------------------
// 4. Install followed by Uninstall
// ---------------------------------------------------------------------------

#[test]
fn test_claude_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    // Install
    ClaudeIntegration.install(&ctx).unwrap();
    assert!(home.join(".claude.json").exists());

    // Uninstall
    ClaudeIntegration.uninstall(&ctx).unwrap();

    // ~/.claude.json should be removed (was only tokensave)
    // It may be removed entirely or have mcpServers removed
    if home.join(".claude.json").exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(home.join(".claude.json")).unwrap())
                .unwrap();
        // Should not have tokensave anymore
        let has_tokensave = content
            .get("mcpServers")
            .and_then(|v| v.get("tokensave"))
            .is_some();
        assert!(
            !has_tokensave,
            "tokensave should be removed from .claude.json after uninstall"
        );
    }
}

#[test]
fn test_gemini_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    GeminiIntegration.install(&ctx).unwrap();
    let settings_path = home.join(".gemini").join("settings.json");
    assert!(settings_path.exists());

    GeminiIntegration.uninstall(&ctx).unwrap();

    // After uninstall, settings.json should be removed or not contain tokensave
    if settings_path.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        let has_tokensave = content
            .get("mcpServers")
            .and_then(|v| v.get("tokensave"))
            .is_some();
        assert!(
            !has_tokensave,
            "tokensave should be removed from settings.json"
        );
    }

    // GEMINI.md should be removed (was only tokensave rules)
    let gemini_md = home.join(".gemini").join("GEMINI.md");
    if gemini_md.exists() {
        let content = std::fs::read_to_string(&gemini_md).unwrap();
        assert!(
            !content.contains("## Prefer tokensave MCP tools"),
            "GEMINI.md should not contain tokensave rules after uninstall"
        );
    }
}

#[test]
fn test_qwen_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    QwenIntegration.install(&ctx).unwrap();
    let settings_path = home.join(".qwen").join("settings.json");
    assert!(settings_path.exists());

    QwenIntegration.uninstall(&ctx).unwrap();

    // After uninstall, settings.json should be removed or not contain tokensave
    if settings_path.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        let has_tokensave = content
            .get("mcpServers")
            .and_then(|v| v.get("tokensave"))
            .is_some();
        assert!(
            !has_tokensave,
            "tokensave should be removed from settings.json"
        );
    }

    // QWEN.md should be removed (was only tokensave rules)
    let qwen_md = home.join(".qwen").join("QWEN.md");
    if qwen_md.exists() {
        let content = std::fs::read_to_string(&qwen_md).unwrap();
        assert!(
            !content.contains("## Prefer tokensave MCP tools"),
            "QWEN.md should not contain tokensave rules after uninstall"
        );
    }
}

#[test]
fn test_codex_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    CodexIntegration.install(&ctx).unwrap();
    let config_path = home.join(".codex").join("config.toml");
    assert!(config_path.exists());

    CodexIntegration.uninstall(&ctx).unwrap();

    // After uninstall, the config (which only contained tokensave) becomes
    // empty and is removed; or, if other content existed, the tokensave
    // server is dropped but the rest is preserved.
    assert!(
        !config_path.exists(),
        "config.toml with only tokensave should be removed on uninstall"
    );

    let agents_md = home.join(".codex").join("AGENTS.md");
    if agents_md.exists() {
        let content = std::fs::read_to_string(&agents_md).unwrap();
        assert!(
            !content.contains("## Prefer tokensave MCP tools"),
            "AGENTS.md should not have tokensave rules after uninstall"
        );
    }
}

#[test]
fn test_codex_install_preserves_existing_config() {
    // Regression test for issue #63: installing tokensave used to wipe out the
    // entire ~/.codex/config.toml because load_toml_file silently returned an
    // empty table.
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let config_path = home.join(".codex").join("config.toml");
    let original = "\
model = \"o4-mini\"
approval_policy = \"on-failure\"

[mcp_servers.other]
command = \"other-bin\"
args = [\"--flag\"]
";
    std::fs::write(&config_path, original).unwrap();

    let ctx = make_install_ctx(home);
    CodexIntegration.install(&ctx).unwrap();

    // A backup of the original must exist.
    let backup = home.join(".codex").join("config.toml.bak");
    assert!(backup.exists(), "install must back up the existing config");
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);

    // The new config must keep the user's settings.
    let new_contents = std::fs::read_to_string(&config_path).unwrap();
    let parsed: toml::Table = toml::from_str(&new_contents).unwrap();
    assert_eq!(
        parsed.get("model").and_then(|v| v.as_str()),
        Some("o4-mini"),
        "top-level user keys must be preserved"
    );
    assert_eq!(
        parsed.get("approval_policy").and_then(|v| v.as_str()),
        Some("on-failure"),
    );
    let servers = parsed
        .get("mcp_servers")
        .and_then(|v| v.as_table())
        .expect("mcp_servers should still be a table");
    assert!(
        servers.contains_key("other"),
        "pre-existing mcp_servers entries must be preserved"
    );
    assert!(
        servers.contains_key("tokensave"),
        "tokensave should be registered alongside existing servers"
    );
}

#[test]
fn test_codex_install_refuses_unparseable_config() {
    // Issue #63 guard: if the existing config can't be parsed, refuse to
    // overwrite rather than silently replacing the user's content.
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let config_path = home.join(".codex").join("config.toml");
    let original = "this is not valid TOML {{{{";
    std::fs::write(&config_path, original).unwrap();

    let ctx = make_install_ctx(home);
    let result = CodexIntegration.install(&ctx);
    assert!(
        result.is_err(),
        "install must fail when existing config.toml is unparseable"
    );
    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        original,
        "the broken config must be left untouched so the user can fix it"
    );
}

// ---------------------------------------------------------------------------
// Issue #63 regression: every agent must back up an existing config before
// overwriting it, and the user's pre-existing content must survive install.
// ---------------------------------------------------------------------------

/// Seed the agent's primary config with `original`, run install, then assert
/// that a `.bak` was created with the original bytes and that the new content
/// still contains the user's `marker` substring.
///
/// The path is taken from `agent.primary_config_path(home)` so a future change
/// to platform-conditional path logic (e.g. zed v4.3.15 Windows incident)
/// can't drift between tests and production.
fn assert_install_backs_up_and_preserves(
    agent: &dyn AgentIntegration,
    home: &Path,
    original: &str,
    marker: &str,
) {
    let config_path = agent
        .primary_config_path(home)
        .unwrap_or_else(|| panic!("{} must implement primary_config_path", agent.name()));
    std::fs::create_dir_all(config_path.parent().unwrap()).unwrap();
    std::fs::write(&config_path, original).unwrap();

    let ctx = make_install_ctx(home);
    agent.install(&ctx).expect("install should succeed");

    let mut backup = config_path.as_os_str().to_owned();
    backup.push(".bak");
    let backup = std::path::PathBuf::from(backup);
    assert!(
        backup.exists(),
        "{}: install must back up the existing config to {}",
        agent.name(),
        backup.display()
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "{}: backup must contain the exact original bytes",
        agent.name()
    );

    let new = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        new.contains(marker),
        "{}: user's pre-existing content (marker {marker:?}) must be preserved, got:\n{new}",
        agent.name(),
    );
}

#[test]
fn test_claude_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "theme": "solarized",
  "mcpServers": {
    "other": { "command": "other-bin", "args": ["--flag"] }
  }
}
"#;
    assert_install_backs_up_and_preserves(&ClaudeIntegration, dir.path(), original, "solarized");
}

#[test]
fn test_gemini_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "theme": "dark",
  "mcpServers": { "other": { "command": "other-bin" } }
}
"#;
    assert_install_backs_up_and_preserves(&GeminiIntegration, dir.path(), original, "\"theme\"");
}

#[test]
fn test_cursor_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "mcpServers": { "other": { "command": "other-bin" } }
}
"#;
    assert_install_backs_up_and_preserves(&CursorIntegration, dir.path(), original, "other-bin");
}

#[test]
fn test_opencode_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "$schema": "https://opencode.ai/config.json",
  "mcp": { "other": { "type": "local", "command": ["other-bin"] } }
}
"#;
    assert_install_backs_up_and_preserves(&OpenCodeIntegration, dir.path(), original, "other-bin");
}

#[test]
fn test_zed_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "theme": "One Dark",
  "context_servers": { "other": { "command": { "path": "other-bin", "args": [] } } }
}
"#;
    assert_install_backs_up_and_preserves(&ZedIntegration, dir.path(), original, "One Dark");
}

#[test]
fn test_cline_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "mcpServers": { "other": { "command": "other-bin" } }
}
"#;
    assert_install_backs_up_and_preserves(&ClineIntegration, dir.path(), original, "other-bin");
}

#[test]
fn test_roo_code_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "mcpServers": { "other": { "command": "other-bin" } }
}
"#;
    assert_install_backs_up_and_preserves(&RooCodeIntegration, dir.path(), original, "other-bin");
}

#[test]
fn test_cursor_uninstall_backs_up_config_with_other_content() {
    // Regression for issue #63: uninstall paths must also back up the file
    // before rewriting, so a botched rewrite is recoverable.
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    let path = home.join(".cursor").join("mcp.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = r#"{
  "mcpServers": {
    "tokensave": { "command": "/usr/local/bin/tokensave", "args": ["serve"] },
    "other": { "command": "other-bin" }
  }
}
"#;
    std::fs::write(&path, original).unwrap();

    CursorIntegration.uninstall(&ctx).unwrap();

    let backup = home.join(".cursor").join("mcp.json.bak");
    assert!(
        backup.exists(),
        "uninstall must back up the existing config before rewriting it"
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "backup must contain the exact pre-uninstall bytes"
    );
    let new = std::fs::read_to_string(&path).unwrap();
    assert!(
        new.contains("other-bin") && !new.contains("tokensave"),
        "uninstall must drop tokensave but keep other servers; got:\n{new}"
    );
}

#[test]
fn test_kilo_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  // user comment about their workflow
  "mcp": { "other": { "type": "local", "command": ["other-bin"], "enabled": true } }
}
"#;
    assert_install_backs_up_and_preserves(&KiloIntegration, dir.path(), original, "other-bin");
}

/// Regression for #1259: a registration in `~/.config/kilo/kilo.json`, with
/// `kilo.jsonc` absent, must be recognized by `has_tokensave` and `doctor`
/// without writing anything.
#[test]
fn test_kilo_doctor_accepts_kilo_json_registration() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();
    let config_dir = home.join(".config").join("kilo");
    std::fs::create_dir_all(&config_dir).expect("create kilo config dir");
    let json_path = config_dir.join("kilo.json");
    let original =
        r#"{"mcp":{"tokensave":{"type":"local","command":["tokensave","serve"],"enabled":true}}}"#;
    std::fs::write(&json_path, original).expect("seed kilo.json");

    assert!(KiloIntegration.has_tokensave(home));

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.join("other-project"),
    };
    KiloIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "kilo.json registration must pass doctor");
    assert_eq!(dc.warnings, 0, "kilo.json registration must not warn");

    assert!(
        !config_dir.join("kilo.jsonc").exists(),
        "doctor must not write kilo.jsonc"
    );
    assert_eq!(
        std::fs::read_to_string(&json_path).expect("read kilo.json"),
        original,
        "doctor must not modify kilo.json"
    );
}

/// Both Kilo configs exist: a registration in either one counts, and a
/// `kilo.json` without tokensave is a failure only when no file registers it.
#[test]
fn test_kilo_doctor_with_both_config_files() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();
    let config_dir = home.join(".config").join("kilo");
    std::fs::create_dir_all(&config_dir).expect("create kilo config dir");
    std::fs::write(config_dir.join("kilo.jsonc"), r#"{"mcp":{}}"#).expect("seed kilo.jsonc");
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.join("other-project"),
    };

    let mut dc = DoctorCounters::new();
    KiloIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 1, "no registration anywhere must fail");
    assert!(!KiloIntegration.has_tokensave(home));

    std::fs::write(
        config_dir.join("kilo.json"),
        r#"{"mcp":{"tokensave":{"type":"local","command":["tokensave","serve"]}}}"#,
    )
    .expect("seed kilo.json");
    let mut dc = DoctorCounters::new();
    KiloIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "kilo.json registration must pass");
    assert!(KiloIntegration.has_tokensave(home));
}

/// Uninstall must remove a registration that lives only in `kilo.json`, keep
/// the other keys, and the plan must see it.
#[test]
fn test_kilo_uninstall_removes_kilo_json_only_registration() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();
    let config_dir = home.join(".config").join("kilo");
    std::fs::create_dir_all(&config_dir).expect("create kilo config dir");
    let json_path = config_dir.join("kilo.json");
    std::fs::write(
        &json_path,
        r#"{"theme":"dark","mcp":{"other":{"type":"local"},"tokensave":{"type":"local","command":["tokensave","serve"]}}}"#,
    )
    .expect("seed kilo.json");
    let ctx = InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: "/usr/local/bin/tokensave".to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Global,
        force_permission_style: false,
    };

    assert!(KiloIntegration.has_tokensave(home));
    let mut plan = tokensave::agents::uninstall::UninstallPlan::for_scope(&ctx.scope);
    plan.plan_agent(&KiloIntegration, &ctx);
    assert!(
        plan.has_owned_content(),
        "plan must include the kilo.json registration"
    );

    KiloIntegration.uninstall(&ctx).expect("uninstall ok");

    let after: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).expect("read kilo.json"))
            .expect("parse kilo.json");
    assert!(after["mcp"].get("tokensave").is_none());
    assert!(after["mcp"].get("other").is_some());
    assert_eq!(after["theme"], "dark");
    assert!(!KiloIntegration.has_tokensave(home));
    assert!(!config_dir.join("kilo.jsonc").exists());
}

#[test]
fn test_antigravity_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "mcpServers": { "other": { "command": "other-bin" } }
}
"#;
    assert_install_backs_up_and_preserves(
        &AntigravityIntegration,
        dir.path(),
        original,
        "other-bin",
    );
}

/// Regression for #1261: `tokensave install --agent antigravity` must write to
/// Antigravity's unified global config (`~/.gemini/config/mcp_config.json`),
/// handle an existing 0-byte file created by `agy`, and not create the
/// obsolete `~/.gemini/antigravity/mcp_config.json` or invalid flat
/// `~/.gemini/antigravity-cli/plugins/tokensave.json` files.
#[test]
fn test_antigravity_install_writes_unified_config() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();
    let config_path = home.join(".gemini").join("config").join("mcp_config.json");
    std::fs::create_dir_all(config_path.parent().expect("parent dir")).expect("create config dir");
    // Simulate Antigravity CLI's default 0-byte mcp_config.json.
    std::fs::write(&config_path, "").expect("seed empty mcp_config.json");

    let bin = "/usr/local/bin/tokensave";
    let ctx = InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: bin.to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Global,
        force_permission_style: false,
    };

    AntigravityIntegration.install(&ctx).expect("install ok");

    assert!(
        config_path.exists(),
        "unified Antigravity config must be written: {config_path:?}"
    );
    let legacy_ide = home
        .join(".gemini")
        .join("antigravity")
        .join("mcp_config.json");
    let legacy_cli = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("tokensave.json");
    assert!(
        !legacy_ide.exists(),
        "fresh install must not create obsolete IDE config {legacy_ide:?}"
    );
    assert!(
        !legacy_cli.exists(),
        "fresh install must not create invalid flat CLI plugin {legacy_cli:?}"
    );

    let body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config_path).expect("read config"))
            .expect("parse config");
    let server = body
        .get("mcpServers")
        .and_then(|v| v.get("tokensave"))
        .expect("tokensave entry");
    assert_eq!(
        server.get("command").and_then(|v| v.as_str()),
        Some(bin),
        "{config_path:?} must point at the install bin"
    );
    assert!(
        server
            .get("args")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some("serve"))),
        "{config_path:?} must invoke `serve`"
    );

    let rules_path = home
        .join(".gemini")
        .join("config")
        .join("rules")
        .join("tokensave.md");
    assert!(
        rules_path.exists(),
        "managed Antigravity rules must be written: {rules_path:?}"
    );
    let rules_text = std::fs::read_to_string(&rules_path).expect("read rules");
    assert!(rules_text.starts_with("---\ntrigger: always_on\n---\n"));
    assert!(
        rules_text.contains("## Prefer tokensave MCP tools"),
        "Antigravity rules must contain canonical guidance"
    );

    let hooks_path = home.join(".gemini").join("config").join("hooks.json");
    assert!(
        hooks_path.exists(),
        "Antigravity hooks.json must be written: {hooks_path:?}"
    );
    let hooks_body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("read hooks"))
            .expect("parse hooks");
    assert_eq!(
        hooks_body
            .pointer("/tokensave/PreToolUse/0/matcher")
            .and_then(|v| v.as_str()),
        Some("run_command"),
        "Antigravity PreToolUse hook must match run_command"
    );
    let hook_cmd = hooks_body
        .pointer("/tokensave/PreToolUse/0/hooks/0/command")
        .and_then(|v| v.as_str())
        .expect("hook command");
    assert!(
        hook_cmd.ends_with("hook-pre-tool-use-antigravity"),
        "hook command must invoke hook-pre-tool-use-antigravity: {hook_cmd}"
    );

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.join("other-project"),
    };
    AntigravityIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "fresh global install must pass doctor");
    assert_eq!(dc.warnings, 0, "fresh global install must have no warnings");
}

/// Regression for #1261: global `install` migrates from legacy pre-#1261 paths
/// (`~/.gemini/antigravity/mcp_config.json` and
/// `~/.gemini/antigravity-cli/plugins/tokensave.json`) into
/// `~/.gemini/config/mcp_config.json`, preserving unrelated servers in the
/// legacy IDE config and removing the obsolete TokenSave-owned CLI plugin file.
#[test]
fn test_antigravity_install_migrates_and_cleans_legacy_locations() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();

    let legacy_ide = home
        .join(".gemini")
        .join("antigravity")
        .join("mcp_config.json");
    std::fs::create_dir_all(legacy_ide.parent().expect("legacy ide dir"))
        .expect("create legacy ide dir");
    std::fs::write(
        &legacy_ide,
        r#"{"mcpServers":{"tokensave":{"command":"/usr/local/bin/tokensave","args":["serve"]},"other":{"command":"other-bin"}}}"#,
    )
    .expect("seed legacy ide config");

    let legacy_cli = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("tokensave.json");
    std::fs::create_dir_all(legacy_cli.parent().expect("legacy cli dir"))
        .expect("create legacy cli dir");
    std::fs::write(
        &legacy_cli,
        r#"{"mcpServers":{"tokensave":{"command":"/usr/local/bin/tokensave","args":["serve"]}}}"#,
    )
    .expect("seed legacy cli plugin");

    // Before migration, doctor must NOT give a false green pass when only
    // legacy paths exist.
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.join("project"),
    };
    let mut pre_dc = DoctorCounters::new();
    AntigravityIntegration.healthcheck(&mut pre_dc, &hctx);
    assert!(
        pre_dc.issues > 0,
        "doctor must fail when ~/.gemini/config/mcp_config.json is missing"
    );
    assert!(
        pre_dc.warnings >= 2,
        "doctor must warn about obsolete legacy files"
    );

    let ctx = InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: "/usr/local/bin/tokensave".to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Global,
        force_permission_style: false,
    };
    AntigravityIntegration
        .install(&ctx)
        .expect("migrate install ok");

    let unified = home.join(".gemini").join("config").join("mcp_config.json");
    assert!(unified.exists(), "unified config must be written");
    assert!(
        !legacy_cli.exists(),
        "obsolete TokenSave-only CLI plugin file must be removed"
    );

    let legacy_ide_body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&legacy_ide).expect("read legacy ide"))
            .expect("parse legacy ide");
    assert!(
        legacy_ide_body.pointer("/mcpServers/tokensave").is_none(),
        "tokensave entry must be removed from legacy IDE config"
    );
    assert_eq!(
        legacy_ide_body
            .pointer("/mcpServers/other/command")
            .and_then(|v| v.as_str()),
        Some("other-bin"),
        "unrelated servers in legacy IDE config must be preserved"
    );

    let mut post_dc = DoctorCounters::new();
    AntigravityIntegration.healthcheck(&mut post_dc, &hctx);
    assert_eq!(post_dc.issues, 0, "migrated install must pass doctor");
    assert_eq!(
        post_dc.warnings, 0,
        "migrated install must have no warnings"
    );
}

/// Uninstall must remove the `tokensave` entry from `~/.gemini/config/mcp_config.json`
/// and also clean up any leftover pre-#1261 legacy artifacts without touching
/// unrelated servers.
#[test]
fn test_antigravity_uninstall_removes_unified_and_legacy_locations() {
    let dir = TempDir::new().expect("temp home");
    let home = dir.path();
    let bin = "/usr/local/bin/tokensave";
    let ctx = InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: bin.to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Global,
        force_permission_style: false,
    };

    AntigravityIntegration.install(&ctx).expect("install ok");

    // Also plant legacy pre-#1261 files to confirm uninstall cleans them too.
    let legacy_ide = home
        .join(".gemini")
        .join("antigravity")
        .join("mcp_config.json");
    std::fs::create_dir_all(legacy_ide.parent().expect("legacy ide dir"))
        .expect("create legacy ide dir");
    std::fs::write(
        &legacy_ide,
        r#"{"mcpServers":{"tokensave":{"command":"/usr/local/bin/tokensave","args":["serve"]}}}"#,
    )
    .expect("seed legacy ide");

    let legacy_cli = home
        .join(".gemini")
        .join("antigravity-cli")
        .join("plugins")
        .join("tokensave.json");
    std::fs::create_dir_all(legacy_cli.parent().expect("legacy cli dir"))
        .expect("create legacy cli dir");
    std::fs::write(
        &legacy_cli,
        r#"{"mcpServers":{"tokensave":{"command":"/usr/local/bin/tokensave","args":["serve"]}}}"#,
    )
    .expect("seed legacy cli");

    let mut plan = tokensave::agents::uninstall::UninstallPlan::for_scope(&ctx.scope);
    plan.plan_agent(&AntigravityIntegration, &ctx);
    assert!(
        plan.has_owned_content(),
        "uninstall plan must detect unified and legacy artifacts"
    );

    AntigravityIntegration
        .uninstall(&ctx)
        .expect("uninstall ok");

    let unified = home.join(".gemini").join("config").join("mcp_config.json");
    let rules_path = home
        .join(".gemini")
        .join("config")
        .join("rules")
        .join("tokensave.md");
    let hooks_path = home.join(".gemini").join("config").join("hooks.json");
    assert!(
        !unified.exists(),
        "unified config must be deleted when empty, still exists at {unified:?}"
    );
    assert!(
        !rules_path.exists(),
        "managed rules file must be deleted on uninstall, still exists at {rules_path:?}"
    );
    assert!(
        !hooks_path.exists(),
        "hooks.json must be deleted when empty on uninstall, still exists at {hooks_path:?}"
    );
    assert!(
        !legacy_ide.exists(),
        "legacy IDE config must be deleted when empty, still exists at {legacy_ide:?}"
    );
    assert!(
        !legacy_cli.exists(),
        "legacy CLI plugin file must be deleted, still exists at {legacy_cli:?}"
    );
    assert!(!AntigravityIntegration.has_tokensave(home));
}

/// Regression for #1261: `is_detected` must recognize all Antigravity surface
/// directories (`config`, `antigravity`, `antigravity-cli`, `antigravity-ide`)
/// without matching a bare Gemini CLI directory.
#[test]
fn test_antigravity_detection_surfaces() {
    let bare = TempDir::new().expect("bare home");
    std::fs::create_dir_all(bare.path().join(".gemini")).expect("create .gemini");
    std::fs::write(bare.path().join(".gemini").join("settings.json"), "{}")
        .expect("seed gemini settings");
    assert!(
        !AntigravityIntegration.is_detected(bare.path()),
        "bare Gemini CLI directory must not trigger Antigravity detection"
    );

    for surface in [
        "config",
        "antigravity",
        "antigravity-cli",
        "antigravity-ide",
    ] {
        let dir = TempDir::new().expect("surface home");
        std::fs::create_dir_all(dir.path().join(".gemini").join(surface))
            .expect("create surface dir");
        assert!(
            AntigravityIntegration.is_detected(dir.path()),
            "~/.gemini/{surface} must trigger Antigravity detection"
        );
    }
}

/// Regression for #1261: doctor must report an I/O read failure (instead of
/// swallowing it via `load_json_file`) and warn when the server is disabled.
#[test]
fn test_antigravity_doctor_reports_read_errors_and_disabled_server() {
    let unreadable_home = TempDir::new().expect("unreadable home");
    let bad_path = unreadable_home
        .path()
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    // Placing a directory at the config file path guarantees a cross-platform
    // `read_to_string` I/O error without relying on Unix chmod semantics.
    std::fs::create_dir_all(&bad_path).expect("create directory at config path");
    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: unreadable_home.path().to_path_buf(),
        project_path: unreadable_home.path().join("project"),
    };
    AntigravityIntegration.healthcheck(&mut dc, &hctx);
    assert!(
        dc.issues >= 1,
        "doctor must fail when mcp_config.json cannot be read"
    );

    let disabled_home = TempDir::new().expect("disabled home");
    let ctx = InstallContext {
        home: disabled_home.path().to_path_buf(),
        tokensave_bin: "tokensave".to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Global,
        force_permission_style: false,
    };
    AntigravityIntegration.install(&ctx).expect("install ok");
    let config_path = disabled_home
        .path()
        .join(".gemini")
        .join("config")
        .join("mcp_config.json");
    std::fs::write(
        &config_path,
        r#"{"mcpServers":{"tokensave":{"command":"tokensave","args":["serve"],"disabled":true}}}"#,
    )
    .expect("seed disabled server");
    let mut disabled_dc = DoctorCounters::new();
    AntigravityIntegration.healthcheck(
        &mut disabled_dc,
        &HealthcheckContext {
            home: disabled_home.path().to_path_buf(),
            project_path: disabled_home.path().join("project"),
        },
    );
    assert_eq!(disabled_dc.issues, 0);
    assert_eq!(
        disabled_dc.warnings, 1,
        "doctor must warn when Antigravity MCP server is disabled"
    );
}

/// Regression for #1262: project-local Antigravity installs write
/// `.agents/mcp_config.json`, `.agents/rules/tokensave.md`, and
/// `.agents/hooks.json`, preserve unrelated user hooks, pass doctor without a
/// global install, and clean up cleanly on uninstall.
#[test]
fn test_antigravity_local_install_rules_hooks_and_uninstall_preserve_user_hooks() {
    let home = TempDir::new().expect("temp home");
    let project = TempDir::new().expect("temp project");
    let agents_dir = project.path().join(".agents");
    std::fs::create_dir_all(&agents_dir).expect("create .agents");
    let hooks_path = agents_dir.join("hooks.json");
    let custom_handler = serde_json::json!({"type": "command", "command": "./check.sh"});
    let post_tool_use =
        serde_json::json!([{"matcher": "run_command", "hooks": [{"command": "./log.sh"}]}]);
    let original_hooks = serde_json::json!({
        "lint-checker": {"PostToolUse": [{"matcher": "run_command", "hooks": [{"command": "./lint.sh"}]}]},
        "tokensave": {
            "PreToolUse": [{"matcher": "run_command", "hooks": [
                {"command": "/previous/tokensave hook-pre-tool-use", "timeout": 12},
                custom_handler.clone()
            ]}],
            "PostToolUse": post_tool_use.clone()
        }
    });
    std::fs::write(&hooks_path, original_hooks.to_string()).expect("seed user hooks");

    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/path with spaces/tokensave".to_string(),
        tool_permissions: expected_tool_perms(),
        scope: tokensave::agents::InstallScope::Local {
            project_path: project.path().to_path_buf(),
        },
        force_permission_style: false,
    };

    AntigravityIntegration
        .install(&ctx)
        .expect("local install ok");

    let mcp_path = agents_dir.join("mcp_config.json");
    let rules_path = agents_dir.join("rules").join("tokensave.md");
    assert!(mcp_path.exists(), "local mcp_config.json must exist");
    assert!(rules_path.exists(), "local rules/tokensave.md must exist");
    assert!(hooks_path.exists(), "local hooks.json must exist");
    assert!(std::fs::read_to_string(&rules_path)
        .expect("read local rules")
        .starts_with("---\ntrigger: always_on\n---\n"));

    let hooks_body: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("read hooks"))
            .expect("parse hooks");
    assert!(
        hooks_body.get("lint-checker").is_some(),
        "existing user hooks must be preserved"
    );
    let cmd = hooks_body
        .pointer("/tokensave/PreToolUse/0/hooks/0/command")
        .and_then(|v| v.as_str())
        .expect("tokensave hook command");
    assert!(
        cmd.contains("path with spaces/tokensave")
            && cmd.ends_with("hook-pre-tool-use-antigravity"),
        "hook command with spaces must be quoted: {cmd}"
    );
    assert_eq!(
        hooks_body.pointer("/tokensave/PreToolUse/0/hooks/0/timeout"),
        original_hooks.pointer("/tokensave/PreToolUse/0/hooks/0/timeout")
    );
    assert_eq!(
        hooks_body.pointer("/tokensave/PreToolUse/0/hooks/1"),
        Some(&custom_handler)
    );

    let mut dc = DoctorCounters::new();
    AntigravityIntegration.healthcheck(
        &mut dc,
        &HealthcheckContext {
            home: home.path().to_path_buf(),
            project_path: project.path().to_path_buf(),
        },
    );
    assert_eq!(dc.issues, 0, "local install must pass doctor with 0 issues");
    assert_eq!(
        dc.warnings, 0,
        "local install must pass doctor with 0 warnings"
    );

    // Preserving user-disabled hook across reinstall and warning in doctor.
    let mut disabled_hooks = hooks_body.clone();
    disabled_hooks["tokensave"]["enabled"] = serde_json::json!(false);
    std::fs::write(
        &hooks_path,
        serde_json::to_string_pretty(&disabled_hooks).expect("serialize"),
    )
    .expect("write disabled hook");
    AntigravityIntegration
        .install(&ctx)
        .expect("reinstall preserves disabled flag");
    let reinstalled_hooks: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("read hooks"))
            .expect("parse hooks");
    assert_eq!(
        reinstalled_hooks
            .pointer("/tokensave/enabled")
            .and_then(|v| v.as_bool()),
        Some(false),
        "reinstall must preserve user enabled: false on tokensave hook"
    );
    let mut disabled_dc = DoctorCounters::new();
    AntigravityIntegration.healthcheck(
        &mut disabled_dc,
        &HealthcheckContext {
            home: home.path().to_path_buf(),
            project_path: project.path().to_path_buf(),
        },
    );
    assert_eq!(disabled_dc.issues, 0);
    assert_eq!(
        disabled_dc.warnings, 1,
        "doctor must warn when Antigravity PreToolUse hook is disabled"
    );

    let mut plan = tokensave::agents::uninstall::UninstallPlan::for_scope(&ctx.scope);
    plan.plan_agent(&AntigravityIntegration, &ctx);
    assert!(plan.has_owned_content());

    let summary = plan.apply(tokensave::agents::uninstall::UninstallOutput::default());
    assert_eq!(summary.failed, 0, "local uninstall must succeed");
    let remaining_mcp: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&mcp_path).expect("read remaining MCP config"),
    )
    .expect("parse remaining MCP config");
    assert!(remaining_mcp.pointer("/mcpServers/tokensave").is_none());
    assert!(
        !rules_path.exists(),
        "local rules/tokensave.md must be removed"
    );
    assert!(
        hooks_path.exists(),
        "hooks.json with user hooks must stay after uninstall"
    );
    let remaining: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&hooks_path).expect("read hooks"))
            .expect("parse remaining hooks");
    assert_eq!(remaining["lint-checker"], original_hooks["lint-checker"]);
    assert_eq!(
        remaining["tokensave"],
        serde_json::json!({
            "enabled": false,
            "PreToolUse": [{"matcher": "run_command", "hooks": [custom_handler]}],
            "PostToolUse": post_tool_use
        })
    );
}

#[test]
fn test_copilot_install_preserves_existing_config() {
    let dir = TempDir::new().unwrap();
    let original = r#"{
  "editor.fontSize": 14,
  "workbench.colorTheme": "Default Dark+"
}
"#;
    assert_install_backs_up_and_preserves(
        &CopilotIntegration,
        dir.path(),
        original,
        "Default Dark+",
    );
}

/// Meta-test: every agent that goes through `assert_install_backs_up_and_preserves`
/// above must also actually return a path from `primary_config_path`. Catches
/// the case where a new integration is added without wiring up the method,
/// which would otherwise only surface as a confusing panic in CI.
#[test]
fn test_every_tested_agent_advertises_primary_config_path() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let agents: Vec<(&dyn AgentIntegration, &str)> = vec![
        (&ClaudeIntegration, "claude"),
        (&GeminiIntegration, "gemini"),
        (&CursorIntegration, "cursor"),
        (&OpenCodeIntegration, "opencode"),
        (&ZedIntegration, "zed"),
        (&ClineIntegration, "cline"),
        (&RooCodeIntegration, "roo-code"),
        (&CopilotIntegration, "copilot"),
        (&KiloIntegration, "kilo"),
        (&AntigravityIntegration, "antigravity"),
        (&CodexIntegration, "codex"),
        (&KiroIntegration, "kiro"),
        (&KimiIntegration, "kimi"),
    ];
    for (agent, id) in agents {
        let path = agent
            .primary_config_path(home)
            .unwrap_or_else(|| panic!("{id} must implement primary_config_path"));
        assert!(
            path.starts_with(home),
            "{id}: primary_config_path must be under the home arg, got {}",
            path.display()
        );
    }
}

#[test]
fn test_cursor_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    CursorIntegration.install(&ctx).unwrap();
    let mcp_path = home.join(".cursor").join("mcp.json");
    assert!(mcp_path.exists());

    CursorIntegration.uninstall(&ctx).unwrap();

    // mcp.json should be removed (was only tokensave)
    if mcp_path.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
        let has_tokensave = content
            .get("mcpServers")
            .and_then(|v| v.get("tokensave"))
            .is_some();
        assert!(!has_tokensave, "tokensave should be removed from mcp.json");
    }
}

#[test]
fn test_copilot_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    CopilotIntegration.install(&ctx).unwrap();
    CopilotIntegration.uninstall(&ctx).unwrap();

    // CLI config should be cleaned up
    let cli_config = home.join(".copilot").join("mcp-config.json");
    if cli_config.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cli_config).unwrap()).unwrap();
        let has_tokensave = content
            .get("mcpServers")
            .and_then(|v| v.get("tokensave"))
            .is_some();
        assert!(!has_tokensave);
    }
}

#[test]
fn test_vibe_install_then_uninstall() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    VibeIntegration.install(&ctx).unwrap();
    VibeIntegration.uninstall(&ctx).unwrap();

    let config_path = home.join(".vibe").join("config.toml");
    if config_path.exists() {
        let content = std::fs::read_to_string(&config_path).unwrap();
        assert!(
            !content.contains("name = \"tokensave\""),
            "tokensave should be removed from config.toml"
        );
    }

    let prompt_path = home.join(".vibe").join("prompts").join("cli.md");
    if prompt_path.exists() {
        let content = std::fs::read_to_string(&prompt_path).unwrap();
        assert!(
            !content.contains("tokensave"),
            "tokensave rules should be removed from prompt"
        );
    }
}

// ---------------------------------------------------------------------------
// 5. Healthcheck with tempdir
// ---------------------------------------------------------------------------

#[test]
fn test_healthcheck_claude_clean_install() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx_with_real_bin(home);
    ClaudeIntegration.install(&ctx).unwrap();

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    ClaudeIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "clean Claude install should have no issues");
}

#[test]
fn test_healthcheck_gemini_clean_install() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    GeminiIntegration.install(&ctx).unwrap();

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    GeminiIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "clean Gemini install should have no issues");
}

#[test]
fn test_healthcheck_codex_after_install() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    // Doctor now checks that Codex can launch the configured command (#587).
    let ctx = make_install_ctx_with_real_bin(home);
    CodexIntegration.install(&ctx).unwrap();

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    CodexIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(
        dc.issues, 0,
        "Codex healthcheck should pass after a clean install"
    );
}

#[test]
fn test_healthcheck_cursor_clean_install() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    CursorIntegration.install(&ctx).unwrap();

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    CursorIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "clean Cursor install should have no issues");
}

#[test]
fn test_healthcheck_opencode_clean_install() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);
    OpenCodeIntegration.install(&ctx).unwrap();

    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    OpenCodeIntegration.healthcheck(&mut dc, &hctx);
    assert_eq!(dc.issues, 0, "clean OpenCode install should have no issues");
}

#[test]
fn test_healthcheck_no_install_warns() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    // Healthcheck without installing should produce warnings (not crashes)
    let mut dc = DoctorCounters::new();
    let hctx = HealthcheckContext {
        home: home.to_path_buf(),
        project_path: home.to_path_buf(),
    };
    ClaudeIntegration.healthcheck(&mut dc, &hctx);
    // Should have issues (missing config files)
    assert!(
        dc.issues > 0 || dc.warnings > 0,
        "healthcheck on empty dir should report issues or warnings"
    );
}

#[test]
fn test_doctor_counters() {
    let mut dc = DoctorCounters::new();
    assert_eq!(dc.issues, 0);
    assert_eq!(dc.warnings, 0);

    dc.pass("this is fine");
    assert_eq!(dc.issues, 0);
    assert_eq!(dc.warnings, 0);

    dc.fail("something broke");
    assert_eq!(dc.issues, 1);
    assert_eq!(dc.warnings, 0);

    dc.warn("be careful");
    assert_eq!(dc.issues, 1);
    assert_eq!(dc.warnings, 1);

    dc.info("just info");
    assert_eq!(dc.issues, 1);
    assert_eq!(dc.warnings, 1);

    dc.fail("another failure");
    assert_eq!(dc.issues, 2);
    assert_eq!(dc.warnings, 1);
}

// ---------------------------------------------------------------------------
// 6. Helper function tests
// ---------------------------------------------------------------------------

#[test]
fn test_load_json_file_missing() {
    let val = load_json_file(Path::new("/nonexistent/file.json"));
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_load_json_file_valid() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.json");
    std::fs::write(&path, r#"{"key": "value"}"#).unwrap();
    let val = load_json_file(&path);
    assert_eq!(val["key"], "value");
}

#[test]
fn test_load_json_file_invalid_returns_empty() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("bad.json");
    std::fs::write(&path, "not valid json").unwrap();
    let val = load_json_file(&path);
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_load_json_file_strict_missing() {
    let result = load_json_file_strict(Path::new("/nonexistent/file.json"));
    assert!(result.is_ok());
    let val = result.unwrap();
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_load_json_file_strict_empty_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("empty.json");
    std::fs::write(&path, "").unwrap();
    let result = load_json_file_strict(&path);
    assert!(result.is_ok());
    let val = result.unwrap();
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_load_json_file_strict_whitespace_only() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("ws.json");
    std::fs::write(&path, "   \n  \t  ").unwrap();
    let result = load_json_file_strict(&path);
    assert!(result.is_ok());
}

#[test]
fn test_load_json_file_strict_invalid() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("bad.json");
    std::fs::write(&path, "not valid json").unwrap();
    assert!(load_json_file_strict(&path).is_err());
}

#[test]
fn test_load_json_file_strict_valid() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("good.json");
    std::fs::write(&path, r#"{"hello": "world"}"#).unwrap();
    let val = load_json_file_strict(&path).unwrap();
    assert_eq!(val["hello"], "world");
}

#[test]
fn test_backup_config_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    std::fs::write(&path, r#"{"original": true}"#).unwrap();
    let backup = backup_config_file(&path).unwrap();
    assert!(backup.is_some());
    let backup_path = backup.unwrap();
    assert!(backup_path.exists());
    // Verify backup content matches original
    let backup_content = std::fs::read_to_string(&backup_path).unwrap();
    assert_eq!(backup_content, r#"{"original": true}"#);
}

#[test]
fn test_backup_config_file_missing() {
    let result = backup_config_file(Path::new("/nonexistent/file.json")).unwrap();
    assert!(result.is_none());
}

#[test]
fn test_safe_write_json_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("output.json");
    let value = serde_json::json!({"hello": "world"});
    safe_write_json_file(&path, &value, None).unwrap();
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(content["hello"], "world");
}

#[test]
fn test_safe_write_json_file_creates_parent_dirs() {
    let dir = TempDir::new().unwrap();
    let path = dir
        .path()
        .join("deep")
        .join("nested")
        .join("dir")
        .join("output.json");
    let value = serde_json::json!({"nested": true});
    safe_write_json_file(&path, &value, None).unwrap();
    assert!(path.exists());
}

#[test]
fn test_safe_write_json_file_overwrites_existing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("existing.json");
    std::fs::write(&path, r#"{"old": true}"#).unwrap();
    let value = serde_json::json!({"new": true});
    safe_write_json_file(&path, &value, None).unwrap();
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(content["new"], true);
    assert!(content.get("old").is_none());
}

#[test]
fn test_write_json_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("write_test.json");
    let value = serde_json::json!({"test": 42});
    write_json_file(&path, &value).unwrap();
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(content["test"], 42);
}

#[test]
fn test_load_toml_file_missing() {
    let val = load_toml_file(Path::new("/nonexistent/file.toml")).unwrap();
    assert!(val.is_table());
    assert!(val.as_table().unwrap().is_empty());
}

#[test]
fn test_load_toml_file_valid() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.toml");
    std::fs::write(&path, "key = \"value\"\nnumber = 42\n").unwrap();
    let val = load_toml_file(&path).expect("valid TOML should parse as document");
    let table = val.as_table().expect("top-level should be a table");
    assert_eq!(table.get("key").and_then(|v| v.as_str()), Some("value"));
    assert_eq!(table.get("number").and_then(|v| v.as_integer()), Some(42));
}

#[test]
fn test_load_toml_file_invalid_returns_err() {
    // Bug #63: invalid TOML used to silently return an empty table, which let
    // install_mcp_server wipe out the user's config. Now it must surface an
    // error so the caller refuses to overwrite.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("bad.toml");
    std::fs::write(&path, "{{{{not valid toml").unwrap();
    assert!(
        load_toml_file(&path).is_err(),
        "unparseable TOML must surface as error, not silently empty"
    );
}

#[test]
fn test_load_toml_file_empty_file_returns_empty_table() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("empty.toml");
    std::fs::write(&path, "").unwrap();
    let val = load_toml_file(&path).expect("empty file should be treated as empty table");
    assert!(val.as_table().unwrap().is_empty());
}

#[test]
fn test_write_toml_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("output.toml");
    let mut table = toml::map::Map::new();
    table.insert("key".to_string(), toml::Value::String("value".to_string()));
    let val = toml::Value::Table(table);
    write_toml_file(&path, &val).unwrap();
    assert!(path.exists());
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(content.contains("key"));
    assert!(content.contains("value"));
}

#[test]
fn test_write_toml_file_backs_up_existing() {
    // Issue #63: overwriting an existing config must always leave a .bak copy
    // so the user can recover if anything goes wrong.
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("config.toml");
    let original = "preserved = \"keep me\"\n";
    std::fs::write(&path, original).unwrap();

    let mut table = toml::map::Map::new();
    table.insert(
        "new".to_string(),
        toml::Value::String("content".to_string()),
    );
    write_toml_file(&path, &toml::Value::Table(table)).unwrap();

    let backup = dir.path().join("config.toml.bak");
    assert!(
        backup.exists(),
        "write must create a .bak of the prior file"
    );
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        original,
        "the backup must contain the exact previous bytes"
    );
}

#[test]
fn test_write_toml_file_no_backup_when_no_prior_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("fresh.toml");
    let mut table = toml::map::Map::new();
    table.insert("k".to_string(), toml::Value::String("v".to_string()));
    write_toml_file(&path, &toml::Value::Table(table)).unwrap();

    let backup = dir.path().join("fresh.toml.bak");
    assert!(
        !backup.exists(),
        "no backup should be created on first write"
    );
}

// ---------------------------------------------------------------------------
// JSONC helpers
// ---------------------------------------------------------------------------

#[test]
fn test_load_jsonc_file_missing() {
    let val = load_jsonc_file(Path::new("/nonexistent/file.jsonc"));
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_load_jsonc_file_with_comments() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.jsonc");
    std::fs::write(
        &path,
        r#"{
        // This is a comment
        "key": "value", // trailing comment
        /* block comment */
        "number": 42,
    }"#,
    )
    .unwrap();
    let val = load_jsonc_file(&path);
    assert_eq!(val["key"], "value");
    assert_eq!(val["number"], 42);
}

#[test]
fn test_load_jsonc_file_strict_missing() {
    let result = load_jsonc_file_strict(Path::new("/nonexistent/file.jsonc"));
    assert!(result.is_ok());
}

#[test]
fn test_load_jsonc_file_strict_with_comments() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("test.jsonc");
    std::fs::write(
        &path,
        r#"{
        // comment
        "key": "value"
    }"#,
    )
    .unwrap();
    let val = load_jsonc_file_strict(&path).unwrap();
    assert_eq!(val["key"], "value");
}

#[test]
fn test_parse_jsonc() {
    let input = r#"{
        // line comment
        "a": 1,
        /* block */ "b": 2,
    }"#;
    let val = parse_jsonc(input);
    assert_eq!(val["a"], 1);
    assert_eq!(val["b"], 2);
}

// ---------------------------------------------------------------------------
// 7. is_detected / has_tokensave tests
// ---------------------------------------------------------------------------

#[test]
fn test_is_detected_claude() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!ClaudeIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    assert!(ClaudeIntegration.is_detected(home));
}

#[test]
fn test_is_detected_codex() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!CodexIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    assert!(CodexIntegration.is_detected(home));
}

#[test]
fn test_is_detected_gemini() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!GeminiIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    assert!(GeminiIntegration.is_detected(home));
}

#[test]
fn test_is_detected_cursor() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!CursorIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".cursor")).unwrap();
    assert!(CursorIntegration.is_detected(home));
}

#[test]
fn test_is_detected_opencode() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!OpenCodeIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".config").join("opencode")).unwrap();
    assert!(OpenCodeIntegration.is_detected(home));
}

#[test]
fn test_is_detected_zed() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!ZedIntegration.is_detected(home));
    #[cfg(target_os = "macos")]
    std::fs::create_dir_all(home.join("Library").join("Application Support").join("Zed")).unwrap();
    #[cfg(not(target_os = "macos"))]
    std::fs::create_dir_all(home.join(".config").join("zed")).unwrap();
    assert!(ZedIntegration.is_detected(home));
}

#[test]
fn test_is_detected_copilot() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    // Copilot is detected when either VS Code User dir or .copilot dir exists
    assert!(!CopilotIntegration.is_detected(home));
    std::fs::create_dir_all(home.join(".copilot")).unwrap();
    assert!(CopilotIntegration.is_detected(home));
}

#[test]
fn test_has_tokensave_claude() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    // No config => false
    assert!(!ClaudeIntegration.has_tokensave(home));

    // After install => true
    let ctx = make_install_ctx(home);
    ClaudeIntegration.install(&ctx).unwrap();
    assert!(ClaudeIntegration.has_tokensave(home));

    // After uninstall => false
    ClaudeIntegration.uninstall(&ctx).unwrap();
    assert!(!ClaudeIntegration.has_tokensave(home));
}

#[test]
fn test_has_tokensave_gemini() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!GeminiIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    GeminiIntegration.install(&ctx).unwrap();
    assert!(GeminiIntegration.has_tokensave(home));
}

#[test]
fn test_has_tokensave_codex() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!CodexIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    CodexIntegration.install(&ctx).unwrap();
    assert!(home.join(".codex").join("config.toml").exists());
    assert!(
        CodexIntegration.has_tokensave(home),
        "has_tokensave should detect tokensave after a clean install"
    );
}

#[test]
fn test_has_tokensave_cursor() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!CursorIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    CursorIntegration.install(&ctx).unwrap();
    assert!(CursorIntegration.has_tokensave(home));
}

#[test]
fn test_has_tokensave_opencode() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!OpenCodeIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    OpenCodeIntegration.install(&ctx).unwrap();
    assert!(OpenCodeIntegration.has_tokensave(home));
}

#[test]
fn test_has_tokensave_copilot() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    assert!(!CopilotIntegration.has_tokensave(home));

    let ctx = make_install_ctx(home);
    CopilotIntegration.install(&ctx).unwrap();
    assert!(CopilotIntegration.has_tokensave(home));
}

// ---------------------------------------------------------------------------
// 8. Idempotency tests
// ---------------------------------------------------------------------------

#[test]
fn test_claude_install_idempotent() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    // Install twice should not fail
    ClaudeIntegration.install(&ctx).unwrap();
    ClaudeIntegration.install(&ctx).unwrap();

    // Config should still be valid
    let claude_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
    assert!(claude_json["mcpServers"]["tokensave"].is_object());
}

#[test]
fn test_gemini_install_idempotent() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    GeminiIntegration.install(&ctx).unwrap();
    GeminiIntegration.install(&ctx).unwrap();

    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join(".gemini").join("settings.json")).unwrap(),
    )
    .unwrap();
    assert!(settings["mcpServers"]["tokensave"].is_object());
}

#[test]
fn test_uninstall_without_install_does_not_crash() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let ctx = make_install_ctx(home);

    // Uninstalling when nothing is installed should not panic or error
    ClaudeIntegration.uninstall(&ctx).unwrap();
    GeminiIntegration.uninstall(&ctx).unwrap();
    CodexIntegration.uninstall(&ctx).unwrap();
    CursorIntegration.uninstall(&ctx).unwrap();
    CopilotIntegration.uninstall(&ctx).unwrap();
    OpenCodeIntegration.uninstall(&ctx).unwrap();
    ZedIntegration.uninstall(&ctx).unwrap();
    ClineIntegration.uninstall(&ctx).unwrap();
    RooCodeIntegration.uninstall(&ctx).unwrap();
    KiroIntegration.uninstall(&ctx).unwrap();
    VibeIntegration.uninstall(&ctx).unwrap();
}

// ---------------------------------------------------------------------------
// 9. Install preserves existing config
// ---------------------------------------------------------------------------

#[test]
fn test_claude_install_preserves_existing_claude_json() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    // Pre-populate .claude.json with other data
    let claude_json_path = home.join(".claude.json");
    std::fs::write(
        &claude_json_path,
        r#"{"mcpServers": {"other-server": {"command": "foo"}}, "customKey": 42}"#,
    )
    .unwrap();

    let ctx = make_install_ctx(home);
    ClaudeIntegration.install(&ctx).unwrap();

    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&claude_json_path).unwrap()).unwrap();
    // tokensave added
    assert!(content["mcpServers"]["tokensave"].is_object());
    // existing server preserved
    assert!(content["mcpServers"]["other-server"].is_object());
    // custom key preserved
    assert_eq!(content["customKey"], 42);
}

#[test]
fn test_gemini_install_preserves_existing_settings() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    let settings_path = home.join(".gemini").join("settings.json");
    std::fs::create_dir_all(home.join(".gemini")).unwrap();
    std::fs::write(
        &settings_path,
        r#"{"mcpServers": {"other": {"command": "bar"}}, "theme": "dark"}"#,
    )
    .unwrap();

    let ctx = make_install_ctx(home);
    GeminiIntegration.install(&ctx).unwrap();

    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert!(content["mcpServers"]["tokensave"].is_object());
    assert!(content["mcpServers"]["other"].is_object());
    assert_eq!(content["theme"], "dark");
}

// ---------------------------------------------------------------------------
// 10. Constants sanity
// ---------------------------------------------------------------------------

#[test]
fn test_tool_names_not_empty() {
    let names = tool_names();
    assert!(!names.is_empty());
    for name in &names {
        assert!(
            name.starts_with("tokensave_"),
            "tool name should start with tokensave_: {name}"
        );
    }
}

#[test]
fn test_read_only_tool_names_excludes_mutating_tools() {
    let read_only = read_only_tool_names();
    let read_only_set: std::collections::HashSet<&str> =
        read_only.iter().map(String::as_str).collect();
    let known_tools: std::collections::HashSet<String> = tool_names().into_iter().collect();
    assert!(!read_only.is_empty());

    for name in &read_only {
        assert!(
            known_tools.contains(name),
            "read-only tool should be a known MCP tool: {name}"
        );
    }

    for mutating in [
        "tokensave_str_replace",
        "tokensave_multi_str_replace",
        "tokensave_insert_at",
        "tokensave_ast_grep_rewrite",
        "tokensave_session_start",
        "tokensave_session_end",
        "tokensave_record_decision",
        "tokensave_record_code_area",
        "tokensave_create_file",
    ] {
        assert!(
            !read_only_set.contains(mutating),
            "mutating tool should not be read-only: {mutating}"
        );
    }
}

/// The core toolset is the default (#576), so the first call that lists more
/// tools is `tokensave_more`. It must be granted at install time like every
/// other tool, or that first call prompts.
#[test]
fn test_install_time_tool_lists_include_tokensave_more() {
    let more = tokensave::mcp::tools::MORE_TOOL;
    assert!(tool_names().contains(&more.to_string()));
    assert!(read_only_tool_names().contains(&more.to_string()));
    assert!(expected_tool_perms().contains(&format!("mcp__tokensave__{more}")));
    assert_eq!(
        tool_names().len(),
        tokensave::mcp::tools::get_tool_definitions().len() + 1
    );
}

#[test]
fn test_expected_tool_perms_not_empty() {
    let perms = expected_tool_perms();
    assert!(!perms.is_empty());
    for perm in &perms {
        assert!(
            perm.starts_with("mcp__tokensave__"),
            "tool perm should start with mcp__tokensave__: {perm}"
        );
    }
}

#[test]
fn test_tool_perms_match_tool_names() {
    let names = read_only_tool_names();
    let perms = expected_tool_perms();
    assert_eq!(
        names.len(),
        perms.len(),
        "tool_names and expected_tool_perms should have same length"
    );
    for name in &names {
        let expected_perm = format!("mcp__tokensave__{name}");
        assert!(
            perms.contains(&expected_perm),
            "missing permission for tool {name}: expected {expected_perm}"
        );
    }
}

// ---------------------------------------------------------------------------
// 11. restore_config_backup
// ---------------------------------------------------------------------------

#[test]
fn test_restore_config_backup_restores_content() {
    let dir = TempDir::new().unwrap();
    let original_path = dir.path().join("config.json");
    let backup_path = dir.path().join("config.json.bak");

    // Create original and backup
    std::fs::write(&original_path, r#"{"version": 1}"#).unwrap();
    std::fs::write(&backup_path, r#"{"version": 1}"#).unwrap();

    // Corrupt the original
    std::fs::write(&original_path, "CORRUPTED").unwrap();

    // Restore from backup
    restore_config_backup(&original_path, &backup_path);

    let restored = std::fs::read_to_string(&original_path).unwrap();
    assert_eq!(
        restored, r#"{"version": 1}"#,
        "restored content should match the backup"
    );
}

#[test]
fn test_restore_config_backup_to_missing_original() {
    let dir = TempDir::new().unwrap();
    let original_path = dir.path().join("config.json");
    let backup_path = dir.path().join("config.json.bak");

    // Only create backup, not original
    std::fs::write(&backup_path, r#"{"saved": true}"#).unwrap();

    restore_config_backup(&original_path, &backup_path);

    assert!(
        original_path.exists(),
        "original should be created from backup"
    );
    let content = std::fs::read_to_string(&original_path).unwrap();
    assert_eq!(content, r#"{"saved": true}"#);
}

#[test]
fn test_restore_config_backup_missing_backup_does_not_panic() {
    let dir = TempDir::new().unwrap();
    let original_path = dir.path().join("config.json");
    let backup_path = dir.path().join("config.json.bak");

    std::fs::write(&original_path, "original").unwrap();

    // Restore with a nonexistent backup — should not panic
    restore_config_backup(&original_path, &backup_path);

    // Original should remain untouched since backup failed
    let content = std::fs::read_to_string(&original_path).unwrap();
    assert_eq!(content, "original");
}

// ---------------------------------------------------------------------------
// 12. which_tokensave
// ---------------------------------------------------------------------------

#[test]
fn test_which_tokensave_returns_some_or_none() {
    // which_tokensave checks current_exe and PATH — we just verify it
    // doesn't panic and returns a sensible result.
    let result = which_tokensave();
    // In a test environment, the current exe is the test runner, not tokensave,
    // so it may return None (unless tokensave is on PATH). Either way, no panic.
    if let Some(ref path) = result {
        assert!(!path.is_empty(), "path should not be empty if Some");
    }
    // Test passes regardless of Some or None — just ensures no panic.
}

// ---------------------------------------------------------------------------
// 13. home_dir
// ---------------------------------------------------------------------------

#[test]
fn test_home_dir_returns_some() {
    let result = home_dir();
    assert!(
        result.is_some(),
        "home_dir should return Some on most systems"
    );
    let home = result.unwrap();
    assert!(home.is_absolute(), "home dir should be an absolute path");
}

// ---------------------------------------------------------------------------
// 14. migrate_installed_agents
// ---------------------------------------------------------------------------

#[test]
fn test_migrate_installed_agents_skips_when_already_populated() {
    if !in_isolated_user_config(
        module_path!(),
        "test_migrate_installed_agents_skips_when_already_populated",
    ) {
        return;
    }
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let mut config = tokensave::user_config::UserConfig::default();
    config.installed_agents = vec!["claude".to_string()];

    // Should return immediately since installed_agents is non-empty
    migrate_installed_agents(home, &mut config);

    // The existing list should be unchanged
    assert_eq!(config.installed_agents, vec!["claude".to_string()]);
}

#[test]
fn test_migrate_installed_agents_detects_installed_agents() {
    if !in_isolated_user_config(
        module_path!(),
        "test_migrate_installed_agents_detects_installed_agents",
    ) {
        return;
    }
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    // Install copilot so it can be detected
    let ctx = make_install_ctx(home);
    CopilotIntegration.install(&ctx).unwrap();

    let mut config = tokensave::user_config::UserConfig::default();
    assert!(config.installed_agents.is_empty());

    // Migration scans for Copilot and saves it to the isolated user state.
    migrate_installed_agents(home, &mut config);

    assert!(
        config.installed_agents.contains(&"copilot".to_string()),
        "copilot should be detected, got: {:?}",
        config.installed_agents
    );
    assert_eq!(
        tokensave::user_config::UserConfig::load().installed_agents,
        config.installed_agents
    );
}

#[test]
fn test_migrate_installed_agents_empty_home_no_change() {
    if !in_isolated_user_config(
        module_path!(),
        "test_migrate_installed_agents_empty_home_no_change",
    ) {
        return;
    }
    let dir = TempDir::new().unwrap();
    let home = dir.path();
    let mut config = tokensave::user_config::UserConfig::default();

    migrate_installed_agents(home, &mut config);

    // No agents installed in empty home, list should remain empty
    assert!(
        config.installed_agents.is_empty(),
        "installed_agents should remain empty when no agents detected"
    );
}

// ---------------------------------------------------------------------------
// 15. pick_integrations_interactive (no-agent-detected error path)
// ---------------------------------------------------------------------------

#[test]
fn test_pick_integrations_interactive_no_agents_detected() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    // Empty home — no agents detected
    let result = pick_integrations_interactive(home, &[]);
    assert!(
        result.is_err(),
        "pick_integrations_interactive should error when no agents detected"
    );

    let err_msg = format!("{}", result.unwrap_err());
    assert!(
        err_msg.contains("No supported agents detected"),
        "error should mention no agents detected, got: {err_msg}"
    );
}

#[test]
fn test_pick_integrations_interactive_single_uninstalled_agent() {
    let dir = TempDir::new().unwrap();
    let home = dir.path();

    // Create only the .copilot dir so exactly one agent is detected
    std::fs::create_dir_all(home.join(".copilot")).unwrap();

    // Single detected agent that is NOT installed => fast path returns it directly
    let result = pick_integrations_interactive(home, &[]);
    assert!(
        result.is_ok(),
        "should succeed with single uninstalled agent"
    );
    let (to_install, to_uninstall) = result.unwrap();
    assert_eq!(to_install, vec!["copilot".to_string()]);
    assert!(to_uninstall.is_empty());
}

// ---------------------------------------------------------------------------
// 16. vscode_data_dir / copilot_cli_dir
// ---------------------------------------------------------------------------

#[test]
fn test_vscode_data_dir_is_under_home() {
    let home = Path::new("/fake/home");
    let dir = tokensave::agents::vscode_data_dir(home);
    assert!(
        dir.starts_with("/fake/home"),
        "vscode_data_dir should be under home: {}",
        dir.display()
    );
}

#[test]
fn test_copilot_cli_dir_is_under_home() {
    let home = Path::new("/fake/home");
    let dir = tokensave::agents::copilot_cli_dir(home);
    assert_eq!(
        dir,
        Path::new("/fake/home/.copilot"),
        "copilot_cli_dir should be home/.copilot"
    );
}

// ---------------------------------------------------------------------------
// 17. parse_jsonc edge cases
// ---------------------------------------------------------------------------

#[test]
fn test_parse_jsonc_empty_string() {
    let val = parse_jsonc("");
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_parse_jsonc_only_comments() {
    let input = "// just a comment\n/* block */\n";
    let val = parse_jsonc(input);
    assert!(val.is_object());
    assert!(val.as_object().unwrap().is_empty());
}

#[test]
fn test_parse_jsonc_nested_comments() {
    let input = r#"{
        "a": "hello // not a comment",
        /* this is a real comment */
        "b": true
    }"#;
    let val = parse_jsonc(input);
    assert_eq!(val["a"].as_str().unwrap(), "hello // not a comment");
    assert_eq!(val["b"], true);
}

#[test]
fn test_parse_jsonc_trailing_comma_in_object() {
    let input = r#"{"a": 1, "b": 2,}"#;
    let val = parse_jsonc(input);
    assert_eq!(val["a"], 1);
    assert_eq!(val["b"], 2);
}

#[test]
fn test_parse_jsonc_trailing_comma_in_array() {
    let input = r#"{"arr": [1, 2, 3,]}"#;
    let val = parse_jsonc(input);
    let arr = val["arr"].as_array().unwrap();
    assert_eq!(arr.len(), 3);
}

// ---------------------------------------------------------------------------
// 18. backup + safe_write round-trip
// ---------------------------------------------------------------------------

#[test]
fn test_backup_and_safe_write_round_trip() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("roundtrip.json");

    // Create initial file
    let initial = serde_json::json!({"name": "tokensave", "version": 1});
    safe_write_json_file(&path, &initial, None).unwrap();

    // Create backup
    let backup = backup_config_file(&path).unwrap();
    assert!(backup.is_some());
    let backup_path = backup.unwrap();

    // Overwrite with new content
    let updated = serde_json::json!({"name": "tokensave", "version": 2});
    safe_write_json_file(&path, &updated, Some(&backup_path)).unwrap();

    // Verify new content
    let content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(content["version"], 2);

    // Verify backup still has old content
    let backup_content: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&backup_path).unwrap()).unwrap();
    assert_eq!(backup_content["version"], 1);

    // Restore from backup
    restore_config_backup(&path, &backup_path);
    let restored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(restored["version"], 1);
}
