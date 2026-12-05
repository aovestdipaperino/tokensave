// ---------------------------------------------------------------------------
// Registry
// ---------------------------------------------------------------------------

use crate::agents::integrations::{
    AntigravityIntegration, AugmentIntegration, ClaudeIntegration, ClineIntegration,
    CodexIntegration, CopilotIntegration, CursorIntegration, DroidIntegration, GeminiIntegration,
    GrokIntegration, KiloIntegration, KimiIntegration, KiroIntegration, OmpIntegration,
    OpenCodeIntegration, PiIntegration, PlankIntegration, QwenIntegration, RooCodeIntegration,
    VibeIntegration, ZedIntegration,
};
use crate::agents::traits::AgentIntegration;
use crate::errors::TokenSaveError;
use std::path::Path;

/// Returns the agent matching `id`, or an error if unknown.
pub fn get_integration(id: &str) -> crate::errors::Result<Box<dyn AgentIntegration>> {
    match id {
        "claude" => Ok(Box::new(ClaudeIntegration)),
        "opencode" => Ok(Box::new(OpenCodeIntegration)),
        "codex" => Ok(Box::new(CodexIntegration)),
        "gemini" => Ok(Box::new(GeminiIntegration)),
        "qwen" => Ok(Box::new(QwenIntegration)),
        "copilot" => Ok(Box::new(CopilotIntegration)),
        "cursor" => Ok(Box::new(CursorIntegration)),
        "droid" => Ok(Box::new(DroidIntegration)),
        "zed" => Ok(Box::new(ZedIntegration)),
        "cline" => Ok(Box::new(ClineIntegration)),
        "roo-code" => Ok(Box::new(RooCodeIntegration)),
        "antigravity" => Ok(Box::new(AntigravityIntegration)),
        "kilo" => Ok(Box::new(KiloIntegration)),
        "kiro" => Ok(Box::new(KiroIntegration)),
        "kimi" => Ok(Box::new(KimiIntegration)),
        "vibe" => Ok(Box::new(VibeIntegration)),
        "grok" => Ok(Box::new(GrokIntegration)),
        "omp" => Ok(Box::new(OmpIntegration)),
        "pi" => Ok(Box::new(PiIntegration)),
        "plank" => Ok(Box::new(PlankIntegration)),
        "auggie" => Ok(Box::new(AugmentIntegration)),
        _ => Err(TokenSaveError::Config {
            message: format!(
                "unknown agent: \"{id}\". Available agents: {}",
                available_integrations().join(", ")
            ),
        }),
    }
}

/// Returns all registered agents.
pub fn all_integrations() -> Vec<Box<dyn AgentIntegration>> {
    vec![
        Box::new(ClaudeIntegration),
        Box::new(OpenCodeIntegration),
        Box::new(CodexIntegration),
        Box::new(GeminiIntegration),
        Box::new(QwenIntegration),
        Box::new(CopilotIntegration),
        Box::new(CursorIntegration),
        Box::new(DroidIntegration),
        Box::new(ZedIntegration),
        Box::new(ClineIntegration),
        Box::new(RooCodeIntegration),
        Box::new(AntigravityIntegration),
        Box::new(KiloIntegration),
        Box::new(KiroIntegration),
        Box::new(KimiIntegration),
        Box::new(VibeIntegration),
        Box::new(GrokIntegration),
        Box::new(OmpIntegration),
        Box::new(PiIntegration),
        Box::new(PlankIntegration),
        Box::new(AugmentIntegration),
    ]
}

/// Returns the CLI identifiers of all registered agents (for help text).
pub fn available_integrations() -> Vec<&'static str> {
    vec![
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
    ]
}

/// Returns agent IDs that have tokensave configured under `home` but are
/// absent from `current`. Pure — does no I/O on the config file.
pub fn detect_missing_installed_agents(home: &Path, current: &[String]) -> Vec<String> {
    let mut additions = Vec::new();
    for ag in all_integrations() {
        let id = ag.id().to_string();
        if !current.contains(&id) && ag.has_tokensave(home) {
            additions.push(id);
        }
    }
    additions
}

