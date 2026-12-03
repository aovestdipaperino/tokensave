# Release smoke tests

Create a stable Git tag that matches the version in Cargo.toml, then create a draft GitHub release for that tag. In Actions, dispatch **Release** with the tag and `publish_draft` enabled. The workflow pins the tag's commit, installs its packed crate on Windows, Linux and macOS, then builds and tests the native release executables. Use this workflow to publish the draft; promoting it manually bypasses the release gates.

**Gate on draft assets and standalone upgrades** downloads the uploaded `SHA256SUMS` and all five native archives from the draft. Each platform must have exactly one checksum entry and the downloaded archive must match it. On each platform the gate runs the actual previous stable executable in an isolated installation against a loopback HTTPS fixture using GitHub's stable discovery and release metadata paths. The fixture serves the real staged archives and checksum manifests, with separate cases for missing checksums, missing checksum entries, missing assets and corrupted archives. Failures must preserve the old executable. On Windows ARM64, the ARM64 archive is verified and the native executable is tested by the signed-archive smoke job; the upgrade test runs the x86-64 standalone path under emulation because shipped Windows updaters request that archive on both architectures.

By default the upgrade baseline is the current public stable release. If it is not installable, set `previous_stable_tag` to the last installable stable tag (for example, `v7.17.3` if `v7.18.0` still lacks `SHA256SUMS`). The override is still verified against its public archives and checksum manifest; it does not skip upgrade testing.

**Verify stable discovery and public downloads** runs after promotion without release credentials. It checks that GitHub's `/releases/latest` points to the candidate, cross-checks the assets against `/releases/tags/<tag>`, and verifies all five archives again through their public download URLs. Crates.io, Homebrew and Scoop publication in the normal draft flow wait for this check. If it fails, inspect the platform's job log, verify the public release's asset listing and `latest` status, and correct the release; the failed check does not undo GitHub publication automatically.

Run **Packaged release smoke** on a candidate branch for preflight without publishing. The **Release** workflow with a blank tag also runs the packaging gate and native builds without uploading release assets. To recover Windows assets for an existing public release that supports the smoke suite, dispatch **Release** with its tag and leave `publish_draft` off.

To publish a tagged stable crate while Windows signing is pending, dispatch **Release** with the tag and `crate_only` enabled. The packaged smoke matrix still gates crates.io publication. Run the normal draft publication separately when signing is available. The release-drift check can report the missing public GitHub release in the interim.

The packaged smoke matrix fails when Cargo attributes a warning to the TokenSave crate or its manifest. For a tagged run whose version is already on crates.io, such as draft publication after a `crate_only` run or Windows asset recovery, the warnings are reported as annotations instead: that source can no longer change, and later warning fixes ship in the next version. Build-only candidate runs without a tag always keep the strict gate.

If a stable release was published before `SHA256SUMS` was uploaded, dispatch **Release** with its tag and set `recover_checksums_from_run` to the original Release workflow run ID. Leave `publish_draft` and `crate_only` off. The recovery job compares the retained CI checksum for every uploaded native archive with its GitHub asset digest before uploading the missing manifest. It does not overwrite an existing manifest, build missing archives, or publish to other channels. If any original checksum artifact has expired or does not match, recovery fails without uploading a manifest; publish a complete, verified release through the normal draft workflow instead.

Run the archive verifier's regression tests with `python3 -B -m unittest discover -s scripts/release-smoke`. Run the packaged smoke tests locally from the source checkout with Python 3.12 or newer and the pinned Rust toolchain.

```sh
python3 -B scripts/release-smoke/install-package.py --source .
python3 -B scripts/release-smoke/smoke.py /absolute/path/to/tokensave
python3 -B scripts/release-smoke/install-package.py --registry-version 7.17.2
```

The first command packages a clean checkout, extracts the crate and installs from its contents. The second tests an existing binary, such as a source build or an extracted release archive. The third installs an already published version with Cargo's locked dependencies. Use `--lite` on the package installer for local iteration. The release gate tests default features.

The smoke runner uses temporary homes, Cargo state and Git repositories with spaces in their paths. It checks version output, initialization, repeated initialization with recovery instructions, sync before and after changes, symbol lookup, database verification, local Git hooks, and repeatable Cursor installation and uninstall with unrelated configuration present. `TOKENSAVE_USER_CONFIG_DIR` points machine config and lock files at the disposable home even when the OS resolves the profile directory independently of the environment.

Failed commands print the platform, arguments and output. Packaged and signed archive smoke jobs retain their smoke logs on failure. The crates.io smoke job runs only after publication and reports registry or installation failures separately from the draft gate. The staged and public gates address [#1250](https://github.com/aovestdipaperino/tokensave/issues/1250); recovery of the already-published `v7.18.0` is tracked separately in [#1249](https://github.com/aovestdipaperino/tokensave/issues/1249).
