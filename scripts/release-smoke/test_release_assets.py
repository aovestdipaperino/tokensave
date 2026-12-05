"""Offline tests for the release asset gate."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

import release_assets as gate


REPO = "owner/repo"
TAG = "v7.19.1"
PREVIOUS_TAG = "v7.18.1"
PLATFORM = "x86_64-linux"
ARCHIVE = f"tokensave-{TAG}-{PLATFORM}.tar.gz"
ARCHIVE_BYTES = b"native archive fixture"
HASH = hashlib.sha256(ARCHIVE_BYTES).hexdigest()
MANIFEST = f"{HASH}  {ARCHIVE}\n".encode("utf-8")
API = f"https://api.github.com/repos/{REPO}/releases"
DOWNLOAD = f"https://github.com/{REPO}/releases/download/{TAG}"


def uploaded(name, data):
    return {"name": name, "state": "uploaded", "size": len(data),
            "browser_download_url": f"{DOWNLOAD}/{name}"}


class ReleaseAssetsTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.out = Path(directory.name) / "staged assets"
        self.payloads = {gate.CHECKSUM_NAME: MANIFEST, ARCHIVE: ARCHIVE_BYTES}
        self.metadata = {
            "tag_name": TAG,
            "draft": False,
            "prerelease": False,
            "published_at": "2026-11-27T12:00:00Z",
            "assets": [uploaded(name, data) for name, data in self.payloads.items()],
        }
        self.endpoint = f"{API}/latest"
        self.tag_endpoint = f"{API}/tags/{TAG}"
        self.tag_metadata = self.metadata
        self.requests = []

    def open_public(self, request, *, timeout):
        self.assertEqual(timeout, gate.IO_TIMEOUT_SECONDS)
        self.assertNotIn("Authorization", request.headers)
        self.requests.append(request.full_url)
        if request.full_url in (self.endpoint, self.tag_endpoint):
            self.assertEqual(request.headers["Accept"], "application/vnd.github+json")
            data = self.tag_metadata if request.full_url == self.tag_endpoint else self.metadata
            return io.BytesIO(json.dumps(data).encode())
        for name, data in self.payloads.items():
            if request.full_url == f"{DOWNLOAD}/{name}":
                self.assertEqual(request.headers["Accept"], "application/octet-stream")
                return io.BytesIO(data)
        self.fail(f"unexpected anonymous request: {request.full_url}")

    def public_stage(self, *, previous=False):
        with patch.object(gate, "build_opener", return_value=Mock(open=self.open_public)), \
                patch.object(gate.subprocess, "run", side_effect=AssertionError("unexpected gh")), \
                patch.dict(os.environ, {gate.GH_TOKEN: "must-not-be-used"}):
            return gate.stage_verified_assets(REPO, TAG, PLATFORM, self.out, previous=previous)

    def assert_outputs(self):
        self.assertEqual({path.name for path in self.out.iterdir()}, set(self.payloads))
        for name, data in self.payloads.items():
            self.assertEqual((self.out / name).read_bytes(), data)

    def test_public_latest_and_downloads_are_anonymous(self):
        self.assertEqual(self.public_stage(), ARCHIVE)
        self.assertEqual(self.requests, [self.endpoint, self.tag_endpoint,
                                         f"{DOWNLOAD}/{gate.CHECKSUM_NAME}", f"{DOWNLOAD}/{ARCHIVE}"])
        self.assert_outputs()

    def test_public_rejects_disagreement_between_latest_and_tag(self):
        manifest, archive = self.metadata["assets"]
        self.tag_metadata = {**self.metadata, "assets": [manifest, {**archive, "size": 1}]}
        with self.assertRaisesRegex(gate.ValidationError, "linux.tar.gz: /latest and /tags/"):
            self.public_stage()
        self.assertEqual(self.requests, [self.endpoint, self.tag_endpoint])

    def test_previous_uses_the_exact_public_tag_not_latest(self):
        self.endpoint = f"{API}/tags/{TAG}"
        self.assertEqual(self.public_stage(previous=True), ARCHIVE)
        self.assertEqual(self.requests[0], self.endpoint)
        self.assertNotIn(f"{API}/latest", self.requests)
        self.assert_outputs()

    def test_public_requires_matching_stable_published_metadata(self):
        for field, bad, reason in (
            ("tag_name", PREVIOUS_TAG, "expected tag"),
            ("draft", True, "expected a published release"),
            ("prerelease", True, "expected a non-prerelease"),
            ("published_at", None, "missing publication timestamp"),
        ):
            with self.subTest(field=field), patch.dict(self.metadata, {field: bad}):
                self.requests.clear()
                with self.assertRaisesRegex(gate.ValidationError, reason):
                    self.public_stage()
                self.assertEqual(self.requests, [self.endpoint])

    def test_requires_unique_uploaded_exact_assets(self):
        manifest, archive = self.metadata["assets"]
        for assets, message in (
            ([archive, {**manifest, "name": "sha256sums"}], "SHA256SUMS:.*found 0"),
            ([manifest], "linux.tar.gz:.*found 0"),
            ([manifest, archive, archive], "linux.tar.gz:.*found 2"),
            ([manifest, manifest, archive], "SHA256SUMS:.*found 2"),
            ([manifest, {**archive, "state": "starter"}], "linux.tar.gz:.*not uploaded"),
            ([manifest, {**archive, "size": gate.MAX_ARCHIVE_BYTES + 1}], "linux.tar.gz:.*size"),
            ([{**manifest, "size": gate.MAX_CHECKSUM_BYTES + 1}, archive], "SHA256SUMS:.*size"),
        ):
            with self.subTest(message=message), patch.dict(self.metadata, {"assets": assets}):
                self.requests.clear()
                with self.assertRaisesRegex(gate.ValidationError, message):
                    self.public_stage()
                self.assertEqual(self.requests, [self.endpoint])

    def test_manifest_rejects_missing_malformed_and_duplicate_matches(self):
        for data, reason in (
            (f"{HASH}  {ARCHIVE}.sig\n".encode(), "missing checksum entry"),
            (f"not-hex  {ARCHIVE}\n".encode(), "malformed SHA256SUMS entry on line 1"),
            (MANIFEST * 2, "duplicate SHA256SUMS entry on line 2"),
            (MANIFEST + f"not-hex *{ARCHIVE}\n".encode(), "malformed SHA256SUMS entry on line 2"),
            (MANIFEST + f"{ARCHIVE}\n".encode(), "malformed SHA256SUMS entry on line 2"),
            (MANIFEST + f"{HASH}  {ARCHIVE} extra\n".encode(), "malformed SHA256SUMS entry on line 2"),
            (MANIFEST + f"{HASH}*{ARCHIVE}\n".encode(), "malformed SHA256SUMS entry on line 2"),
            (MANIFEST + b"\xff", "SHA256SUMS: expected UTF-8"),
        ):
            with self.subTest(data=data):
                self.payloads[gate.CHECKSUM_NAME] = data
                self.metadata["assets"][0] = uploaded(gate.CHECKSUM_NAME, data)
                self.requests.clear()
                with self.assertRaisesRegex(gate.ValidationError, reason):
                    self.public_stage()
                self.assertEqual(self.requests, [self.endpoint, self.tag_endpoint,
                                                 f"{DOWNLOAD}/{gate.CHECKSUM_NAME}"])
                self.assertEqual(list(self.out.iterdir()), [])

    def test_manifest_accepts_binary_marker_uppercase_and_crlf(self):
        data = f"{HASH}  {ARCHIVE}.sig\r\n{HASH.upper()} *{ARCHIVE}\r\n".encode()
        self.payloads[gate.CHECKSUM_NAME] = data
        self.metadata["assets"][0] = uploaded(gate.CHECKSUM_NAME, data)
        self.assertEqual(self.public_stage(), ARCHIVE)
        self.assert_outputs()

    def test_same_size_corruption_does_not_publish_or_replace_outputs(self):
        self.out.mkdir()
        existing = self.out / ARCHIVE
        existing.write_bytes(ARCHIVE_BYTES)
        self.payloads[ARCHIVE] = ARCHIVE_BYTES[::-1]
        with self.assertRaisesRegex(gate.ValidationError, "linux.tar.gz: SHA-256 mismatch"):
            self.public_stage()
        self.assertEqual(list(self.out.iterdir()), [existing])
        self.assertEqual(existing.read_bytes(), ARCHIVE_BYTES)

    def test_public_download_rejects_short_and_oversized_bodies(self):
        for payload, message in (
            (ARCHIVE_BYTES[:-1], "linux.tar.gz: downloaded .* expected"),
            (ARCHIVE_BYTES + b"!", "linux.tar.gz: response exceeds"),
        ):
            with self.subTest(message=message):
                self.payloads[ARCHIVE] = payload
                with self.assertRaisesRegex(gate.ValidationError, message):
                    self.public_stage()
                self.assertEqual(list(self.out.iterdir()), [])

    def test_public_rejects_http_initial_urls_and_redirects(self):
        insecure = "http://github.com/download"
        self.metadata["assets"][0]["browser_download_url"] = insecure
        with self.assertRaisesRegex(gate.ValidationError, "SHA256SUMS: expected an HTTPS"):
            self.public_stage()
        self.assertEqual(self.requests, [self.endpoint, self.tag_endpoint])
        with self.assertRaisesRegex(gate.ValidationError, "expected an HTTPS"):
            gate.HttpsRedirects().redirect_request(None, None, 302, "Found", {}, insecure)

    def test_public_checks_transfer_deadline(self):
        with patch.object(gate.time, "monotonic", side_effect=(0, gate.TRANSFER_TIMEOUT_SECONDS)):
            with self.assertRaisesRegex(gate.ValidationError, "latest metadata: transfer exceeded"):
                self.public_stage()

    def test_draft_uses_gh_for_metadata_and_exact_downloads_for_all_platforms(self):
        for platform, extension in (
            ("aarch64-macos", "tar.gz"), ("x86_64-linux", "tar.gz"), ("aarch64-linux", "tar.gz"),
            ("x86_64-windows", "zip"), ("aarch64-windows", "zip"),
        ):
            with self.subTest(platform=platform):
                archive = f"tokensave-{TAG}-{platform}.{extension}"
                data = ARCHIVE_BYTES * gate.CHUNK_BYTES
                manifest = f"{hashlib.sha256(data).hexdigest()}  {archive}\n".encode()
                self.payloads = {gate.CHECKSUM_NAME: manifest, archive: data}
                self.out = self.out.parent / platform
                metadata = {"tagName": TAG, "isDraft": True, "isPrerelease": False,
                            "assets": [uploaded(name, data) for name, data in self.payloads.items()]}
                downloads = []

                def run(command, *, timeout, **kwargs):
                    self.assertTrue(kwargs["check"])
                    self.assertEqual(os.environ[gate.GH_TOKEN], "draft-token")
                    common = ["gh", "release", command[2], TAG, "--repo", f"github.com/{REPO}"]
                    self.assertEqual(command[:len(common)], common)
                    if command[2] == "view":
                        self.assertEqual(timeout, gate.IO_TIMEOUT_SECONDS)
                        self.assertEqual(command[len(common):], ["--json", gate.GH_METADATA_FIELDS])
                        return subprocess.CompletedProcess(command, 0, stdout=json.dumps(metadata).encode())
                    self.assertEqual(command[2], "download")
                    self.assertEqual(timeout, gate.TRANSFER_TIMEOUT_SECONDS)
                    pattern_flag, name, dir_flag, destination = command[len(common):]
                    self.assertEqual((pattern_flag, dir_flag), ("--pattern", "--dir"))
                    self.assertEqual(Path(destination).parent, self.out)
                    downloads.append(name)
                    (Path(destination) / name).write_bytes(self.payloads[name])
                    return subprocess.CompletedProcess(command, 0, stdout=b"")

                with patch.object(gate, "build_opener", side_effect=AssertionError("unexpected REST")), \
                        patch.object(gate.subprocess, "run", side_effect=run), \
                        patch.dict(os.environ, {gate.GH_TOKEN: "draft-token"}):
                    self.assertEqual(gate.stage_verified_assets(REPO, TAG, platform, self.out, draft=True),
                                     archive)
                self.assertEqual(downloads, [gate.CHECKSUM_NAME, archive])
                self.assert_outputs()

    def test_draft_requires_token_and_rejects_published_release(self):
        with patch.dict(os.environ, {gate.GH_TOKEN: ""}), patch.object(gate, "run_gh") as gh:
            with self.assertRaisesRegex(gate.ValidationError, "GH_TOKEN is required"):
                gate.stage_verified_assets(REPO, TAG, PLATFORM, self.out, draft=True)
            gh.assert_not_called()
        metadata = {"tagName": TAG, "isDraft": False, "isPrerelease": False}
        with patch.dict(os.environ, {gate.GH_TOKEN: "draft-token"}), \
                patch.object(gate, "run_gh", return_value=json.dumps(metadata).encode()) as gh:
            with self.assertRaisesRegex(gate.ValidationError, "expected a draft"):
                gate.stage_verified_assets(REPO, TAG, PLATFORM, self.out, draft=True)
            gh.assert_called_once()

    def test_cli_diagnostics_name_platform_asset_and_reason(self):
        self.metadata["assets"].pop()
        stderr = io.StringIO()
        args = ["--repo", REPO, "--tag", TAG, "--platform", PLATFORM, "--out", str(self.out)]
        with patch.object(gate, "build_opener", return_value=Mock(open=self.open_public)), \
                redirect_stderr(stderr), redirect_stdout(io.StringIO()):
            self.assertEqual(gate.main(args), 1)
            with self.assertRaises(SystemExit) as exc:
                gate.main([*args, "--draft", "--previous"])
            self.assertEqual(exc.exception.code, 2)
        self.assertIn(f"[{PLATFORM}] {TAG}: {ARCHIVE}: expected one exact asset, found 0", stderr.getvalue())
        self.assertIn("not allowed with argument", stderr.getvalue())


if __name__ == "__main__":
    unittest.main()