/// Backfill `installed_agents` for users upgrading from older versions.
///
/// Always scans every agent and adds any that have tokensave configured
/// (e.g. an `~/.claude.json` MCP server entry) but are absent from
/// `installed_agents`. Without the additive scan, a user who installed
/// agent A first and agent B later would have only A in the list, so
/// `tokensave reinstall` would silently skip B and its tool permissions
/// would never be refreshed when new tools ship.
pub fn migrate_installed_agents(home: &Path, config: &mut crate::user_config::UserConfig) {
    let additions = detect_missing_installed_agents(home, &config.installed_agents);
    if additions.is_empty() {
        return;
    }
    config.installed_agents.extend(additions);
    config.save();
}

/// Whether the registered agent `id` is still on this machine: its harness
/// is detected, or tokensave's config is still written into it.
///
/// An agent that is neither has nothing to refresh: reinstalling it either
/// fails (OMP without an `omp` binary) or recreates config for a harness the
/// user does not have (#1094). Unknown ids count as present, so this never
/// decides about an id it cannot interpret.
pub fn installed_agent_is_present(home: &Path, id: &str) -> bool {
    get_integration(id).map_or(true, |ag| ag.is_detected(home) || ag.has_tokensave(home))
}

/// Where an integration stands on this machine, as `doctor` reports it
/// (#1116).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationPresence {
    /// Registered in `installed_agents`, or tokensave's MCP entry is in the
    /// agent's configuration. Checked in full; failures are real issues.
    Installed,
    /// Neither registered nor carrying an MCP entry, yet TokenSave-owned
    /// content remains (a rules block, a hook, an unreadable config): a
    /// partial install or an incomplete removal. Checked in full.
    Leftover,
    /// Nothing TokenSave-owned found: never installed, or cleanly removed.
    /// Not applicable, so not counted. `detected` says whether the agent
    /// itself appears to be on this machine.
    Absent { detected: bool },
}

/// Classify `agent` for `doctor` (#1116). Read-only: the leftover check is
/// the same inventory `tokensave uninstall --dry-run` prints.
pub fn integration_presence(
    agent: &dyn AgentIntegration,
    home: &Path,
    installed_agents: &[String],
) -> IntegrationPresence {
    doctor_presence(agent, home, installed_agents, false)
}

pub(crate) fn doctor_presence(
    agent: &dyn AgentIntegration,
    home: &Path,
    installed_agents: &[String],
    read_only: bool,
) -> IntegrationPresence {
    let id = agent.id();
    let registered = installed_agents.iter().any(|known| known == id);
    let omp = id == "omp";
    let configured = ((!read_only || !omp) && agent.has_tokensave(home))
        || (omp && super::omp::has_recorded_integration(home));
    if registered || configured {
        return IntegrationPresence::Installed;
    }
    let ctx = super::InstallContext {
        home: home.to_path_buf(),
        tokensave_bin: String::new(),
        tool_permissions: Vec::new(),
        scope: super::InstallScope::Global,
        force_permission_style: false,
    };
    let mut plan = super::uninstall::UninstallPlan::for_scope(&ctx.scope);
    plan.plan_agent(agent, &ctx);
    if plan.has_owned_content() {
        IntegrationPresence::Leftover
    } else {
        IntegrationPresence::Absent {
            detected: if read_only && omp {
                super::omp::is_detected_without_probe(home)
            } else {
                agent.is_detected(home)
            },
        }
    }
}

/// Drop every registered agent that [`installed_agent_is_present`] reports
/// as gone, returning the dropped ids in registry order.
///
/// The interactive installer only asks about detected agents, so a stale
/// entry (left by an earlier install, or by a harness the user removed) was
/// never offered for removal and stayed in `installed_agents` forever, making
/// every upgrade resync try, and fail, to refresh it (#1094). Does not save;
/// the caller persists `config`.
pub fn prune_absent_installed_agents(
    home: &Path,
    config: &mut crate::user_config::UserConfig,
) -> Vec<String> {
    let (kept, dropped): (Vec<String>, Vec<String>) = config
        .installed_agents
        .drain(..)
        .partition(|id| installed_agent_is_present(home, id));
    config.installed_agents = kept;
    dropped
}

