# aovestdipaperino/tokensave (signing relay and release mirror)

tokensave now lives at **[tokensave-dev/tokensave-cli](https://github.com/tokensave-dev/tokensave-cli)**. Report issues and send pull requests there.

This repository has two jobs.

**Signing relay.** The SignPath Foundation project that signs `tokensave.exe` is bound to this repository name and can't be re-pointed at the new one. `sign.yml` builds `tokensave.exe` from a tokensave-cli release tag, submits it to SignPath (project `tokensave`, policy `release-signing`, using the artifact configuration in `.signpath/`), and uploads the signed Windows zips, plus a merged `SHA256SUMS`, back to that tokensave-cli release.

```sh
gh workflow run sign.yml -R aovestdipaperino/tokensave -f tag=v7.19.1
```

**Release mirror.** Installed tokensave 7.0.0 to 7.18.1 binaries look for updates at `aovestdipaperino/tokensave`. GitHub stopped redirecting that name to tokensave-cli as soon as this repository was created. `mirror.yml` copies every stable release (archives and `SHA256SUMS`, with identical names and bytes) here every hour, and marks the same release as latest, so those installs keep updating. **Don't delete this repository:** the redirect won't come back, and 7.x installs would lose their update path.

Required settings: secret `SIGNPATH_API_TOKEN`, variable `SIGNPATH_ORGANIZATION_ID`, and secret `TOKENSAVE_CLI_TOKEN` (a fine-grained token with Contents read/write on tokensave-dev/tokensave-cli).
