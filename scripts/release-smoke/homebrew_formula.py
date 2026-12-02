#!/usr/bin/env python3
"""Render and validate TokenSave's Homebrew formula and detect tap drift."""

from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys


STABLE_TAG_RE = re.compile(r"^v(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$")
STABLE_VERSION_RE = re.compile(r"^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$")
REPOSITORY_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9_.-]+$")
SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")

DEFAULT_REPOSITORY = "aovestdipaperino/tokensave"
REQUIRED_BOTTLE_TAGS = ("arm64_sequoia", "x86_64_linux")

FORMULA_SOURCE_URL_RE = re.compile(
    r'^\s*url\s+"https://github\.com/[^"]+/archive/refs/tags/v([^"]+)\.tar\.gz"\s*$',
    re.MULTILINE,
)
FORMULA_SOURCE_SHA_RE = re.compile(
    r'^\s*sha256\s+"([^"]*)"\s*$',
    re.MULTILINE,
)
FORMULA_BOTTLE_ROOT_RE = re.compile(
    r'^\s*root_url\s+"https://github\.com/[^"]+/releases/download/v([^"]+)"\s*$',
    re.MULTILINE,
)
FORMULA_BOTTLE_SHA_RE = re.compile(
    r'^\s*sha256\s+cellar:\s+:any_skip_relocation,\s+([a-z0-9_]+):\s+"([^"]*)"\s*$',
    re.MULTILINE,
)


class HomebrewFormulaError(ValueError):
    """Raised when Homebrew formula inputs or metadata fail validation."""


def validate_stable_tag(tag: str) -> str:
    """Validate a stable release tag (vX.Y.Z) and return the bare version X.Y.Z."""
    if not isinstance(tag, str) or not STABLE_TAG_RE.fullmatch(tag):
        raise HomebrewFormulaError(
            f"expected a stable release tag such as v7.18.0, got {tag!r}"
        )
    return tag[1:]


def validate_stable_version(version: str) -> str:
    """Validate a bare stable semantic version (X.Y.Z)."""
    if not isinstance(version, str) or not STABLE_VERSION_RE.fullmatch(version):
        raise HomebrewFormulaError(
            f"expected a stable version such as 7.18.0, got {version!r}"
        )
    return version


def validate_repository(repo: str) -> str:
    """Validate a GitHub owner/name repository slug."""
    if not isinstance(repo, str) or not REPOSITORY_RE.fullmatch(repo):
        raise HomebrewFormulaError(f"invalid GitHub repository slug: {repo!r}")
    return repo


def validate_sha256(value: str, label: str) -> str:
    """Validate a 64-character lowercase hexadecimal SHA-256 digest."""
    if not isinstance(value, str) or not SHA256_HEX_RE.fullmatch(value):
        raise HomebrewFormulaError(
            f"{label} must be a 64-character lowercase SHA-256 hex digest"
        )
    return value


def bottle_filename(version: str, bottle_tag: str) -> str:
    """Return the canonical Homebrew bottle archive filename for a version and tag."""
    clean_version = validate_stable_version(version)
    if bottle_tag not in REQUIRED_BOTTLE_TAGS:
        raise HomebrewFormulaError(f"unsupported Homebrew bottle tag: {bottle_tag!r}")
    return f"tokensave-{clean_version}.{bottle_tag}.bottle.tar.gz"


def render_formula(
    version: str,
    source_sha: str,
    bottle_shas: dict[str, str],
    repo: str = DEFAULT_REPOSITORY,
) -> str:
    """Render Formula/tokensave.rb after fail-closed validation of all fields."""
    clean_version = validate_stable_version(version)
    clean_repo = validate_repository(repo)
    clean_source_sha = validate_sha256(source_sha, "source_sha")

    validated_bottles: dict[str, str] = {}
    for tag in REQUIRED_BOTTLE_TAGS:
        if tag not in bottle_shas:
            raise HomebrewFormulaError(f"missing required bottle SHA-256 for {tag}")
        validated_bottles[tag] = validate_sha256(bottle_shas[tag], f"{tag}_sha")

    bottle_lines = "\n".join(
        f'    sha256 cellar: :any_skip_relocation, {tag}: "{validated_bottles[tag]}"'
        for tag in REQUIRED_BOTTLE_TAGS
    )

    return (
        "class Tokensave < Formula\n"
        '  desc "Code intelligence tool that builds semantic knowledge graphs from source code"\n'
        f'  homepage "https://github.com/{clean_repo}"\n'
        f'  url "https://github.com/{clean_repo}/archive/refs/tags/v{clean_version}.tar.gz"\n'
        f'  sha256 "{clean_source_sha}"\n'
        '  license "MIT"\n'
        "\n"
        "  bottle do\n"
        f'    root_url "https://github.com/{clean_repo}/releases/download/v{clean_version}"\n'
        f"{bottle_lines}\n"
        "  end\n"
        "\n"
        '  depends_on "rust" => :build\n'
        "\n"
        "  def install\n"
        '    system "cargo", "install", *std_cargo_args\n'
        "  end\n"
        "\n"
        "  test do\n"
        '    system "#{bin}/tokensave", "--help"\n'
        "  end\n"
        "end\n"
    )


