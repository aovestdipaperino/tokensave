use tempfile::TempDir;
use tokensave::agents::get_integration;
use tokensave::agents::{DoctorCounters, HealthcheckContext, InstallContext, InstallScope};

use crate::common::read_json;

#[test]
fn copilot_local_preserves_bare_configuration_and_shared_mcp() {
    let project = TempDir::new().expect("project");
    let home = TempDir::new().expect("home");
    let directory = project.path().join(".github");
    std::fs::create_dir(&directory).expect("create GitHub configuration directory");
    let path = directory.join("mcp.json");
    let shared_path = project.path().join(".mcp.json");
    let original = r#"{"other":{"command":"other"},"tokensave":{"command":"tokensave","tools":["tokensave_search"]}}"#;
    let shared = r#"{"mcpServers":{"tokensave":{"command":"tokensave","args":["serve"]}}}"#;
    std::fs::write(&path, original).expect("write bare workspace configuration");
    std::fs::write(&shared_path, shared).expect("write shared MCP registration");
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "path with spaces/tokensave".into(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: project.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    let agent = get_integration("copilot").expect("Copilot integration");
    agent.install(&ctx).expect("install Copilot workspace MCP");
    let installed = std::fs::read(&path).expect("read installed configuration");
    agent.install(&ctx).expect("repeat installation");
    assert_eq!(
        std::fs::read(&path).expect("read reinstalled configuration"),
        installed
    );
    assert_eq!(
        read_json(&path)["tokensave"]["tools"][0],
        "tokensave_search"
    );
    assert_eq!(read_json(&path)["tokensave"]["args"][0], "serve");
    let mut counters = DoctorCounters::default();
    assert!(agent.healthcheck_project(
        &mut counters,
        &HealthcheckContext {
            home: home.path().to_path_buf(),
            project_path: project.path().to_path_buf(),
        }
    ));
    assert_eq!(counters.warnings, 1);
    agent
        .uninstall(&ctx)
        .expect("remove workspace registration");
    assert_eq!(
        read_json(&path),
        serde_json::json!({"other":{"command":"other"}})
    );
    assert_eq!(
        std::fs::read_to_string(&shared_path).expect("read shared entry"),
        shared
    );
    assert!(!home.path().join(".copilot").exists());
    let collision = r#"{"mcpServers":{"tokensave":{"command":"unrelated"}}}"#;
    std::fs::write(&path, collision).expect("write user-owned entry");
    assert!(agent.install(&ctx).is_err());
    agent.uninstall(&ctx).expect("preserve user-owned server");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read user-owned entry"),
        collision
    );
}

