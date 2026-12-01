#!/usr/bin/env python3
"""Stage and verify one platform's uploaded TokenSave release assets."""

import argparse
import hashlib
from http.client import HTTPException
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import urlsplit
from urllib.request import HTTPRedirectHandler, Request, build_opener


# Native distributions from the build matrix in .github/workflows/release.yml.
ARCHIVE_EXTENSIONS = {
    "aarch64-macos": "tar.gz",
    "x86_64-linux": "tar.gz",
    "aarch64-linux": "tar.gz",
    "x86_64-windows": "zip",
    "aarch64-windows": "zip",
}
CHECKSUM_NAME = "SHA256SUMS"
STABLE_TAG = re.compile(r"v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
REPOSITORY = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9_.-]+")
SHA256_HEX = re.compile(r"[A-Fa-f0-9]{64}")
GITHUB_HOST = "github.com"
GITHUB_API = f"https://api.{GITHUB_HOST}"
GH_TOKEN = "GH_TOKEN"
GH_METADATA_FIELDS = "tagName,isDraft,isPrerelease,assets"

# A native archive is currently tens of MiB, and the manifest lists just a
# handful of entries. Leave room for growth without unbounded downloads.
MAX_ARCHIVE_BYTES = 256 * 1024 * 1024
MAX_CHECKSUM_BYTES = 64 * 1024
MAX_METADATA_BYTES = 2 * 1024 * 1024
CHUNK_BYTES = 64 * 1024
IO_TIMEOUT_SECONDS = 30
TRANSFER_TIMEOUT_SECONDS = 180


class ValidationError(Exception):
    """Release metadata, asset download or verification failed."""


def archive_name(tag, platform):
    return f"tokensave-{tag}-{platform}.{ARCHIVE_EXTENSIONS[platform]}"


def require_https(url):
    parts = urlsplit(url) if isinstance(url, str) else None
    if not parts or parts.scheme != "https" or not parts.hostname or parts.username is not None:
        raise ValidationError("expected an HTTPS download URL without credentials")


