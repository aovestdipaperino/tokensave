"""Unit tests for scripts/release-smoke/homebrew_formula.py and release workflows."""

from __future__ import annotations

import io
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import homebrew_formula  # noqa: E402


REPO_ROOT = Path(__file__).resolve().parents[2]
SOURCE_SHA = "a" * 64
MACOS_SHA = "b" * 64
LINUX_SHA = "c" * 64


class RenderFormulaTests(unittest.TestCase):
    def test_p1_render_formula_valid_inputs_roundtrips_cleanly(self):
        formula = homebrew_formula.render_formula(
            version="7.18.0",
            source_sha=SOURCE_SHA,
            bottle_shas={
                "arm64_sequoia": MACOS_SHA,
                "x86_64_linux": LINUX_SHA,
            },
        )
        self.assertIn(
            'url "https://github.com/aovestdipaperino/tokensave/archive/refs/tags/v7.18.0.tar.gz"',
            formula,
        )
        self.assertIn(f'sha256 "{SOURCE_SHA}"', formula)
        self.assertIn(
            'root_url "https://github.com/aovestdipaperino/tokensave/releases/download/v7.18.0"',
            formula,
        )
        self.assertIn(
            f'sha256 cellar: :any_skip_relocation, arm64_sequoia: "{MACOS_SHA}"',
            formula,
        )
        self.assertIn(
            f'sha256 cellar: :any_skip_relocation, x86_64_linux: "{LINUX_SHA}"',
            formula,
        )
        self.assertEqual(homebrew_formula.check_formula_drift(formula, "7.18.0"), [])

    def test_p2_cli_render_and_check_drift_exit_zero(self):
        with tempfile.TemporaryDirectory() as tmpdir:
            output_path = Path(tmpdir) / "tokensave.rb"
            rc = homebrew_formula.main(
                [
                    "render",
                    "--tag",
                    "v7.18.0",
                    "--source-sha",
                    SOURCE_SHA,
                    "--bottle",
                    f"arm64_sequoia={MACOS_SHA}",
                    "--bottle",
                    f"x86_64_linux={LINUX_SHA}",
                    "--output",
                    str(output_path),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue(output_path.is_file())

            stdout = io.StringIO()
            with redirect_stdout(stdout):
                rc_check = homebrew_formula.main(
                    [
                        "check-drift",
                        "--expected-version",
                        "7.18.0",
                        "--formula-file",
                        str(output_path),
                    ]
                )
            self.assertEqual(rc_check, 0)
            self.assertEqual(stdout.getvalue(), "")

            ver_out = io.StringIO()
            with redirect_stdout(ver_out):
                rc_ver = homebrew_formula.main(
                    [
                        "check-drift",
                        "--expected-version",
                        "7.18.0",
                        "--formula-file",
                        str(output_path),
                        "--print-version",
                    ]
                )
            self.assertEqual(rc_ver, 0)
            self.assertEqual(ver_out.getvalue().strip(), "7.18.0")

    def test_n1_rejects_prerelease_and_malformed_tags(self):
        for bad_tag in ("7.18.0", "v7.18.0-beta.1", "v7.18", "v7.18.0; rm -rf /", ""):
            with self.assertRaises(homebrew_formula.HomebrewFormulaError):
                homebrew_formula.validate_stable_tag(bad_tag)

    def test_n2_rejects_empty_or_invalid_sha256_digests(self):
        for bad_sha in ("", "deadbeef", "A" * 64, "g" * 64):
            with self.assertRaises(homebrew_formula.HomebrewFormulaError):
                homebrew_formula.render_formula(
                    version="7.18.0",
                    source_sha=bad_sha,
                    bottle_shas={
                        "arm64_sequoia": MACOS_SHA,
                        "x86_64_linux": LINUX_SHA,
                    },
                )

    def test_n3_rejects_missing_required_bottle(self):
        with self.assertRaises(homebrew_formula.HomebrewFormulaError):
            homebrew_formula.render_formula(
                version="7.18.0",
                source_sha=SOURCE_SHA,
                bottle_shas={"arm64_sequoia": MACOS_SHA},
            )

    def test_n4_cli_rejects_invalid_bottle_arg_and_exits_nonzero(self):
        stderr = io.StringIO()
        with redirect_stderr(stderr):
            rc = homebrew_formula.main(
                [
                    "render",
                    "--tag",
                    "v7.18.0",
                    "--source-sha",
                    SOURCE_SHA,
                    "--bottle",
                    "arm64_sequoia_no_equals",
                ]
            )
        self.assertEqual(rc, 1)
        self.assertIn("TAG=SHA256", stderr.getvalue())


class DriftDetectionTests(unittest.TestCase):
    def test_n5_detects_stale_v7173_formula_when_expecting_v7180(self):
        stale_formula = homebrew_formula.render_formula(
            version="7.17.3",
            source_sha=SOURCE_SHA,
            bottle_shas={
                "arm64_sequoia": MACOS_SHA,
                "x86_64_linux": LINUX_SHA,
            },
        )
        problems = homebrew_formula.check_formula_drift(stale_formula, "7.18.0")
        self.assertEqual(len(problems), 2)
        self.assertTrue(any("source URL is v7.17.3, expected v7.18.0" in p for p in problems))
        self.assertTrue(any("bottle root_url is v7.17.3, expected v7.18.0" in p for p in problems))

    def test_n6_detects_empty_bottle_hash_regression(self):
        broken_formula = homebrew_formula.render_formula(
            version="7.18.0",
            source_sha=SOURCE_SHA,
            bottle_shas={
                "arm64_sequoia": MACOS_SHA,
                "x86_64_linux": LINUX_SHA,
            },
        ).replace(MACOS_SHA, "")
        problems = homebrew_formula.check_formula_drift(broken_formula, "7.18.0")
        self.assertEqual(len(problems), 1)
        self.assertIn("arm64_sequoia", problems[0])

    def test_n7_cli_check_drift_exits_one_on_stale_formula(self):
        stale_formula = homebrew_formula.render_formula(
            version="7.17.3",
            source_sha=SOURCE_SHA,
            bottle_shas={
                "arm64_sequoia": MACOS_SHA,
                "x86_64_linux": LINUX_SHA,
            },
        )
        with tempfile.TemporaryDirectory() as tmpdir:
            formula_path = Path(tmpdir) / "tokensave.rb"
            formula_path.write_text(stale_formula, encoding="utf-8")
            stdout = io.StringIO()
            with redirect_stdout(stdout):
                rc = homebrew_formula.main(
                    [
                        "check-drift",
                        "--expected-version",
                        "7.18.0",
                        "--formula-file",
                        str(formula_path),
                    ]
                )
            self.assertEqual(rc, 1)
            self.assertIn("v7.17.3", stdout.getvalue())


class WorkflowContractTests(unittest.TestCase):
    def test_p3_release_workflow_supports_homebrew_only_and_preserves_normal_gate(self):
        release_yml = (REPO_ROOT / ".github" / "workflows" / "release.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("homebrew_only:", release_yml)
        self.assertIn(
            "(needs.build.result == 'success' && needs.verify-public-release.result == 'success')",
            release_yml,
        )
        self.assertIn("|| needs.setup.outputs.homebrew_only == 'true'", release_yml)
        self.assertIn("scripts/release-smoke/homebrew_formula.py render", release_yml)
        self.assertIn("(.isDraft == false) and (.isPrerelease == false)", release_yml)

    def test_p4_release_drift_workflow_checks_homebrew_formula(self):
        drift_yml = (REPO_ROOT / ".github" / "workflows" / "release-drift.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("homebrew-tap/HEAD/Formula/tokensave.rb", drift_yml)
        self.assertIn("scripts/release-smoke/homebrew_formula.py check-drift", drift_yml)
        self.assertIn("homebrew_only=true", drift_yml)


if __name__ == "__main__":
    unittest.main()
