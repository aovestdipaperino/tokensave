# Contributing to tokensave

Thanks for your interest in contributing! This guide covers everything you need to get started.

## Getting Started

```bash
git clone https://github.com/tokensave-dev/tokensave-cli.git
cd tokensave
cargo build --locked
cargo test --workspace --locked
```

Requires **Rust 1.95.0+** (edition 2021). The CI and release toolchain is pinned to **1.100.1**.

## Build and Artifact Lifecycle

Standard Cargo commands define the supported workflow:

```bash
cargo build --locked                     # debug development build
cargo test --workspace --locked          # locked workspace tests
cargo build --release --locked           # optimized release build
cargo install --path . --locked          # optimized locked install into ~/.cargo/bin
```

Development commands use the debug profile; installation uses only the
optimized release output. `target/debug` is never an installation input.

`.cargo/config.toml` sets `TOKENSAVE_SKIP_AGENT_MAINTENANCE=1` for every cargo
process, which keeps the test suite from touching your own agent configuration
(#575). Tests spawn the freshly built binary, whose version is ahead of
whatever you last installed, and that is the signal the silent agent resync
watches for. Unset it only if you are deliberately exercising that path, and
not against your real home directory.

### Optional: Blaze for local builds and tests

On Linux and macOS, `scripts/dev-build` runs a Cargo command with
[Blaze](https://github.com/indexable-inc/blaze) when Blaze is installed and
usable, and with Cargo otherwise:

```bash
scripts/dev-build test --workspace --locked          # Blaze if available, else Cargo
scripts/dev-build --cargo test --workspace --locked  # always Cargo
```

Blaze is optional and local only: nothing requires it, CI and releases never
use it, and Windows always uses Cargo. When Blaze fails a build or test, the
script runs the same command with Cargo and reports Cargo's result. Before you
open a pull request, run the plain `cargo` commands above; they remain the
authoritative check. Setup, the selection rules, the cases that need Cargo and
local measurements are in
[docs/BLAZE-EVALUATION.md](docs/BLAZE-EVALUATION.md).

## Project Structure

```
src/
  extraction/    Language-specific extractors (tree-sitter based)
  db/            Database layer (libSQL)
  graph/         Knowledge graph queries and traversal
  mcp/           MCP server (tools + handlers)
  context/       Context builder for AI-ready output
  resolution/    Cross-file reference resolution
  sync.rs        Incremental sync engine
  main.rs        CLI entry point
tests/           Integration tests (one per module/language)
tests/fixtures/  Sample source files for extraction tests
vendor/          Vendored tree-sitter grammars
docs/            Design docs and guides
```

## Feature Flags

tokensave supports more than 50 languages via feature flags (see the README for the full table):

| Feature | Languages |
|---------|-----------|
| `lite` (default subset) | Rust, Go, Java, Scala, TypeScript/JS, Python, C, C++, Kotlin, C#, Swift, Svelte, Astro, Vue |
| `medium` | +Dart, Pascal, PHP, Ruby (including ERB and Slim templates), Bash, Protobuf, PowerShell, Nix, VB.NET |
| `full` (default) | +ActionScript, Lua, Zig, Obj-C, Perl, Batch, Fortran, COBOL, the BASIC family, Dockerfile, shader languages (GLSL/WGSL/HLSL/Metal), CUDA/HIP, Markdown, R, SQL, Julia, Haskell, OCaml, Clojure, Erlang, Elixir, F#, F*, Quint, TOML, Lean |

Build with fewer languages for faster compile times during development:

```bash
cargo build --locked --no-default-features --features lite
cargo test --locked --no-default-features --features lite
```

## Making Changes

1. **Fork and branch** from `master` for stable changes, `beta` for experimental features.
2. **Write tests.** Every extraction change should have a corresponding test in `tests/`. Follow the existing pattern: create a fixture in `tests/fixtures/` and assert on extracted nodes/edges.
3. **Run the full test suite** before submitting:
   ```bash
   cargo test --workspace --locked
   ```
4. **Format your code** with the standard Rust toolchain:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets --locked
   ```
5. **Follow the [Rust coding style](#rust-coding-style).**

## Rust Coding Style

On `master`, Rust code follows
[Google's Rust Style Guide](https://google.github.io/styleguide/rustguide.html).
[AGENTS.md](AGENTS.md#rust-style-guide-master-only) defines the scope, the
precedence and TokenSave's documented exceptions. TokenSave's own rules take
precedence; for example, library code must not use `unwrap()` or `expect()`.
This applies to `master` only; `beta` has not adopted the guide.
The repository-wide audit and cleanup remain follow-up work tracked by #845;
this documentation change does not establish compliance of existing code.

### Enforced by tooling

These checks are the enforceable baseline. Run them with the pinned toolchain
before opening a PR:

- `cargo fmt --all -- --check`: standard formatting with the default
  `max_width = 100`. This is a formatting target, not a guarantee that every
  line is at most 100 columns. CI blocks on this check.
- `cargo clippy --workspace --all-targets --locked`: the crate lints configured
  in `src/lib.rs` (`clippy::all` denied, `clippy::pedantic` warned,
  `unwrap_used`/`expect_used` denied). These cover several guide rules,
  including `borrowed_box` and `ptr_arg` (accept `&T`, `&[T]` and `&str`),
  `new_without_default`, `len_without_is_empty`, `should_implement_trait` and
  `wrong_self_convention`. CI runs Clippy as non-blocking, so check its output
  locally and do not introduce new warnings.

### Requires manual review

Tooling does not fully enforce these rules, so authors and reviewers check
them on every changed Rust file:

- **Imports:** no new glob imports beyond the guide's permitted cases; one
  module per `use` statement; call free functions through their module
  (`mem::take(...)`); import types and use them unqualified unless the names
  are ambiguous; prefer function-local imports for traits that are used once.
- **Modules:** name files after their primary item; keep non-leaf modules
  limited to declarations, re-exports and a small amount of glue code.
- **Ownership:** borrow rather than `.clone()` when it is practical; avoid
  `Rc`/`Arc` unless sharing across owners, tasks or threads requires it.
- **APIs:** prefer an enum over an unclear `bool` parameter; prefer named
  fields over tuples beyond very local use; use newtypes for values that are
  easily confused; implement standard traits instead of custom equivalents;
  derive rather than hand-implement when possible.
- **Naming:** `new`/`try_new`/`from_*` constructors; `as_`/`to_`/`into_`
  conversions; `foo`/`foo_mut`/`set_foo`/`take_foo` accessors; an `Ext` suffix
  for extension traits; descriptive lifetimes; no project-specific
  abbreviations.
- **Implementation:** pattern matching instead of check-then-unwrap; explicit
  types where inference hides meaning (`.into()`, `.parse()`, long iterator
  chains); a `for` loop instead of complex combinator chains or `for_each`; no
  combinator chains in `for` headers; `format!`/`write!` instead of chained
  `+` concatenation; context strings on non-obvious `assert!`s.
- **Docs and unsafe:** `///` docs on public items that say something the code
  does not; `//!` for module docs; no `unsafe` unless safe code cannot do it,
  and then a `// SAFETY:` comment and a stated justification.
- **Macros:** prefer functions, types and traits to macros; prefer
  `macro_rules!` to procedural macros.
- **Literals:** no new magic numbers or repeated meaningful strings; name them
  in the right constants module, or justify the inline value (see
  [Named Constants](#named-constants)). Include build scripts, tests and
  generated-asset paths.

### Exceptions and cleanup

Document any deviation that is not already listed in AGENTS.md where it
occurs (`#[allow(lint, reason = "...")]` or a comment), and call it out in the
PR description. Keep style-only cleanup of existing code behavior-preserving
and in its own PRs, separate from functional changes.

## Filesystem Path Construction

Contributors and AI coding agents MUST follow the convention established in
[PR #738](https://github.com/tokensave-dev/tokensave-cli/pull/738) when constructing
filesystem paths in production code and tests:

- Use `Path`/`PathBuf` APIs and one component per `join` or `push` call for
  hard-coded relative paths: `home.join(".pi").join("agent")`, rather than
  `home.join(".pi/agent")`. Do not embed `/` or `\` separators in these components
  or assemble filesystem paths with string concatenation or formatting.
- Keep externally supplied paths intact and preserve their existing resolution
  semantics. This rule does not require splitting user input or changing roots,
  prefixes, `.` or `..` components.
- String joins such as `segments.join("/")`, URLs, import specifiers, and formats
  that explicitly require portable `/` separators are outside this rule.
- A test fixture may retain embedded separators when the path syntax itself is
  what it tests (for example, `a/b/c/../c/tokensave`). Explain the exception in a
  nearby comment so it is distinguishable from ordinary path construction.

Separate component calls let Rust insert the OS-native separator, avoiding mixed
separators in Windows paths and displayed output. Review new and modified path
construction against this rule; do not mechanically rewrite string operations
or intentional path-syntax fixtures.

## Named Constants

Contributors and AI coding agents MUST name meaningful values in new and
modified code (#1069). [AGENTS.md](AGENTS.md#named-constants-and-single-sources-of-truth)
holds the full rule; in short:

- Give limits, widths, timeouts, sizes, file and directory names,
  environment-variable keys, protocol identifiers, defaults and build-artifact
  names descriptive `const` names, defined once and reused or derived where
  values must stay synchronized.
- Keep them in compact, domain-grouped `constants.rs` modules next to their
  owner, with the narrowest visibility that works; do not create a catch-all
  constants file.
- Compile-time macros (`env!`, `include_str!`, `concat!`) need literals. Keep
  them, point to the authoritative definition in a comment, and cover the
  pairing with a test.
- Build-script values live in `build/constants.rs`, included by `build.rs`
  with `#[path]` because build scripts cannot import crate modules.
- Plain `0`/`1` and one-off values without domain meaning may stay inline.

## Memory and Resource Management

These requirements apply to contributors and AI coding agents. **MUST** and
**MUST NOT** are mandatory; **SHOULD** indicates a recommendation whose omission
should be explained in the PR. Apply them to indexing, synchronization, repeated
MCP requests, and long-running server workloads, including error paths.

### Memory management

- Changes MUST NOT introduce known memory leaks or unbounded memory growth.
- Caches, queues, buffers, and collections MUST have growth limits appropriate
  to their workload and a defined eviction, draining, or release lifecycle.
  Document input-proportional storage and its scope rather than imposing an
  arbitrary fixed cap on all workloads.
- Code MUST avoid unnecessary allocations, cloning, and prolonged retention of
  large objects. Release processed batches and temporary graph data when their
  consumers finish.
- Shared ownership through `Arc` and `Rc` MUST avoid strong-reference cycles and
  unintended retention; use `Weak` or explicit ownership boundaries where needed.
- Resources MUST be released during normal operation, errors, cancellation, and
  shutdown. Intentionally retained process-lifetime data MUST have a documented
  bound and rationale; this does not permit new known leaks.

### CPU efficiency

- Code MUST NOT introduce busy-wait loops or uncontrolled polling. Necessary
  polling MUST have a justified interval or backoff and a termination condition.
- Changes MUST avoid unnecessary filesystem scans, database queries, and repeated
  computations. Preserve existing scope filters and automatic-sync bounds.
- Parallel work MUST use bounded concurrency and appropriate backpressure;
  limiting workers alone is insufficient if queued work can grow without bound.
- Background operations MUST terminate when no longer required, including when
  their owning request or server ends.
- Code SHOULD favor incremental processing and bounded batches, and MUST avoid
  unnecessary lock contention, including holding locks across unrelated I/O.

### Resource lifecycle

- File handles, database connections and transactions, subprocesses, threads,
  and asynchronous tasks MUST have explicit owners and cleanup paths. Use Rust
  ownership and RAII where appropriate.
- Code MUST prevent orphaned background tasks and unintended resource retention.
  Dropping a task or subprocess handle alone MUST NOT be assumed to stop its work;
  arrange cancellation and joining or reaping as appropriate.
- Error, cancellation, and shutdown paths MUST release resources correctly.
  Cleanup that needs asynchronous work MUST have an explicit completion path
  rather than relying solely on `Drop`.

### Regression prevention

- Resource-sensitive changes MUST evaluate potential memory and CPU regressions
  and record the workload, checks, results, and limitations in the PR.
- Validation SHOULD exercise repeated execution and representative long-running
  workloads, including idle periods and cancellation or shutdown where relevant.
- Memory checks SHOULD confirm stabilization after warm-up for a fixed workload,
  allowing for bounded caches and allocator retention. Compare equivalent inputs
  and concurrency; a single RSS sample cannot establish the absence of a leak.
- Intentional, significant increases in resource consumption MUST be documented
  with their rationale and expected scaling.
- Contributors and agents MUST NOT claim code is leak-free without supporting
  evidence, and MUST qualify conclusions by the paths and workloads checked.

Use the existing [memory diagnostics](docs/guide/TOKEN-TRACKING.md#memory-diagnostics) for sampled
RSS and phase attribution, the [automatic-sync and server lifecycle guide](docs/USER-GUIDE.md#how-the-mcp-server-refreshes-the-index)
for operational constraints, and [query optimization notes](docs/QUERY-OPTIMIZATIONS.md)
for existing database strategies. These describe specific mechanisms; the policy
above governs new development. Existing test artifact and process-global-state
requirements remain in [Test layout](#test-layout).

### Resource review checklist

For resource-sensitive changes, contributors and AI coding agents MUST review:

- [ ] Growth bounds, scaling with input, and release or eviction points are defined.
- [ ] Ownership, shared references, and cleanup cover success, errors, cancellation,
      and shutdown, including background work and subprocesses.
- [ ] Scans, queries, polling, concurrency, queues, and lock scope avoid unnecessary
      work and provide backpressure where needed.
- [ ] Memory and CPU regression risks, validation evidence, and untested paths are
      recorded; repeated and long-running checks are considered.
- [ ] Significant resource increases are justified and claims match the evidence.

Changes that involve `unsafe` code, native dependencies, platform APIs,
concurrency, filesystem state or callbacks also need a soundness review. It
covers panic and unwind safety, trait implementations that do not keep their
promises, and process-wide OS state such as environment variables, signals,
mapped files and `process::exit`. The checks are listed in
[AGENTS.md](AGENTS.md#rust-memory-safety-and-soundness-review), and the current
`unsafe` inventory and findings are in
[docs/MEMORY-SAFETY-AUDIT.md](docs/MEMORY-SAFETY-AUDIT.md).

## Adding a New Language Extractor

See [Adding or upgrading a language extractor](docs/guide/LANGUAGES.md#adding-or-upgrading-a-language-extractor)
for the full walkthrough (including grammar loading paths, graph mapping, and
the boundary between syntactic extraction and semantic resolution). In short:

1. Add a tree-sitter grammar dependency (or vendor it under `vendor/` and add it to `VENDORED_GRAMMARS` in `build/constants.rs`).
2. Create `src/extraction/{lang}_extractor.rs` implementing the `LanguageExtractor` trait.
3. Register it in `LanguageRegistry` with a feature flag (e.g., `lang-{name}`).
4. Add a fixture file `tests/fixtures/sample.{ext}` (if needed) and a test file `tests/{lang}_extraction_test.rs`, then declare it as `mod {lang}_extraction_test;` in `tests/integration.rs` (test files are not auto-discovered; see [Test layout](#test-layout)).
5. Update the feature flag tables in `Cargo.toml` and [Supported Languages](docs/guide/LANGUAGES.md).

## Running Specific Tests

```bash
# All tests for a specific language (a module of the shared integration binary)
cargo test --locked --test integration rust_extraction_test::

# A single test by name
cargo test --locked test_find_stale_files

# Only sync-related tests
cargo test --locked sync

# Faster local loop: only the lite tier (language tests for the
# other tiers are compiled out). CI runs the full set and also this lite run.
cargo test-lite
```

### What CI runs

The optional direct-parser ASan audit checks native instrumentation and exercises
all linked grammars against fixtures and bounded malformed inputs. See
[the runner guide](scripts/grammar-asan/README.md) for Linux prerequisites,
commands, retained evidence and limits. It complements the extraction-path
harness proposed in [PR #1005](https://github.com/tokensave-dev/tokensave-cli/pull/1005)
and adds no CI workflow.

CI (`.github/workflows/ci.yml`) runs each job only when a file that job depends on changed. A change limited to documentation, `scripts/` or `assets/` starts no Rust build. Format runs for `.rs` changes, MSRV for library and Cargo changes, and the test matrix and feature tiers for anything a build or test reads, including `tests/fixtures/`. If your change makes a build or test read a file that the filters in the `changes` job do not cover, add it to the matching filters. The `CI OK` job reports the combined result. A manual run (`workflow_dispatch`) executes every job.

### Dependency advisories

The `Security advisories` workflow (`.github/workflows/advisories.yml`) checks `Cargo.lock` against the [RustSec advisory database](https://rustsec.org/) with `cargo audit`. It runs daily on `master` and `beta`, and on pushes and pull requests that change `Cargo.lock`, `Cargo.toml` or `.cargo/audit.toml`. Vulnerabilities, unsound crates and yanked crates fail it; unmaintained crates are reported as warnings. It is not part of `CI OK`, because a newly published advisory must not block unrelated pull requests.

When your change adds or upgrades a dependency, run the check locally from the repository root and report new findings in the pull request:

```bash
cargo install cargo-audit --locked
cargo audit
```

Prefer upgrading an affected dependency to ignoring its advisory. To ignore one, add its ID to `ignore` in `.cargo/audit.toml` with a comment that names the affected crate and version, explains why tokensave is not affected or why no fix can be adopted yet, and links the issue that tracks removing the entry.
The `Python comparison benchmark` job runs `python3 -B -m unittest discover -s benchmarks/tests -v` on Linux with Python 3.12. Run the same command locally on a POSIX system; it needs neither repository downloads nor installed benchmark tools.

### Test layout

All `tests/*.rs` files are modules of one test binary, `tests/integration.rs`, because every test binary statically links all tree-sitter grammars and SQLite: 180 separate binaries took hundreds of gigabytes of `target/`. `Cargo.toml` sets `autotests = false`, so a new test file must be declared as a `mod` in `tests/integration.rs`, and helpers are shared through `crate::common`.

Tests in the shared binary run concurrently with every other test file, so a test must not mutate process-global state: environment variables (`std::env::set_var`), the current directory, or the `tokensave::cancel` flag. Such a file gets its own `[[test]]` target in `Cargo.toml` instead, next to the existing isolated ones. A test that re-runs its own binary with `--exact` must pass the module-qualified name from `common::qualified_test_name(module_path!(), "...")`.

### Analysis-result stability tests

Run the small metamorphic fixtures with:

```bash
cargo test --locked --test integration analysis_stability_test::
```

`tests/common/stability.rs` captures production `TokenSave` queries, rather than
reimplementing analyzers. The Rust and Python fixtures exercise blank lines,
consistent indentation changes, ordinary comment insertion/removal, CRLF, and
moving independent function declarations within a file. Rust also covers a
controlled rename (including updated call references), independent function
insertion, repeated full indexing, no-op syncs, and bounded concurrent readers.
Every transformed fixture is compared with a fresh full index, then restored
where applicable. Existing `incremental_resolution_test` retains the broader
incremental-versus-full-resolution edit-sequence coverage.

There are four distinct comparison contracts:

- **Exact output:** repeated node reads without writes retain every field;
  sorting by ID only accounts for unspecified query ordering.
- **Normalized findings:** compare sorted vectors of dead-code entities,
  file-cycle components, coupling counts, and structural complexity metrics.
  Vectors retain duplicates. Temporary roots, timestamps, source coordinates,
  and raw IDs are outside this projection. Function signatures retain their
  contents with whitespace runs collapsed; rename cases explicitly map the
  renamed declaration signatures to their original signatures.
- **Semantic graph:** compare every stored relationship by semantic endpoints,
  edge kind, and resolver provenance. Source line numbers are excluded;
  relationship multiplicity is preserved.
- **Finding correspondence:** `(relative path, kind, qualified name)` identifies
  an entity. A controlled rename supplies an explicit mapping back to the old
  entity. Unchanged inputs additionally require identical raw IDs; line edits
  may change line-derived IDs without introducing new semantic findings.

Structural complexity includes all stored branch, loop, early-exit, nesting,
unsafe, unchecked-call, assertion, cognitive and Halstead counts. The composite
complexity ranking includes physical line span, so its score and order are
intentionally outside formatting equivalence. Coupling preserves both fan-in
and fan-out counts. External compiler diagnostics and their severity are not
captured by these fixtures; no diagnostic severity or confidence field is
silently discarded. Resolver provenance is retained.

To add coverage, create a small valid fixture with nonempty baseline assertions,
apply a language-safe transformation, call `sync`, and compare the snapshot with
both its baseline and a new `Project` containing the transformed source. Include
a negative control for any newly captured analyzer. `assert_equivalent` reports
an analyzer, fixture/transformation, and complete before/after rows on failure;
`assert_same_identities` reports raw identity correspondence separately. Avoid
fuzzy matching, set/subset comparisons that hide duplicates, process-global
configuration, and timing-based synchronization. `Project` owns its temporary
directory and closes the database before cleanup, including on test failure.

The cases are deterministic and bounded; no property-testing dependency or
random seed is needed. This first version does not promise arbitrary file-move,
overload, class/member, suppression-directive, documentation-comment, or
cross-language equivalence. Python indentation changes preserve nesting; only
independent definitions are reordered. Concurrent reads do not test simultaneous
writers or establish a public output-order guarantee. Repeated small full
indexes exercise the production parallel extraction path, without timing
assertions or a large repository stress test.

## Documentation

User documentation lives in [`docs/guide/`](docs/guide/README.md) and is published
to the [GitHub Wiki](https://github.com/tokensave-dev/tokensave/wiki). The
guide is the single source: the wiki is generated from it by
`.github/workflows/wiki.yml` on every push to `master` that changes it, and any
edit made directly in the wiki is overwritten.

- **Keep `README.md` short.** It holds what tokensave is, the installation guide,
  the quick start, and links into the guide. Put details in the guide page for
  that topic, or add a page if no existing page fits.
- **Update the docs with the code.** A change that adds, removes, or changes a
  command, flag, MCP tool, configuration field, environment variable, supported
  agent, or language updates the affected guide pages (and `README.md`, if it is
  mentioned there) in the same pull request.
- **One place per fact.** Explain each topic on one guide page and link to it
  from other pages instead of copying it. The installation commands are the one
  intended duplicate: every method in `README.md` must appear unchanged in
  [`docs/guide/INSTALLATION.md`](docs/guide/INSTALLATION.md), which also holds
  the less common ones (such as installing from upstream `master`).
- **Linking.** Link to other guide pages with relative links such as
  `[MCP Tools](MCP-TOOLS.md#tools-by-category)`, and to other repository files
  with relative paths. Keep each page's single `# Title`: the wiki names the
  page after it.
- **New pages.** Use an uppercase, hyphenated file name (`NEW-TOPIC.md`) and add
  it to the `wiki-sidebar` list in [`docs/guide/README.md`](docs/guide/README.md)
  and to the table in `README.md`.
- **Check before submitting.** Run `python3 scripts/wiki/sync_wiki.py check` to
  validate links, anchors, and the sidebar, and
  `python3 scripts/wiki/sync_wiki.py build --out /tmp/tokensave-wiki` to
  preview the generated wiki pages.

Design notes, evaluations, and reports stay in `docs/` outside the guide and are
not published to the wiki.

## Environment Variables

Tokensave-owned environment variables must start with `TOKENSAVE_`. Runtime Rust sources are checked by `tests/env_var_namespace_test.rs`; operating-system, Cargo, Git, and agent-owned variables require an explicit allowlist rationale. Use qualified environment APIs such as `std::env::var` so the policy check can identify accesses. Keep variable names as string literals at their access site unless a shared constant is required, and never print environment-variable values because some carry authentication material.

## Commit Messages

Follow conventional commit style:

```
fix: handle UTF-16 encoded files in sync
feat: add Dart annotation extraction
refactor: simplify reference resolver lookup
```

Keep the first line under 72 characters. Add a body explaining *why* if the change isn't obvious.
When the change implements someone else's issue, add a `Co-authored-by:` trailer for
them as described in [Crediting Issue Authors](#crediting-issue-authors).

## Pull Requests

- Target `master` for bug fixes and stable features.
- Target `beta` for experimental or breaking changes.
- Keep PRs focused — one logical change per PR.
- Include test coverage for new behavior.
- Update `CHANGELOG.md` under an `[Unreleased]` section.
- Credit the people who proposed the change; see [Crediting Issue Authors](#crediting-issue-authors).

## Crediting Issue Authors

Many changes start as an issue: a feature idea, a design, or a bug report with a
reproduction or root-cause analysis. The people who wrote that issue are credited as
co-authors of the pull request that implements it. These rules apply to every
contributor, human or AI agent:

- If a PR implements an idea, design, or fix that someone else proposed or
  substantially specified in an issue, add a `Co-authored-by:` trailer for that
  person to at least one commit in the PR.
- Credit each person who made a substantive contribution: the original proposer and
  anyone whose issue comment shaped the design or the fix. Linking, reacting to, or
  agreeing with the issue is not enough.
- Use the person's GitHub noreply address,
  `Co-authored-by: Name <ID+login@users.noreply.github.com>`, where `ID` comes from
  `gh api users/<login> --jq .id`. Never guess an address or look up a private one.
- Put the trailers in the last block of the commit message, one per person, after
  the body and alongside any other trailers.
- Do not add a trailer when the proposer is already an author of the PR's commits,
  for bots, or when the proposer asks not to be credited.
- Name the credited people in the PR description, for example
  "Co-authored-by trailer for @login, who proposed this in #N".
- When squash-merging, keep the `Co-authored-by:` trailers in the final commit
  message.

## GitHub Issue Lifecycle

These rules apply to every contributor, human or AI agent:

- Create issues for identified bugs and enhancements.
- Never close an issue immediately after creating it.
- Never close an issue simply because an implementation is complete.
- Do not execute `gh issue close` without explicit permission.
- Do not include "Fixes #N" or "Closes #N" in PR descriptions.
- Use "Refs #N" to link pull requests to issues without closing them.
- Track an issue that covers both this repository and
  [tokensave-core](https://github.com/tokensave-dev/tokensave-core) here only:
  the tokensave-cli issue is the single source of truth. Link it from the core
  pull request as `Refs tokensave-dev/tokensave-cli#N` instead of opening a
  duplicate issue in tokensave-core.
- Leave issue closure to the repository maintainer.

## Reporting Issues

Open an issue at https://github.com/tokensave-dev/tokensave-cli/issues with:

- tokensave version (`tokensave --version`)
- OS and architecture
- Steps to reproduce
- Expected vs. actual behavior

## Code of Conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). Be respectful and constructive.

## License

By contributing, you agree that your contributions will be licensed under the [MIT License](LICENSE).
