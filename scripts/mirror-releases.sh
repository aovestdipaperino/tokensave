#!/usr/bin/env bash
# Mirror stable GitHub releases (binary archives + SHA256SUMS) from SRC to DST.
#
# Installed tokensave 7.0.0-7.18.1 binaries query
# api.github.com/repos/aovestdipaperino/tokensave/releases/latest and download
# their own version's archive from there to self-verify. While this repository
# occupies that name, it must carry every stable release with identical tag,
# asset names and bytes, and mark the same release as latest as SRC does.
#
# Env: SRC (default tokensave-dev/tokensave-cli), DST (required),
#      ONLY_TAG (mirror one tag), DRY_RUN=1 (print the plan only).
set -euo pipefail

SRC="${SRC:-tokensave-dev/tokensave-cli}"
DST="${DST:?set DST=owner/repo}"
DRY_RUN="${DRY_RUN:-0}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

run() { if [ "$DRY_RUN" = 1 ]; then echo "  DRY: $*"; else "$@"; fi; }

ASSET_FILTER='.assets[] | select((.name | startswith("tokensave-v")) or .name == "SHA256SUMS")
  | [.name, (.size | tostring), (.digest // "-")] | @tsv'

latest="$(gh api "repos/$SRC/releases/latest" --jq .tag_name)"
echo "source latest: $latest"

if [ -n "${ONLY_TAG:-}" ]; then
  printf '%s\n' "$ONLY_TAG" > "$work/tags"
else
  # Latest first, so `releases/latest` answers as early as possible.
  { echo "$latest"
    gh api --paginate "repos/$SRC/releases?per_page=100" \
      --jq '.[] | select((.prerelease | not) and (.draft | not)) | .tag_name'
  } | awk '!seen[$0]++' > "$work/tags"
fi

while read -r tag; do
  gh api "repos/$SRC/releases/tags/$tag" > "$work/src.json"
  if [ "$(jq -r '.prerelease or .draft' "$work/src.json")" = true ]; then
    echo "$tag: prerelease or draft in source, skipped"; continue
  fi
  jq -r "$ASSET_FILTER" "$work/src.json" > "$work/src.tsv"
  if [ ! -s "$work/src.tsv" ]; then echo "$tag: no binary assets, skipped"; continue; fi

  if gh api "repos/$DST/releases/tags/$tag" > "$work/dst.json" 2>/dev/null; then
    jq -r "$ASSET_FILTER" "$work/dst.json" > "$work/dst.tsv"
  else
    echo "$tag: creating release"
    { echo "Mirror of https://github.com/$SRC/releases/tag/$tag"; echo
      jq -r '.body // ""' "$work/src.json"; } > "$work/notes.md"
    latest_flag="--latest=false"; [ "$tag" = "$latest" ] && latest_flag="--latest"
    run gh release create "$tag" -R "$DST" --target main \
      --title "$(jq -r '.name // .tag_name' "$work/src.json")" \
      --notes-file "$work/notes.md" "$latest_flag"
    : > "$work/dst.tsv"
  fi

  while IFS=$'\t' read -r name size digest; do
    # Same name and size, and same digest when both sides report one (assets
    # uploaded before GitHub added digests have none).
    if awk -F'\t' -v n="$name" -v s="$size" -v d="$digest" \
        '$1 == n && $2 == s && (d == "-" || $3 == "-" || $3 == d) { found = 1 } END { exit !found }' \
        "$work/dst.tsv"; then continue; fi
    echo "$tag: syncing $name"
    run gh release download "$tag" -R "$SRC" -p "$name" -D "$work/dl" --clobber
    run gh release upload "$tag" -R "$DST" "$work/dl/$name" --clobber
    rm -f "$work/dl/$name"
  done < "$work/src.tsv"
done < "$work/tags"

if [ -z "${ONLY_TAG:-}" ] || [ "$ONLY_TAG" = "$latest" ]; then
  run gh release edit "$latest" -R "$DST" --latest
fi
echo "done"