#[test]
fn codex_local_mcp_install_and_uninstall_preserve_other_settings() {
    let home = TempDir::new().expect("create test home");
    let project = TempDir::new().expect("create test project");
    let project_config = project.path().join(".codex").join("config.toml");
    std::fs::create_dir(project.path().join(".codex")).expect("create project config directory");
    let original = r#"
model = "custom"

[mcp_servers.other]
command = "other"

[mcp_servers.tokensave]
startup_timeout_sec = 90
enabled_tools = ["tokensave_search"]
"#;
    let read_config =
        || std::fs::read_to_string(&project_config).expect("read project configuration");
    std::fs::write(&project_config, original).expect("write project configuration");
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "path with spaces/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: project.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    let ag = get_integration("codex").unwrap();
    assert!(ag.supports_local());
    ag.install(&ctx).expect("install project MCP registration");
    let installed = read_config();
    ag.install(&ctx)
        .expect("reinstall project MCP registration");
    assert_eq!(read_config(), installed);
    let config: toml::Table = toml::from_str(&installed).expect("parse installed TOML");
    let server = &config["mcp_servers"]["tokensave"];
    assert_eq!(server["command"].as_str(), Some(ctx.tokensave_bin.as_str()));
    assert_eq!(server["startup_timeout_sec"].as_integer(), Some(90));
    assert_eq!(
        server["enabled_tools"]
            .as_array()
            .expect("preserve tool filter")[0]
            .as_str(),
        Some("tokensave_search")
    );

    let custom_home = home.path().join("custom-codex");
    let user_config = custom_home.join("config.toml");
    std::fs::create_dir(&custom_home).expect("create custom Codex home");
    std::fs::write(&user_config, original).expect("write user-scoped MCP registration");
    let diagnostic = std::process::Command::new(env!("CARGO_BIN_EXE_tokensave"))
        .current_dir(project.path())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("CODEX_HOME", home.path().join("unused-codex-home"))
        .args(["doctor", "--agent", "codex"])
        .output()
        .expect("diagnose project-only Codex registration");
    assert!(
        String::from_utf8_lossy(&diagnostic.stderr).contains("Codex project MCP server registered"),
        "{diagnostic:?}"
    );
    let uninstall = |dry_run| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_tokensave"));
        command
            .current_dir(project.path())
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("CODEX_HOME", &custom_home)
            .args(["uninstall", "--local", "--agent", "codex", "--verbose"]);
        if dry_run {
            command.arg("--dry-run");
        }
        let output = command.output().expect("run local uninstall");
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("config.toml"));
        assert_eq!(
            std::fs::read_to_string(&user_config).expect("read user-scoped config"),
            original
        );
    };
    uninstall(true);
    assert_eq!(read_config(), installed);
    uninstall(false);
    let config: toml::Table = toml::from_str(&read_config()).expect("parse remaining TOML");
    assert!(config["mcp_servers"].get("tokensave").is_none());

    ag.uninstall(&ctx).expect("repeat project uninstall");
    assert_eq!(config["model"].as_str(), Some("custom"));
    assert_eq!(
        config["mcp_servers"]["other"]["command"].as_str(),
        Some("other")
    );
    assert!(!project.path().join(".codex").join("hooks.json").exists());
    assert!(!home.path().join(".codex").exists());

    let malformed = "[mcp_servers";
    std::fs::write(&project_config, malformed).expect("write malformed TOML");
    assert!(ag.install(&ctx).is_err());
    assert_eq!(read_config(), malformed);
}

#[test]
fn claude_supports_local() {
    assert!(get_integration("claude").unwrap().supports_local());
}

#[test]
fn claude_local_writes_project_files_only() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();

    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec!["mcp__tokensave__search".to_string()],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("claude").unwrap().install(&ctx).unwrap();

    // Project files exist with tokensave registered.
    let mcp = read_json(&proj.path().join(".mcp.json"));
    assert!(mcp["mcpServers"]["tokensave"].is_object());
    let settings = read_json(&proj.path().join(".claude").join("settings.json"));
    assert!(settings["hooks"]["PreToolUse"].is_array());
    assert!(
        !proj.path().join("CLAUDE.md").exists(),
        "local install should not create/touch project CLAUDE.md"
    );
    assert!(proj
        .path()
        .join(".claude")
        .join("rules")
        .join("tokensave.md")
        .exists());

    // Global config under home was NOT touched.
    assert!(
        !home.path().join(".claude.json").exists(),
        "must not write global ~/.claude.json"
    );
    assert!(
        !home.path().join(".claude").join("settings.json").exists(),
        "must not write global settings"
    );
}

#[test]
fn doctor_preserves_valid_local_mcp_json() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let mcp_path = proj.path().join(".mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers":{"tokensave":{"command":"/usr/bin/tokensave","args":["serve"]}}}"#,
    )
    .unwrap();

    let mut dc = DoctorCounters::new();
    let ctx = HealthcheckContext {
        home: home.path().to_path_buf(),
        project_path: proj.path().to_path_buf(),
    };
    get_integration("claude")
        .unwrap()
        .healthcheck(&mut dc, &ctx);

    assert!(
        mcp_path.exists(),
        "doctor must NOT delete a valid local .mcp.json"
    );
}

#[test]
fn cursor_local_writes_project_mcp_only() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("cursor").unwrap().install(&ctx).unwrap();
    let mcp = read_json(&proj.path().join(".cursor").join("mcp.json"));
    assert!(mcp["mcpServers"]["tokensave"].is_object());
    assert!(
        !home.path().join(".cursor").join("mcp.json").exists(),
        "must not write global cursor config"
    );
}

