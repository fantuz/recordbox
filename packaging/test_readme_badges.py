"""The README badges: every badge has a working link and alt text, and the static ones match the repository.

A static badge cannot update itself, so each one is tied here to the file that backs its claim.
"""
from __future__ import annotations

from pathlib import Path
import re
import subprocess
import unittest
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
BADGE = re.compile(r'<a href="([^"]+)"><img src="([^"]+)" alt="([^"]+)" height="20"></a>')


def badges() -> list[tuple[str, str, str]]:
    readme = (ROOT / "README.md").read_text(encoding="utf-8")
    block = readme.split("<!-- project-badges:start -->", 1)[1].split("<!-- project-badges:end -->", 1)[0]
    lines = [line.strip() for line in block.splitlines() if "<img" in line]
    found = [BADGE.fullmatch(line) for line in lines]
    if not all(found):
        raise AssertionError(f"Badge lines must keep the block's shape: {[l for l, m in zip(lines, found) if not m]}")
    return [m.groups() for m in found]


def slugs(markdown: str) -> set[str]:
    """GitHub's heading anchors: lower case, punctuation dropped, spaces to hyphens."""
    result = set()
    for heading in re.findall(r"(?m)^#{1,6} +(.+?) *$", markdown):
        result.add(re.sub(r"[^\w\- ]", "", heading.lower()).replace(" ", "-"))
    return result


def static_badge(src: str) -> tuple[str, str]:
    path = src.split("https://img.shields.io/badge/", 1)[1].split("?", 1)[0]
    label, message, _colour = re.split(r"(?<!-)-(?!-)", path)
    return unquote(label).replace("_", " "), unquote(message).replace("_", " ")


class ReadmeBadgeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.badges = badges()
        cls.tracked = set(subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0"))
        cls.static = {static_badge(src)[0]: (href, static_badge(src)[1]) for href, src, _ in cls.badges
                      if src.startswith("https://img.shields.io/badge/")}

    def test_every_badge_is_centred_with_alt_text(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertIn('<!-- project-badges:start -->\n<p align="center">', readme)
        self.assertGreaterEqual(len(self.badges), 20)
        for href, src, alt in self.badges:
            with self.subTest(badge=alt):
                self.assertTrue(src.startswith(("https://img.shields.io/", "https://github.com/fantuz/recordbox/")))
                self.assertGreater(len(alt), 8)

    def test_relative_links_and_anchors_exist(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        for href, _src, alt in self.badges:
            if href.startswith("https://"):
                self.assertTrue(href.startswith("https://github.com/fantuz/recordbox/"), href)
                continue
            with self.subTest(link=href):
                path, _, anchor = href.partition("#")
                target = readme if not path else None
                if path:
                    self.assertIn(path, self.tracked)
                    target = (ROOT / path).read_text(encoding="utf-8")
                if anchor:
                    self.assertIn(anchor, slugs(target))

    def test_the_toolchain_badge_names_the_pinned_toolchain(self):
        channel = re.search(r'(?m)^channel = "([^"]+)"$', (ROOT / "rust-toolchain.toml").read_text()).group(1)
        self.assertEqual(self.static["toolchain"], ("rust-toolchain.toml", channel))

    def test_the_rustfmt_badge_matches_the_ci_gate(self):
        build = (ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8")
        self.assertIn("- name: Require rustfmt-clean code", build)
        self.assertIn("cargo fmt --manifest-path app/Cargo.toml --all -- --check", build)
        self.assertEqual(self.static["rustfmt"], ("CONTRIBUTING.md#local-checks", "enforced in CI"))

    def test_the_architecture_and_installer_badges_match_the_release_labels(self):
        release = (ROOT / "packaging/prepare_release.py").read_text(encoding="utf-8")
        for target in ('("macos", "arm64"): "macOS Apple Silicon"', '("windows", "arm64"): "Windows on Arm"'):
            self.assertIn(target, release)
        self.assertNotIn('("linux", "arm64")', release)
        self.assertEqual(self.static["arm64"][1], "macOS | Windows")
        installers = release.split("installer_labels = {", 1)[1].split("}", 1)[0]
        self.assertIn('("windows", "x86_64"): "Windows x64"', installers)
        self.assertIn('("macos", "arm64"): "macOS Apple Silicon"', installers)
        self.assertEqual(self.static["installers"], ("docs/INSTALLERS.md", "Windows Setup | macOS DMG"))

    def test_the_bundled_licence_badge_matches_the_notices(self):
        notices = (ROOT / "docs/LICENSING-AND-CREDITS.md").read_text(encoding="utf-8")
        section = notices.split("## Project and distribution", 1)[1].split("\n## ", 1)[0]
        for licence in ("GPL-2.0-or-later", "GPLv3 option", "LAME", "SIL Open Font License 1.1"):
            self.assertIn(licence, section)
        lame = (ROOT / "packaging/lame/README.md").read_text(encoding="utf-8")
        self.assertIn("LGPL", lame)
        self.assertEqual(self.static["packages include"][1], "GPL | LGPL | OFL parts")


if __name__ == "__main__":
    unittest.main()