class HttpsRedirects(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        require_https(newurl)
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch_public(url, target, limit, label, accept):
    """Copy an anonymous HTTPS response with a byte cap and deadlines."""
    deadline = time.monotonic() + TRANSFER_TIMEOUT_SECONDS
    try:
        require_https(url)
        request = Request(url, headers={"User-Agent": "tokensave-release-smoke", "Accept": accept})
        with build_opener(HttpsRedirects()).open(request, timeout=IO_TIMEOUT_SECONDS) as response:
            size = 0
            while True:
                if time.monotonic() >= deadline:
                    raise ValidationError(f"transfer exceeded {TRANSFER_TIMEOUT_SECONDS}s")
                chunk = response.read1(min(CHUNK_BYTES, limit - size + 1))
                if not chunk:
                    return
                size += len(chunk)
                if size > limit:
                    raise ValidationError(f"response exceeds {limit} bytes")
                target.write(chunk)
    except HTTPError as exc:
        exc.close()
        raise ValidationError(f"{label}: HTTP {exc.code}") from exc
    except (OSError, HTTPException, ValueError, ValidationError) as exc:
        raise ValidationError(f"{label}: {exc}") from exc


def run_gh(args, label, timeout):
    try:
        result = subprocess.run(
            ["gh", *args], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            check=True, timeout=timeout,
        )
    except subprocess.TimeoutExpired as exc:
        raise ValidationError(f"{label}: gh timed out after {timeout}s") from exc
    except subprocess.CalledProcessError as exc:
        raise ValidationError(f"{label}: gh exited with status {exc.returncode}") from exc
    except OSError as exc:
        raise ValidationError(f"{label}: could not run gh: {exc}") from exc
    return result.stdout


def release_metadata(repo, tag, draft, previous):
    if draft:
        label = "draft release metadata"
        if not os.environ.get(GH_TOKEN):
            raise ValidationError(f"{label}: {GH_TOKEN} is required")
        # gh release view resolves drafts by their pending tag, unlike REST by tag.
        raw = run_gh(
            ["release", "view", tag, "--repo", f"{GITHUB_HOST}/{repo}",
             "--json", GH_METADATA_FIELDS],
            label, IO_TIMEOUT_SECONDS,
        )
        tag_key, draft_key, prerelease_key = "tagName", "isDraft", "isPrerelease"
    else:
        endpoint = f"tags/{tag}" if previous else "latest"
        label = f"public releases/{endpoint} metadata"
        buffer = io.BytesIO()
        fetch_public(
            f"{GITHUB_API}/repos/{repo}/releases/{endpoint}", buffer,
            MAX_METADATA_BYTES, label, "application/vnd.github+json",
        )
        raw = buffer.getvalue()
        tag_key, draft_key, prerelease_key = "tag_name", "draft", "prerelease"

    if len(raw) > MAX_METADATA_BYTES:
        raise ValidationError(f"{label}: response exceeds {MAX_METADATA_BYTES} bytes")
    try:
        release = json.loads(raw)
    except (ValueError, RecursionError) as exc:
        raise ValidationError(f"{label}: invalid JSON: {exc}") from exc
    if not isinstance(release, dict):
        raise ValidationError(f"{label}: expected a JSON object")
    if release.get(tag_key) != tag:
        raise ValidationError(f"{label}: expected tag {tag}, got {release.get(tag_key)!r}")
    if release.get(prerelease_key) is not False:
        raise ValidationError(f"{label}: expected a non-prerelease")
    if release.get(draft_key) is not draft:
        expected = "a draft" if draft else "a published release"
        raise ValidationError(f"{label}: expected {expected}")
    if not draft and not (isinstance(release.get("published_at"), str) and release["published_at"]):
        raise ValidationError(f"{label}: missing publication timestamp")
    assets = release.get("assets")
    if not isinstance(assets, list) or not all(isinstance(asset, dict) for asset in assets):
        raise ValidationError(f"{label}: expected an asset list")
    return assets


def select_asset(assets, name, limit):
    matches = [asset for asset in assets if asset.get("name") == name]
    if len(matches) != 1:
        raise ValidationError(f"{name}: expected one exact asset, found {len(matches)}")
    asset = matches[0]
    if asset.get("state") != "uploaded":
        raise ValidationError(f"{name}: asset is not uploaded (state {asset.get('state')!r})")
    size = asset.get("size")
    if type(size) is not int or not 0 < size <= limit:
        raise ValidationError(f"{name}: expected an asset size from 1 to {limit} bytes, got {size!r}")
    return asset


def stage_asset(repo, tag, draft, asset, target):
    name = asset["name"]
    try:
        if draft:
            run_gh(
                ["release", "download", tag, "--repo", f"{GITHUB_HOST}/{repo}",
                 "--pattern", name, "--dir", str(target.parent)],
                name, TRANSFER_TIMEOUT_SECONDS,
            )
        else:
            with target.open("xb") as output:
                fetch_public(asset.get("browser_download_url"), output, asset["size"],
                             name, "application/octet-stream")
        size = target.stat().st_size
    except OSError as exc:
        raise ValidationError(f"{name}: could not stage asset: {exc}") from exc
    if size != asset["size"]:
        raise ValidationError(f"{name}: downloaded {size} bytes, expected {asset['size']}")


def read_manifest(manifest):
    with manifest.open("rb") as source:
        raw = source.read(MAX_CHECKSUM_BYTES + 1)
    if len(raw) > MAX_CHECKSUM_BYTES:
        raise ValidationError(f"{CHECKSUM_NAME}: exceeds {MAX_CHECKSUM_BYTES} bytes")
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise ValidationError(f"{CHECKSUM_NAME}: expected UTF-8") from exc


def checksum_entry(listing, name):
    """Return the expected hash and one-based line number of the unique record."""
    filename_reference = re.compile(rf"(?<![\w./\\-]){re.escape(name)}(?![\w./\\-])")
    match = None
    for line_number, line in enumerate(listing.split("\n"), 1):
        # Find references anywhere in the record, so a malformed duplicate
        # (e.g. missing its hash or with extra fields) cannot go unnoticed.
        if not filename_reference.search(line):
            continue
        fields = re.split(r"\s", line, maxsplit=1)
        if (len(fields) != 2 or not SHA256_HEX.fullmatch(fields[0])
                or fields[1].lstrip(" ").removeprefix("*").strip() != name):
            raise ValidationError(f"{name}: malformed {CHECKSUM_NAME} entry on line {line_number}")
        if match is not None:
            raise ValidationError(f"{name}: duplicate {CHECKSUM_NAME} entry on line {line_number}")
        match = fields[0].lower(), line_number
    if match is None:
        raise ValidationError(f"{name}: missing checksum entry in {CHECKSUM_NAME}")
    return match


def expected_checksum(manifest, name):
    return checksum_entry(read_manifest(manifest), name)[0]


def stage_verified_assets(repo, tag, platform, out, *, draft=False, previous=False):
    archive = archive_name(tag, platform)
    assets = release_metadata(repo, tag, draft, previous)
    checksum_asset = select_asset(assets, CHECKSUM_NAME, MAX_CHECKSUM_BYTES)
    archive_asset = select_asset(assets, archive, MAX_ARCHIVE_BYTES)
    if not draft and not previous:
        # The updater discovers the version via /latest but gets download URLs
        # from /tags/<tag>. Exercise both anonymous endpoints after promotion.
        tagged_assets = release_metadata(repo, tag, False, True)
        for advertised, limit in ((checksum_asset, MAX_CHECKSUM_BYTES),
                                  (archive_asset, MAX_ARCHIVE_BYTES)):
            name = advertised["name"]
            tagged = select_asset(tagged_assets, name, limit)
            if any(advertised.get(key) != tagged.get(key) for key in ("size", "browser_download_url")):
                raise ValidationError(f"{name}: /latest and /tags/{tag} disagree on the public asset")

    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".release-assets-", dir=out) as directory:
        stage = Path(directory)
        manifest, binary = stage / CHECKSUM_NAME, stage / archive
        stage_asset(repo, tag, draft, checksum_asset, manifest)
        expected = expected_checksum(manifest, archive)
        stage_asset(repo, tag, draft, archive_asset, binary)
        digest = hashlib.sha256()
        with binary.open("rb") as source:
            for chunk in iter(lambda: source.read(CHUNK_BYTES), b""):
                digest.update(chunk)
        actual = digest.hexdigest()
        if actual != expected:
            raise ValidationError(f"{archive}: SHA-256 mismatch: expected {expected}, got {actual}")
        for path in (manifest, binary):
            path.replace(out / path.name)
    return archive


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, help="GitHub OWNER/REPO")
    parser.add_argument("--tag", required=True, help="Stable tag (vX.Y.Z)")
    parser.add_argument("--platform", required=True, choices=ARCHIVE_EXTENSIONS)
    parser.add_argument("--out", required=True, type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--draft", action="store_true", help=f"Authenticate a draft with {GH_TOKEN}")
    mode.add_argument("--previous", action="store_true", help="Use a public tag instead of latest")
    args = parser.parse_args(argv)
    if not REPOSITORY.fullmatch(args.repo) or args.repo.split("/")[1] in (".", ".."):
        parser.error("--repo must be GitHub OWNER/REPO")
    if not STABLE_TAG.fullmatch(args.tag):
        parser.error("--tag must be a stable vX.Y.Z tag")

    context = f"[{args.platform}] {args.tag}"
    try:
        archive = stage_verified_assets(
            args.repo, args.tag, args.platform, args.out, draft=args.draft, previous=args.previous,
        )
    except (OSError, ValidationError) as exc:
        print(f"{context}: {exc}", file=sys.stderr)
        return 1
    print(f"{context}: verified {archive} against {CHECKSUM_NAME}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
