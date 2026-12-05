# 7.x to 8.0.0 upgrade compatibility

Audit for #1319, recorded on 2026-12-04. It describes how already-installed
7.x binaries discover and install a new release, the release contract that
8.0.0 must keep so they can reach it, and the remaining work. Related: #1312
(core extraction) and #1318 (CLI delegation to `tokensave-core`).

## Evidence and method

- Static review of `src/upgrade.rs`, `src/upgrade/`, `src/cloud.rs` and
  `src/purge/provenance.rs` at every 7.x tag (`git grep` across `v7.0.0` to
  `v7.19.0`).
- Live, anonymous requests to the GitHub REST API and crates.io on
  2026-12-04, as a 7.x binary would make them.
- **Not yet done:** running released 7.x binaries against a real 8.0.0 release
  on Linux, macOS and Windows. No 8.0.0 artifacts exist yet. This report makes
  no claim about an end-to-end run.

## How released 7.x binaries find a new version

| Releases | GitHub endpoint compiled in | crates.io |
| --- | --- | --- |
| 7.0.0 – 7.18.1 | `api.github.com/repos/aovestdipaperino/tokensave/releases/latest` (stable), `.../releases` (prerelease list) | not used for discovery |
| 7.19.0 | `api.github.com/repos/tokensave-dev/tokensave-cli/...` | stable-only fallback and Cargo installs (#1282) |

- **Repository redirect.** The old endpoint answers `301` to
  `api.github.com/repositories/1167551181/...`, and following it returns the
  `tokensave-dev/tokensave-cli` releases with their assets and `SHA256SUMS`
  (checked for `releases/latest` and the release list). The 7.x HTTP client
  (ureq 3.3.0 to 3.4.1) follows up to ten redirects by default; only the OSV
  vulnerability client disables them, not the update path. The redirect persists only while nothing
  is created at `aovestdipaperino/tokensave`. That repository name must
  never be recreated, or every 7.x release up to 7.18.1 loses its update path.
- **Stable only.** Stable 7.x builds query `releases/latest`, which GitHub
  never resolves to a prerelease or draft, and `is_newer_version` never treats
  a prerelease as newer than a stable version. A 7.x stable binary therefore
  cannot install an 8.0.0 release candidate. 7.19.0's crates.io selection
  skips prereleases and yanked versions too.
- **Asset contract.** A 7.x binary downloads
  `tokensave-v<version>-<platform>.<ext>` (`tar.gz`, or `zip` on Windows),
  with platform slugs `aarch64-macos`, `x86_64-macos`, `x86_64-linux`,
  `aarch64-linux` and `x86_64-windows`, and extracts the `tokensave`
  (`tokensave.exe`) binary. Releases since 7.12.1 fail closed without a
  `SHA256SUMS` asset listing that archive.
- **Self-verification.** Before replacing itself, a standalone 7.x binary
  downloads its own release archive and compares bytes. The 7.x release
  assets must remain published; deleting them blocks every later standalone
  upgrade from that version.
- **Managed installs.** Homebrew and Scoop installs, and Cargo installs from
  Git or with custom features, are handed to their installer. They reach
  8.0.0 through the tap, the bucket and `cargo install tokensave`, so those
  must be updated by the 8.0.0 release workflow as for any stable release.

## Requirements for 8.0.0 and later

1. Publish 8.0.0 as a normal (non-prerelease) GitHub release in
   `tokensave-dev/tokensave-cli`, marked latest, with the asset names, archive
   layout and `SHA256SUMS` above.
2. Keep the CLI crate named `tokensave` on crates.io, with `tokensave-core`
   as an exact-version registry dependency (#1312), so `cargo install
   tokensave` and 7.19.0's fallback resolve it without a sibling checkout.
3. Publish release candidates only as GitHub prereleases (never marked
   latest), with `tokensave-beta-v<version>-<platform>.<ext>` archives listed
   in `SHA256SUMS`, and on crates.io only as SemVer prereleases. The release
   workflow builds these for a GitHub prerelease whose tag matches the
   `Cargo.toml` prerelease version, and does not update Homebrew, Scoop or
   release-drift state (#1320, see
   [the release guide](RELEASE-SMOKE.md#release-candidates)).

## Conclusion: transitional 7.x release

A transitional 7.x release is **not required for discovery and installation**:
the existing updaters reach 8.0.0 stable through the redirect and the
unchanged asset contract, and they ignore release candidates. This rests on
the static audit and live API checks above. It must be confirmed with released
binaries against a staged 8.0.0 release before shipping.

Two pre-existing gaps limit specific installs regardless of 8.0.0:

- The 7.18.0 and 7.18.1 releases publish no Windows archives, and 7.17.1
  through 7.18.1 publish no `x86_64-macos` archive. Standalone binaries of
  those versions on those platforms cannot
  verify themselves, so `tokensave upgrade` stops before replacing anything.
  Publishing the missing archives through the Windows recovery path, or
  reinstalling manually, resolves it.
- Releases before 7.12.1 cannot verify `SHA256SUMS`; they still install
  stable releases that publish it.

## Changes in this repository (#1319)

- `cloud::compare_versions` implements SemVer precedence. Prerelease
  identifiers compare numerically (`rc.2 < rc.10`), and a release outranks
  its prereleases. `is_newer_version` keeps its channel rule for passive
  notices but no longer orders `rc.10` below `rc.2`.
- `src/upgrade/selection.rs` chooses between the newest stable release and
  the newest release candidate: stable by default, a candidate only with
  the `upgrade_prerelease` user setting (or `TOKENSAVE_UPGRADE_PRERELEASE`)
  or an interactive yes (default No), stable only and no
  prompt in non-interactive runs, never a downgrade. An RC installation moves
  to the matching stable release. GitHub and crates.io use the same policy;
  a GitHub candidate never falls back to crates.io.
- Reindexing is schema-driven (`cloud::index_needs_rebuild`). Before this
  change `run_version_reindex` in `src/mcp/server.rs` forced a full
  per-project reindex whenever the recorded version was a major version
  behind, so 7.x to 8.0.0 would have reindexed every project on its first MCP
  call even with an unchanged schema. A major bump now reindexes only when
  the schema version changed or no version is recorded;
  `TOKENSAVE-VERSIONING.md` documents the policy change.
- Agent integrations are reinstalled when switching between a release
  candidate and a stable release (`cloud::crosses_minor_or_channel`).
  `agents::resync_installed_agents` previously used `is_newer_minor_version`,
  which never crosses channels, so 7.19.0 to 8.0.0-rc.N and an RC to 8.0.0
  kept the old integration config. The external-upgrade fallback now uses
  SemVer precedence for the same reason.
- Unit tests cover stable only, RC only, both, no update, declined and
  accepted RC, non-interactive default, explicit opt-in, RC to stable,
  rc.2 versus rc.10 and mislabelled releases. The Cargo integration test
  checks that a newer registry prerelease is reported but not installed
  without opt-in.

## Open items

- **RC build pipeline (#1320).** Implemented in the release workflow (see
  requirement 3), but not yet exercised by a real prerelease.
- **End-to-end validation.** Real 7.x binaries upgrading to a staged 8.0.0
  through each distribution method on Linux, macOS and Windows; interrupted
  downloads, corrupt assets and rollback; MCP integrations and representative
  search and context results after the upgrade.