/// The note printed when stale registrations are dropped, naming the
/// command that registers an agent again (#1094).
pub fn dropped_agents_note(dropped: &[String]) -> String {
    let reinstall = dropped
        .iter()
        .map(|id| format!("tokensave install --agent {id}"))
        .collect::<Vec<_>>()
        .join(" / ");
    format!(
        "\x1b[33mnote:\x1b[0m stopped tracking {}: not installed on this machine.\n  \
         Run \x1b[1m{reinstall}\x1b[0m to register it again.",
        dropped.join(", ")
    )
}

/// Interactively pick which agents to install/uninstall.
///
/// - 0 detected agents → returns an error.
/// - 1 detected and not already installed → returns it directly (no prompt).
/// - Otherwise → asks a Y/n question for each detected agent.
///
/// Returns `(to_install, to_uninstall)`.
pub fn pick_integrations_interactive(
    home: &Path,
    installed: &[String],
) -> crate::errors::Result<(Vec<String>, Vec<String>)> {
    let detected: Vec<Box<dyn AgentIntegration>> = all_integrations()
        .into_iter()
        .filter(|ag| ag.is_detected(home))
        .collect();

    if detected.is_empty() {
        return Err(TokenSaveError::Config {
            message: "No supported agents detected on this system".to_string(),
        });
    }

    // Fast path: exactly one detected agent and it isn't installed yet.
    if detected.len() == 1 && !installed.contains(&detected[0].id().to_string()) {
        let id = detected[0].id().to_string();
        return Ok((vec![id], vec![]));
    }

    let mut to_install = Vec::new();
    let mut to_uninstall = Vec::new();

    for ag in &detected {
        let id = ag.id().to_string();
        let already = installed.contains(&id);
        if already {
            eprint!("Keep tokensave for {}? [Y/n] ", ag.name());
        } else {
            eprint!("Install tokensave for {}? [Y/n] ", ag.name());
        }

        let mut input = String::new();
        std::io::stdin()
            .read_line(&mut input)
            .map_err(|e| TokenSaveError::Config {
                message: format!("failed to read input: {e}"),
            })?;
        let answer = input.trim().to_lowercase();
        let yes = answer.is_empty() || answer == "y" || answer == "yes";

        if yes && !already {
            to_install.push(id);
        } else if !yes && already {
            to_uninstall.push(id);
        }
    }

    Ok((to_install, to_uninstall))
}

/// What [`uninstall_agents`] did for one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentUninstallOutcome {
    /// The agent's tokensave configuration was removed (or was already gone).
    Removed,
    /// A project-scoped uninstall was asked for an agent that has no
    /// project-scoped config, so nothing was done.
    NoLocalConfig,
    /// The id is not a known agent.
    Unknown,
    /// The agent's uninstall returned an error.
    Failed(String),
}