#[test]
fn gemini_local_writes_project_settings() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("gemini").unwrap().install(&ctx).unwrap();
    let settings = read_json(&proj.path().join(".gemini").join("settings.json"));
    assert!(settings["mcpServers"]["tokensave"].is_object());
    assert!(!home.path().join(".gemini").join("settings.json").exists());
}

#[test]
fn kiro_local_writes_workspace_mcp() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("kiro").unwrap().install(&ctx).unwrap();
    let mcp = read_json(&proj.path().join(".kiro").join("settings").join("mcp.json"));
    assert!(mcp["mcpServers"]["tokensave"].is_object());
    assert!(!home
        .path()
        .join(".kiro")
        .join("settings")
        .join("mcp.json")
        .exists());
}

#[test]
fn zed_local_writes_project_settings() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("zed").unwrap().install(&ctx).unwrap();
    let settings = read_json(&proj.path().join(".zed").join("settings.json"));
    assert!(settings["context_servers"]["tokensave"].is_object());
}

#[test]
fn roo_local_writes_project_mcp() {
    let home = TempDir::new().unwrap();
    let proj = TempDir::new().unwrap();
    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "/usr/bin/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: proj.path().to_path_buf(),
        },
        force_permission_style: false,
    };
    get_integration("roo-code").unwrap().install(&ctx).unwrap();
    let mcp = read_json(&proj.path().join(".roo").join("mcp.json"));
    assert!(mcp["mcpServers"]["tokensave"].is_object());
}

#[test]
fn opencode_local_healthcheck_recognizes_both_config_shapes() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    std::fs::create_dir_all(home.path().join(".config").join("opencode"))
        .expect("create OpenCode config directory");
    let agent = get_integration("opencode").expect("OpenCode integration");
    assert!(agent.supports_local());

    let config_path = project.path().join("opencode.json");
    let hctx = HealthcheckContext {
        home: home.path().to_path_buf(),
        project_path: project.path().to_path_buf(),
    };
    let shapes = [
        (
            "V1",
            r#"{"mcp":{"tokensave":{"type":"local","command":["/usr/bin/tokensave","serve"]}}}"#,
        ),
        (
            "V2",
            r#"{"mcp":{"servers":{"tokensave":{"type":"local","command":["/usr/bin/tokensave","serve"]}}}}"#,
        ),
    ];
    for (shape, contents) in shapes {
        std::fs::write(&config_path, contents).expect("write project-local config");
        let mut dc = DoctorCounters::new();
        assert!(
            agent.healthcheck_project(&mut dc, &hctx),
            "{shape} project registration should be detected"
        );
        assert_eq!(dc.issues, 0, "{shape} registration should not fail");
        assert_eq!(dc.warnings, 0, "{shape} registration should not warn");
        assert_eq!(
            std::fs::read_to_string(&config_path).expect("read project-local config"),
            contents,
            "doctor must not rewrite project config"
        );
    }

    std::fs::write(
        &config_path,
        r#"{"mcp":{"tokensave":{"command":["/usr/bin/tokensave"]}}}"#,
    )
    .expect("write registration without serve");
    let mut dc = DoctorCounters::new();
    assert!(
        !agent.healthcheck_project(&mut dc, &hctx),
        "a registration without serve is not a working local install"
    );
}

#[test]
fn doctor_accepts_valid_project_local_opencode_config_without_global_config() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    std::fs::create_dir_all(home.path().join(".config").join("opencode"))
        .expect("create OpenCode config directory");
    std::fs::write(
        project.path().join("opencode.json"),
        r#"{"mcp":{"servers":{"tokensave":{"type":"local","command":["tokensave","serve"]}}}}"#,
    )
    .expect("write project-local OpenCode config");

    let variants: [&[&str]; 2] = [&["--read-only"], &[]];
    for flags in variants {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_tokensave"))
            .current_dir(project.path())
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .env("TOKENSAVE_TELEMETRY", "0")
            .env("DO_NOT_TRACK", "1")
            .arg("doctor")
            .arg("--agent")
            .arg("opencode")
            .args(flags)
            .output()
            .expect("run doctor for project-local OpenCode install");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("is on this machine, but tokensave is not installed in it"),
            "{output:?}"
        );
        assert!(
            !stderr.contains("was not found and tokensave is not installed in it"),
            "{output:?}"
        );
    }
}

