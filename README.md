[![MCP Toplist](https://mcptoplist.com/badge/io.github.aovestdipaperino%2Ftokensave.svg)](https://mcptoplist.com/server/io.github.aovestdipaperino%2Ftokensave)

<p align="center">
  <img src="src/resources/logo-beta.png" alt="TokenSave Beta" width="300">
</p>

<h3 align="center">Semantic Code Intelligence for AI Coding Agents</h3>

<p align="center"><strong>Fewer tokens &bull; Fewer tool calls &bull; 100% local</strong></p>

<p align="center">
  <a href="https://github.com/tokensave-dev/tokensave/stargazers"><img src="https://img.shields.io/github/stars/tokensave-dev/tokensave?logo=github&color=brightgreen" alt="GitHub stars"></a>
  <a href="https://crates.io/crates/tokensave"><img src="https://img.shields.io/crates/v/tokensave.svg" alt="crates.io"></a>
  <a href="https://opensource.org/licenses/MIT"><img src="https://img.shields.io/badge/License-MIT-yellow.svg" alt="License: MIT"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.70+-orange.svg" alt="Rust"></a>
  <a href="https://ai.enzolombardi.net/"><img src="https://img.shields.io/badge/built%20with-AI-D97757?style=flat-square&labelColor=101010&logo=anthropic&logoColor=white" alt="Built with AI — part of Enzo Lombardi's AI portfolio"></a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/macOS-supported-blue.svg" alt="macOS">
  <img src="https://img.shields.io/badge/Linux-supported-blue.svg" alt="Linux">
  <img src="https://img.shields.io/badge/Windows-supported-blue.svg" alt="Windows">
  <a href="https://hypercommit.com/tokensave"><img src="https://img.shields.io/badge/Hypercommit-DB2475" alt="Hypercommit"></a>
  <!-- Listing badge only. Deliberately not wrapped in a link: the badge's own
       href points at a monetization page on the marketplace's side (#406). -->
  <img src="https://getlulu.dev/api/mcps/badge/tokensave" alt="Listed in the Lulu MCP marketplace">
</p>

---

## Why tokensave?

AI coding agents waste tokens exploring codebases. Every grep, glob, and file read costs money. On complex tasks, agents spawn multiple Explore sub-agents that scan hundreds of files just to build context.

**tokensave gives agents a pre-indexed semantic knowledge graph.** Instead of scanning files, the agent queries the graph and gets instant, structured answers -- the right symbols, their relationships, and source code, in one call.

### How It Works

```mermaid
flowchart TB
    subgraph agent["AI Coding Agent (Claude Code, Codex, Gemini, Cursor, ...)"]
        task["Implement user authentication"]
        first["Sub-agent"]
        second["Sub-agent"]
        task --> first
        task --> second
        first --- second
    end

    subgraph server["tokensave MCP Server"]
        search["Search: auth"]
        callers["Callers: login()"]
        context["Context for task"]
        db[("libSQL Graph DB<br/>Instant lookups<br/>FTS5 search")]
        search --> db
        callers --> db
        context --> db
    end

    first --> search
    first --> callers
    second --> context
```

**Without tokensave:** Agents use `grep`, `glob`, and `Read` to scan files -- many API calls, high token usage.

**With tokensave:** Agents query the graph via MCP tools -- instant results, local processing, fewer tokens.

---

## Key Features

| | | |
|---|---|---|
| **Smart Context Building** | **Semantic Search** | **Impact Analysis** |
| One tool call returns everything the agent needs -- entry points, related symbols, and code snippets. | Find code by meaning, not just text. Search for "authentication" and find `login`, `validateToken`, `AuthService`. | Know exactly what breaks before you change it. Trace callers, callees, and the full impact radius of any symbol. |
| **80+ MCP Tools** | **50+ Languages** | **12+ Agent Integrations** |
| From call graph traversal to dead code detection, atomic edit primitives, code-health metrics, test mapping, and complexity analysis. | Rust, Go, Java, Python, TypeScript, C, C++, Swift, Svelte, Astro, and 48 more including WGSL/HLSL/Metal shaders, CUDA/HIP, and Markdown. Three tiers (lite/medium/full) control binary size. | Claude Code, Codex CLI, Gemini CLI, Qwen Code, Kiro, Cursor, OpenCode, Copilot, Cline, Roo Code, Zed, Antigravity, Kilo CLI, Kimi CLI, Mistral Vibe, Grok Build, Factory Droid, OMP, Pi, Plank. |
| **Multi-Branch Indexing (opt-in)** | **100% Local** | **Always Fresh** |
| Optional per-branch databases. Cross-branch diff and search without switching your checkout. | No data leaves your machine. No API keys. No external services. Everything runs on a local libSQL database. | On-demand staleness check on every MCP call (30 s cooldown) plus catch-up sync when the server connects. Multi-agent work is expected to use git worktrees — each agent gets its own checkout and the index diverges are merged by git, not by a file watcher. |
| **Subprocess-Isolated Extraction** | **Code-Health Analytics** | **Atomic Edit Primitives** |
| A native crash in any tree-sitter grammar (abort, segfault, anything) kills only the worker; the pool respawns it and sync continues. Sync never dies on a malformed file. | Composite health score (0-10000), Gini inequality, file-DAG depth, design-structure matrix, risk-weighted test gaps, and session deltas. | Edit files without regex or shell-quoting hazards: unique-anchor `str_replace`, atomic multi-replace, AST-rewrite, anchored insert. Auto re-indexes after writes. |

---

## Quick Start

### 1. Install

This is the `beta` branch. Beta builds are not published to Homebrew, Scoop, crates.io or the releases page, so `brew install`, `cargo install tokensave` and the prebuilt binaries install the latest stable release instead. Build the beta from source with the Rust toolchain:

```bash
cargo install --git https://github.com/aovestdipaperino/tokensave.git --branch beta --locked --force
```

Or clone the branch and build it yourself (the repository's pinned Rust toolchain is picked up automatically):

```bash
git clone --branch beta --single-branch https://github.com/aovestdipaperino/tokensave.git tokensave-beta
cd tokensave-beta
cargo build --release --locked
```

The binary is `target/release/tokensave` (`tokensave.exe` on Windows); put it on your `PATH`.

The beta includes database schema migrations that trigger a full reindex on first use, so try it on a disposable checkout first. Builds with isolated storage require a fresh beta initialization under `.tokensave/beta/`; see the [database compatibility guide](docs/DATABASE-COMPATIBILITY.md) before transitioning existing indexes. To go back to stable, reinstall with one of the commands on the [`master` README](https://github.com/aovestdipaperino/tokensave#1-install).

<details>
<summary>Installation alternatives and language tiers</summary>

The default Cargo build includes all supported languages. For a smaller beta build:

```bash
BETA=https://github.com/aovestdipaperino/tokensave.git
cargo install --git $BETA --branch beta --locked --force --no-default-features --features medium
cargo install --git $BETA --branch beta --locked --force --no-default-features    # lite (smallest binary)
```

No prebuilt beta archives are published. Prebuilt binaries on the [releases page](https://github.com/aovestdipaperino/tokensave/releases/latest) are stable releases only.

</details>

### 2. Configure your agent

Run the setup command to auto-detect your installed agents:

```bash
tokensave install
```

To choose an agent, use `--agent` (for example, `codex`, `claude`, or `cursor`):

```bash
tokensave install --agent codex
```

Setup registers the MCP server and the agent's integration for Claude Code,
Codex CLI, Gemini CLI, Cursor, Copilot, Kiro, Pi, Zed, and
[more than a dozen other agents](docs/guide/AGENT-INTEGRATIONS.md#configuring-your-agent).
It also offers global Git hooks to keep initialized projects up to date. You can
safely run setup again after upgrading. See
[Agent Integrations](docs/guide/AGENT-INTEGRATIONS.md) for project-local installs,
several agents at once, and what setup writes for each agent.

### 3. Index your project

```bash
cd /path/to/your/project
tokensave init
```

This creates a `.tokensave/` directory with the knowledge graph database. A
repository you create with `git init` is initialized automatically on its first
commit or agent session (`auto_init`, on by default). After that,
`tokensave sync` updates the index incrementally, and a connected agent keeps it fresh automatically. Commands work
from any subdirectory of the project. See
[Indexing and Freshness](docs/guide/INDEXING.md) for details.

---

## Documentation

The full documentation lives in [`docs/guide/`](docs/guide/README.md) and is
mirrored to the [GitHub Wiki](https://github.com/aovestdipaperino/tokensave/wiki).

| Topic | What it covers |
|---|---|
| [Installation and Upgrades](docs/guide/INSTALLATION.md) | Language tiers, self-upgrade and channels, versioning, building from source |
| [Agent Integrations](docs/guide/AGENT-INTEGRATIONS.md) | Supported agents, project-local setup, what install writes |
| [Indexing and Freshness](docs/guide/INDEXING.md) | Project discovery, index freshness, crash-resilient sync, custom extensions |
| [MCP Tools](docs/guide/MCP-TOOLS.md) | The 80+ tools by category, cross-project queries, MCP resources |
| [Multi-Branch Indexing](docs/guide/MULTI-BRANCH.md) | Per-branch graphs, automatic tracking, branch quality regressions |
| [Token Tracking and Cost](docs/guide/TOKEN-TRACKING.md) | Savings ledger, cost reports, live monitor, memory diagnostics |
| [Performance Profiling](docs/PROFILING.md) | Opt-in latency attribution for database operations, MCP tool phases and indexing |
| [CLI Reference](docs/guide/CLI-REFERENCE.md) | Every command at a glance |
| [Supported Languages](docs/guide/LANGUAGES.md) | 50+ languages and their feature tiers |
| [Network Calls and Privacy](docs/guide/PRIVACY.md) | What leaves your machine and how to opt out |
| [Troubleshooting](docs/guide/TROUBLESHOOTING.md) | `tokensave doctor` and common problems |
| [Benchmarks](docs/guide/BENCHMARKS.md) | Retrieval-savings and performance benchmarks |
| [Comparisons](docs/guide/COMPARISONS.md) | tokensave compared with CodeGraph and alternatives |

The long-form [User Guide](docs/USER-GUIDE.md) walks through everyday use in more
depth. To contribute, see [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Origin

This project is a Rust port of the original [CodeGraph](https://github.com/colbymchenry/codegraph) TypeScript implementation by [@colbymchenry](https://github.com/colbymchenry). The port maintains the same architecture and MCP tool interface while leveraging Rust for performance and native tree-sitter bindings.

---

## Building

To build from source, see
[Building from source](docs/guide/INSTALLATION.md#building-from-source) and
[CONTRIBUTING.md](CONTRIBUTING.md).

## Star History

<!-- Chart is rendered in CI by .github/workflows/star-history.yml (the hosted
     star-history.com embed broke with GitHub's 2026-06-30 stargazers API
     restriction). The chart images use the upstream master branch. -->
<!-- star-history:start -->
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/tokensave-dev/tokensave/star-history-assets/assets/star-history/star-history-dark.svg">
  <img alt="Star history" src="https://raw.githubusercontent.com/tokensave-dev/tokensave/star-history-assets/assets/star-history/star-history-light.svg">
</picture>
<!-- star-history:end -->

## Sponsors

<table>
  <tr>
    <td width="64" align="center" valign="middle">
      <img src="src/resources/signpath-logo.svg" alt="SignPath" width="40">
    </td>
    <td valign="middle">
      Free code signing on Windows provided by <a href="https://signpath.io">SignPath.io</a>, certificate by <a href="https://signpath.org">SignPath Foundation</a>
    </td>
  </tr>
</table>

## License

MIT License -- see [LICENSE](LICENSE) for details.

**[tokensave.dev](https://tokensave.dev)**
