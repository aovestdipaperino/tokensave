# Antigravity MCP validation

[Issue #1284](https://github.com/tokensave-dev/tokensave-cli/issues/1284) tracks whether Antigravity exposes and invokes TokenSave's semantic tools during normal code exploration.

## Status on master

| Change | Status | Validation and scope |
| --- | --- | --- |
| [#1264](https://github.com/tokensave-dev/tokensave-cli/pull/1264), for [#1261](https://github.com/tokensave-dev/tokensave-cli/issues/1261) | Merged into `master` at `7cc56afc` | Installer tests cover unified global and workspace registration and legacy global migration. The original CLI report pins Windows 11 and `agy` 1.5.21. |
| [#1275](https://github.com/tokensave-dev/tokensave-cli/pull/1275), for [#1262](https://github.com/tokensave-dev/tokensave-cli/issues/1262) | Merged into `master` at `e64bceb4` | Integration tests cover managed rules, hook installation and camelCase `PreToolUse` requests. The Windows-only test exercises the installed hook through `cmd.exe`. |
| #1284 validation | This change | With TokenSave 7.18.1 on Linux x86-64, the direct stdio probe passed with clean and upgraded installs at both scopes. The upgrade controls used a legacy global entry and an existing workspace entry. The probe rejected a disabled registration and a fixture with missing call edges. Native host and model runs are pending. |

[Issue #1274](https://github.com/tokensave-dev/tokensave-cli/issues/1274) tracks persistent permissions separately. Record any permission prompt or denial in this validation using the host's normal approval policy.

## Prepare the fixture on Windows

Use an initialized Antigravity test profile and a fresh workspace for each case. Install or build the TokenSave revision under test. Run the following in PowerShell from the TokenSave checkout with `tokensave`, Git, and Python 3.8 or newer on `PATH`.

```powershell
$validation = Join-Path (Join-Path (Get-Location) 'scripts') 'antigravity-mcp'
$workspace = Join-Path ([System.IO.Path]::GetTempPath()) ("tokensave-agy-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $workspace
Copy-Item (Join-Path $validation 'orders.py') $workspace
Set-Location $workspace
git init
tokensave --version --verbose
tokensave init --cpu-usage low
```

For each host (CLI and IDE), run both scopes and both install histories. Start each clean case with no TokenSave entry in either scope. For an upgrade, capture the prior installed TokenSave version and configuration location, then install the candidate over the existing integration at the same scope. For the global migration case, use a prior install with the legacy registration from #1261. Keep the other scope free of a TokenSave entry so it can’t mask failed discovery. Restart the host or open a fresh session after the installation.

| Scope | Install command | MCP config used by the probe |
| --- | --- | --- |
| Global | `tokensave install --agent antigravity --git-hook no` | `~/.gemini/config/mcp_config.json` |
| Workspace | `tokensave install --local --agent antigravity --git-hook no` | `<workspace>/.agents/mcp_config.json` |

Use `tokensave doctor --agent antigravity --read-only` for static configuration checks. For the direct control, point the probe at the generated config from the table. The probe launches the configured command from the fixture directory, completes MCP initialization, checks that `tools/list` advertises `tokensave_callees`, and verifies that `tools/call` returns the two expected direct edges.

```powershell
# Workspace case. For global, set $mcpConfig to the global path from the table.
$mcpConfig = Join-Path (Join-Path $workspace '.agents') 'mcp_config.json'
python (Join-Path $validation 'probe.py') $workspace $mcpConfig
```

Run the probe only on a trusted test installation. It prints protocol milestones and fixture checks. Its exit status is nonzero if any check fails.

## Observe the real host

1. In the CLI, start `agy` from the fixture directory and open `/mcp`. In the IDE, open the fixture workspace and use **MCP Servers** → **Manage MCP Servers**. Record whether the server connects and which tool names the host exposes. Compare the host tool names with the direct probe, allowing for host-added prefixes. [Antigravity MCP documentation](https://antigravity.google/docs/ide-mcp)
2. Where the host supports viewing server stderr, set `TOKENSAVE_LOG` to `debug` in the fixture server's MCP `env` and reload the server. Look for successful `request_finish` events for `initialize` and `tools/list`. Pair `tool_start` with `request_finish` using the server process and request IDs.
3. In a fresh conversation, prompt **Which functions does `total_for_order` call directly? Give the file and explain the role of each call.** The expected functions are `subtotal_for` and `add_service_fee`, in `orders.py`. Record the host's visible tool events and approval decisions. Treat a correct answer without a corresponding successful semantic MCP call as insufficient evidence of invocation.
4. In a separate conversation, explicitly request the exposed TokenSave callee tool for `total_for_order`. Check the returned edges and record the actual invocation. Run this explicit control after the ordinary prompt so it cannot prime that conversation.

If the host UI omits protocol logs or tool names, mark those observations unavailable and record the evidence the host does expose. A direct probe result supports the TokenSave command and graph checks. A host trace from the ordinary prompt is needed to verify model invocation.

| Observed symptom | Check |
| --- | --- |
| No server in the host | Check active scope, workspace trust, reload, and whether the same config passes the direct probe. |
| Server found, handshake or list fails | Compare the host connection logs with the probe's `initialize` and `tools/list` results. Check the executable and working directory used by the host. |
| Server lists the tool, host hides or denies it | Check host tool filters and approval or policy events. |
| Explicit call works, ordinary prompt does not use a semantic tool | Record the model and observed behavior, then check whether Antigravity loaded the managed steering rules. A single ordinary prompt establishes only what happened in that run. |
| Host invokes a tool, but it errors or returns missing edges | Look for tool-level errors, confirm the served project is the fixture, and compare the indexed fixture result from the direct probe. |

## Record the Windows results

Record Windows build and architecture, Antigravity surface and version (from `agy --version` or IDE About), model identifier as displayed by the host, TokenSave version and commit, scope, and install history for every run. When sharing evidence, retain the protocol method, registered tool name, outcome, and sanitized correlation labels. Remove config contents, environment values, account identifiers, absolute paths and raw prompts, arguments, or responses from traces.

| Host | Clean global | Upgraded global | Clean workspace | Upgraded workspace |
| --- | --- | --- | --- | --- |
| Windows CLI | Pending | Pending | Pending | Pending |
| Windows IDE | Pending | Pending | Pending | Pending |