#[test]
fn antigravity_local_mcp_install_doctor_and_uninstall_preserve_other_servers() {
    let home = TempDir::new().expect("home");
    let project = TempDir::new().expect("project");
    let agents_dir = project.path().join(".agents");
    std::fs::create_dir(&agents_dir).expect("create .agents directory");
    let config_path = agents_dir.join("mcp_config.json");
    let original = r#"{"mcpServers":{"other":{"command":"other-bin"}}}"#;
    std::fs::write(&config_path, original).expect("write project mcp_config.json");

    let ctx = InstallContext {
        home: home.path().to_path_buf(),
        tokensave_bin: "path with spaces/tokensave".to_string(),
        tool_permissions: vec![],
        scope: InstallScope::Local {
            project_path: project.path().to_path_buf(),
        },
        force_permission_style: false,
    };

    let agent = get_integration("antigravity").expect("Antigravity integration");
    assert!(agent.supports_local());

    agent
        .install(&ctx)
        .expect("install Antigravity project MCP");
    let installed = std::fs::read(&config_path).expect("read installed project config");
    agent
        .install(&ctx)
        .expect("repeat Antigravity project MCP install");
    assert_eq!(
        std::fs::read(&config_path).expect("read reinstalled project config"),
        installed
    );
    assert!(
        !home.path().join(".gemini").exists(),
        "project-local install must not touch global ~/.gemini"
    );

    let parsed = read_json(&config_path);
    assert_eq!(parsed["mcpServers"]["other"]["command"], "other-bin");
    assert_eq!(
        parsed["mcpServers"]["tokensave"]["command"],
        "path with spaces/tokensave"
    );
    assert_eq!(parsed["mcpServers"]["tokensave"]["args"][0], "serve");

    let hctx = HealthcheckContext {
        home: home.path().to_path_buf(),
        project_path: project.path().to_path_buf(),
    };
    let mut dc = DoctorCounters::new();
    assert!(
        agent.healthcheck_project(&mut dc, &hctx),
        "project-local Antigravity config should be detected by doctor"
    );
    assert_eq!(dc.issues, 0);
    assert_eq!(dc.warnings, 0);

    let diagnostic = std::process::Command::new(env!("CARGO_BIN_EXE_tokensave"))
        .current_dir(project.path())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args(["doctor", "--agent", "antigravity", "--read-only"])
        .output()
        .expect("run Antigravity doctor");
    let stderr = String::from_utf8_lossy(&diagnostic.stderr);
    assert!(
        stderr.contains("Antigravity integration (configuration checks)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Antigravity project MCP server registered in"),
        "{stderr}"
    );
    assert!(
        stderr.contains("Live MCP checks require an Antigravity session"),
        "{stderr}"
    );

    // A registration without `serve` must not count as a valid local install.
    std::fs::write(
        &config_path,
        r#"{"mcpServers":{"tokensave":{"command":"tokensave","args":[]},"other":{"command":"other-bin"}}}"#,
    )
    .expect("write registration missing serve");
    let mut missing_serve_dc = DoctorCounters::new();
    assert!(!agent.healthcheck_project(&mut missing_serve_dc, &hctx));
    assert_eq!(missing_serve_dc.issues, 1);

    // Restore valid local install, then verify uninstall preserves `other`.
    std::fs::write(&config_path, &installed).expect("restore installed config");
    let mut plan = tokensave::agents::uninstall::UninstallPlan::for_scope(&ctx.scope);
    plan.plan_agent(agent.as_ref(), &ctx);
    assert!(plan.has_owned_content());

    agent
        .uninstall(&ctx)
        .expect("uninstall Antigravity project MCP");
    assert_eq!(
        read_json(&config_path),
        serde_json::json!({"mcpServers": {"other": {"command": "other-bin"}}})
    );
}