/// Runs each agent's own `uninstall` under `scope`, in order.
///
/// This compatibility API only touches what each integration's
/// `uninstall` removes: tokensave's MCP entries, approvals, hooks and rules
/// files, never the rest of a shared agent config. It does not change the
/// `installed_agents` registry; the caller decides that.
pub fn uninstall_agents(
    home: &Path,
    ids: &[String],
    scope: &crate::agents::traits::InstallScope,
) -> Vec<(String, AgentUninstallOutcome)> {
    let local = matches!(scope, crate::agents::traits::InstallScope::Local { .. });
    ids.iter()
        .map(|id| {
            let outcome = match get_integration(id) {
                Err(_) => AgentUninstallOutcome::Unknown,
                Ok(ag) if local && !ag.supports_local() => AgentUninstallOutcome::NoLocalConfig,
                Ok(ag) => {
                    let ctx = crate::agents::traits::InstallContext {
                        home: home.to_path_buf(),
                        tokensave_bin: String::new(),
                        tool_permissions: crate::agents::expected_tool_perms(),
                        scope: scope.clone(),
                        force_permission_style: false,
                    };
                    match ag.uninstall(&ctx) {
                        Ok(()) => AgentUninstallOutcome::Removed,
                        Err(e) => AgentUninstallOutcome::Failed(e.to_string()),
                    }
                }
            };
            (id.clone(), outcome)
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod migrate_tests {
    use super::*;
    use std::fs;

    /// Writes a minimal `~/.claude.json` so `ClaudeIntegration::has_tokensave`
    /// returns true for the given fake home.
    fn install_claude_marker(home: &Path) {
        let claude_json = home.join(".claude.json");
        fs::write(
            &claude_json,
            r#"{"mcpServers":{"tokensave":{"command":"tokensave","args":["serve"]}}}"#,
        )
        .unwrap();
    }

    /// Regression test for the bug where `tokensave reinstall` skipped Claude
    /// when another agent (e.g. copilot) was already in `installed_agents`.
    /// `migrate_installed_agents` previously returned early as soon as the
    /// list was non-empty, so Claude never got tracked and its tool perms
    /// never refreshed.
    #[test]
    fn detects_claude_when_another_agent_already_tracked() {
        let dir = tempfile::tempdir().unwrap();
        install_claude_marker(dir.path());

        let current = vec!["copilot".to_string()];
        let additions = detect_missing_installed_agents(dir.path(), &current);

        assert!(
            additions.iter().any(|id| id == "claude"),
            "claude must be detected even when copilot is already in the list, got {additions:?}"
        );
    }

    /// #1094: a stale registration for a harness that is not on the machine
    /// is pruned; a present agent (Claude with its config) and an unknown id
    /// are kept. Cursor stands in for OMP here because its detection depends
    /// only on `home`, while OMP's also asks a real `omp` binary.
    #[test]
    fn prune_drops_only_agents_absent_from_the_machine() {
        let dir = tempfile::tempdir().unwrap();
        install_claude_marker(dir.path());
        let mut config = {
            let mut config = crate::user_config::UserConfig::default();
            config.installed_agents = vec![
                "claude".to_string(),
                "cursor".to_string(),
                "not-an-agent".to_string(),
            ];
            config
        };

        let dropped = prune_absent_installed_agents(dir.path(), &mut config);

        assert_eq!(dropped, vec!["cursor".to_string()]);
        assert_eq!(config.installed_agents, vec!["claude", "not-an-agent"]);
    }

    /// The note names the agent and the command that registers it again.
    #[test]
    fn dropped_note_is_actionable() {
        let note = dropped_agents_note(&["omp".to_string()]);
        assert!(note.contains("stopped tracking omp"), "{note}");
        assert!(note.contains("tokensave install --agent omp"), "{note}");
    }

    #[test]
    fn detects_claude_when_list_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        install_claude_marker(dir.path());

        let additions = detect_missing_installed_agents(dir.path(), &[]);

        assert!(additions.iter().any(|id| id == "claude"));
    }

    #[test]
    fn no_additions_when_claude_already_tracked() {
        let dir = tempfile::tempdir().unwrap();
        install_claude_marker(dir.path());

        let current = vec!["claude".to_string()];
        let additions = detect_missing_installed_agents(dir.path(), &current);

        assert!(
            !additions.contains(&"claude".to_string()),
            "claude is already tracked; must not be re-added, got {additions:?}"
        );
    }

    #[test]
    fn empty_home_yields_no_additions() {
        let dir = tempfile::tempdir().unwrap();
        let additions = detect_missing_installed_agents(dir.path(), &[]);
        assert!(
            additions.is_empty(),
            "no agent files in home → no additions, got {additions:?}"
        );
    }
}