def inspect_formula(formula_text: str) -> dict[str, object]:
    """Extract version and SHA-256 fields from a Homebrew Formula/tokensave.rb string."""
    source_url_match = FORMULA_SOURCE_URL_RE.search(formula_text)
    source_sha_match = FORMULA_SOURCE_SHA_RE.search(formula_text)
    bottle_root_match = FORMULA_BOTTLE_ROOT_RE.search(formula_text)
    bottles = {
        match.group(1): match.group(2)
        for match in FORMULA_BOTTLE_SHA_RE.finditer(formula_text)
    }
    return {
        "source_version": source_url_match.group(1) if source_url_match else None,
        "source_sha": source_sha_match.group(1) if source_sha_match else None,
        "bottle_version": bottle_root_match.group(1) if bottle_root_match else None,
        "bottles": bottles,
    }


def check_formula_drift(formula_text: str, expected_version: str) -> list[str]:
    """Return drift and integrity problems for Formula/tokensave.rb against expected_version."""
    clean_expected = validate_stable_version(expected_version)
    parsed = inspect_formula(formula_text)
    problems: list[str] = []

    source_version = parsed["source_version"]
    if source_version != clean_expected:
        actual_label = f"v{source_version}" if source_version else "missing"
        problems.append(
            f"Homebrew tap Formula/tokensave.rb source URL is {actual_label}, "
            f"expected v{clean_expected}."
        )

    source_sha = parsed["source_sha"]
    if not isinstance(source_sha, str) or not SHA256_HEX_RE.fullmatch(source_sha):
        problems.append(
            "Homebrew tap Formula/tokensave.rb has a missing or invalid source SHA-256."
        )

    bottle_version = parsed["bottle_version"]
    if bottle_version != clean_expected:
        actual_label = f"v{bottle_version}" if bottle_version else "missing"
        problems.append(
            f"Homebrew tap Formula/tokensave.rb bottle root_url is {actual_label}, "
            f"expected v{clean_expected}."
        )

    bottles = parsed["bottles"]
    assert isinstance(bottles, dict)
    for tag in REQUIRED_BOTTLE_TAGS:
        digest = bottles.get(tag)
        if not isinstance(digest, str) or not SHA256_HEX_RE.fullmatch(digest):
            problems.append(
                f"Homebrew tap Formula/tokensave.rb has a missing or invalid "
                f"SHA-256 for bottle `{tag}`."
            )

    return problems


def _parse_bottle_arg(raw: str) -> tuple[str, str]:
    if "=" not in raw:
        raise HomebrewFormulaError(
            f"expected --bottle in TAG=SHA256 format, got {raw!r}"
        )
    tag, digest = raw.split("=", 1)
    if tag not in REQUIRED_BOTTLE_TAGS:
        raise HomebrewFormulaError(f"unsupported Homebrew bottle tag: {tag!r}")
    return tag, validate_sha256(digest, f"{tag}_sha")


def _cmd_render(args: argparse.Namespace) -> int:
    version = validate_stable_tag(args.tag)
    bottle_shas: dict[str, str] = {}
    for item in args.bottle:
        tag, digest = _parse_bottle_arg(item)
        bottle_shas[tag] = digest

    content = render_formula(
        version=version,
        source_sha=args.source_sha,
        bottle_shas=bottle_shas,
        repo=args.repo,
    )
    if args.output:
        Path(args.output).write_text(content, encoding="utf-8")
    else:
        sys.stdout.write(content)
    return 0


def _cmd_check_drift(args: argparse.Namespace) -> int:
    formula_text = Path(args.formula_file).read_text(encoding="utf-8")
    parsed = inspect_formula(formula_text)
    if args.print_version:
        version = parsed["source_version"] or "unknown"
        print(version)
        return 0

    problems = check_formula_drift(formula_text, args.expected_version)
    for problem in problems:
        print(problem)
    return 1 if problems else 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="command", required=True)

    render_parser = subparsers.add_parser(
        "render",
        help="Render a validated Formula/tokensave.rb for a stable release tag.",
    )
    render_parser.add_argument("--tag", required=True, help="Stable tag (e.g. v7.18.0)")
    render_parser.add_argument("--source-sha", required=True, help="Source tarball SHA-256")
    render_parser.add_argument(
        "--bottle",
        action="append",
        required=True,
        help="Bottle digest in TAG=SHA256 format (repeat for each required bottle tag)",
    )
    render_parser.add_argument(
        "--repo",
        default=DEFAULT_REPOSITORY,
        help="GitHub owner/repo hosting the release",
    )
    render_parser.add_argument(
        "--output",
        help="Write rendered formula to this file instead of stdout",
    )
    render_parser.set_defaults(func=_cmd_render)

    drift_parser = subparsers.add_parser(
        "check-drift",
        help="Check Formula/tokensave.rb against an expected stable version.",
    )
    drift_parser.add_argument(
        "--expected-version",
        required=True,
        help="Expected stable version without leading v (e.g. 7.18.0)",
    )
    drift_parser.add_argument(
        "--formula-file",
        required=True,
        help="Path to Formula/tokensave.rb",
    )
    drift_parser.add_argument(
        "--print-version",
        action="store_true",
        help="Print only the parsed formula source version and exit 0",
    )
    drift_parser.set_defaults(func=_cmd_check_drift)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except (HomebrewFormulaError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
