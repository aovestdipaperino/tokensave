# TokenSave Core integration

[TokenSave Core](https://github.com/tokensave-dev/tokensave-core) owns code
extraction, reference resolution, database and graph queries, context, sync,
watch scoping, and grep annotation. This repository owns the CLI, MCP
transport, agent integrations, hooks, accounting, upgrades, telemetry and
packaging.

```mermaid
flowchart LR
    CLI["CLI and MCP"] --> Facade["TokenSave library paths"]
    Facade --> Core["tokensave-core"]
    Core --> Index["Project index"]
```

## Compatibility

The CLI library re-exports engine modules under their existing paths.
The binary registers its CLI version with `host::set_version` and installs the
profile sharing hook before it calls engine code. The core library has its
own release version and uses the CLI's registered version for persisted state.
Compatibility checks still use the schema version and application ID.

`core_delegation_test` checks the re-exported type identities, persisted
host version and CLI-to-core search parity. CLI and MCP integration tests
exercise the usual entry points. Engine regressions belong in core.

## Build and release

`Cargo.toml` pins the core registry version exactly and forwards the language
features and build tiers. Cargo resolves the dependency from crates.io in
checkout builds, CI and packaged installations. Core owns the vendored
grammars and compiles them in its build script. The CLI keeps the workspace's
vendored libSQL patch in `vendor/libsql`.

Publish an updated core release before changing the CLI pin. Update
`Cargo.toml` and `Cargo.lock` together, then verify the full, lite and medium
builds and run packaged release smoke before publishing the CLI.

## Migration status

The engine prototype and API landed in
[Core PR #3](https://github.com/tokensave-dev/tokensave-core/pull/3).
Core 0.1.0 includes the port of the C#/.NET 11 fixes from
[CLI PR #1311](https://github.com/tokensave-dev/tokensave-cli/pull/1311).
Core 0.1.2 adds the `upgrade_prerelease` user setting read by `tokensave upgrade`
(#1319) and orders prerelease versions by semver precedence.
Core 0.1.3 ([Core PR #13](https://github.com/tokensave-dev/tokensave-core/pull/13))
stops repeating the file path in qualified names and stores C# `record struct`
declarations as structs (#1310).
The CLI integration is tracked in
[issue #1312](https://github.com/tokensave-dev/tokensave-cli/issues/1312).
