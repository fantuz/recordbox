"""The README badges and links: every badge has a working link and alt text, each static badge is tied to
the repository file that backs its claim, and every relative link and anchor in the Markdown guides resolves.

A static badge cannot update itself, so each one is tied here to its source. A new static badge needs a tie
in test_every_static_badge_is_tied_to_its_source before this test passes.
"""
from __future__ import annotations

import json
import posixpath
from pathlib import Path
import re
import subprocess
import sys
import unittest
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
BADGE = re.compile(r'<a href="([^"]+)"><img src="([^"]+)" alt="([^"]+)"(?: height="20")?></a>')
# Each badge is one <a ...><img ...></a> with no "<", ">" or "|" inside a tag, so the group cannot match the same text
# two ways (CodeQL code scanning alert 15: exponential backtracking).
ROW = re.compile(r"\| \*\*([^*|]+)\*\* \| ((?:<a [^<>|]*><img [^<>|]*></a> ?)+)\|")
# The badges the README had before the Status table: the table may restyle them, not drop them.
KEPT = (
    "actions/workflows/build.yml/badge.svg?branch=main",
    "actions/workflows/github-code-scanning/codeql/badge.svg?branch=main",
    "img.shields.io/github/v/release/fantuz/recordbox",
    "img.shields.io/github/release-date/fantuz/recordbox",
    "img.shields.io/github/downloads/fantuz/recordbox/total",
    "img.shields.io/github/last-commit/fantuz/recordbox/main",
    "img.shields.io/github/stars/fantuz/recordbox",
    "img.shields.io/github/issues/fantuz/recordbox",
    "img.shields.io/github/issues-pr/fantuz/recordbox",
    "badge/Recordbox_source-MIT-",
    "badge/packages%20include-GPL%20%7C%20LGPL%20%7C%20OFL%20parts-",
    "badge/built%20with-Rust-",
    "badge/toolchain-",
    "badge/rustfmt-enforced%20in%20CI-",
    "badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-",
    "badge/arm64-macOS%20%7C%20Windows-",
    "badge/installers-Windows%20Setup%20%7C%20macOS%20DMG-",
    "badge/Homebrew-cask%20%7C%20formula-",
    "badge/USB-export%20compatibility-",
    "badge/MIDI-replay%20benchmarks-",
)


def text(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def readme() -> str:
    return text("README.md")


def block() -> str:
    return readme().split("<!-- project-badges:start -->", 1)[1].split("<!-- project-badges:end -->", 1)[0]


def table_rows() -> list[tuple[str, list[tuple[str, str, str]]]]:
    lines = block().strip().splitlines()
    if lines[:2] != ["| What | State |", "| --- | --- |"]:
        raise AssertionError(f"The badge block must open with the What | State table: {lines[:2]}")
    rows = []
    for line in lines[2:]:
        match = ROW.fullmatch(line)
        if not match:
            raise AssertionError(f"Each Status row is a bold label and badges only: {line[:120]}")
        cell = match.group(2)
        if BADGE.sub("", cell).strip():
            raise AssertionError(f"Row {match.group(1)} holds something other than badges")
        rows.append((match.group(1), BADGE.findall(cell)))
    return rows


def slug(heading: str) -> str:
    """GitHub's anchor for a heading: the rendered text in lower case, punctuation dropped, spaces to hyphens."""
    heading = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", heading).replace("`", "").replace("*", "")
    return re.sub(r"[^\w\- ]", "", heading.lower()).replace(" ", "-")


def slugs(markdown: str) -> set[str]:
    markdown = re.sub(r"(?s)```.*?```", "", markdown)
    return {slug(h) for h in re.findall(r"(?m)^#{1,6} +(.+?) *$", markdown)}


def static_badge(src: str) -> tuple[str, str]:
    path = src.split("https://img.shields.io/badge/", 1)[1].split("?", 1)[0]
    label, message, _colour = re.split(r"(?<!-)-(?!-)", path)

    def clean(part: str) -> str:
        # Shields: "__" is an underscore, "_" a space and "--" a dash.
        part = part.replace("__", "\0").replace("_", " ").replace("\0", "_").replace("--", "-")
        return unquote(part)
    return clean(label), clean(message)


def tracked_files() -> set[str]:
    return set(subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT).decode().split("\0"))


class ReadmeBadgeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = table_rows()
        cls.badges = BADGE.findall(readme())
        cls.tracked = tracked_files()
        cls.static = {}
        for href, src, _alt in cls.badges:
            if src.startswith("https://img.shields.io/badge/"):
                label, message = static_badge(src)
                cls.static.setdefault(label, []).append((href, message))

    def message(self, label: str) -> str:
        (entry,) = {message for _href, message in self.static[label]}
        return entry

    def test_status_table_keeps_every_badge_with_alt_text(self):
        self.assertEqual([label for label, _ in self.rows],
                         ["Checks", "Release", "Runs on", "Packages", "Works with", "Built with", "Licences",
                          "Activity"])
        table = [badge for _, found in self.rows for badge in found]
        self.assertGreaterEqual(len(table), 30)
        sources = " ".join(src for _, src, _ in table)
        for kept in KEPT:
            with self.subTest(kept=kept):
                self.assertIn(kept, sources)
        for href, src, alt in self.badges:
            with self.subTest(badge=alt):
                self.assertTrue(src.startswith(("https://img.shields.io/", "https://github.com/fantuz/recordbox/")))
                self.assertGreater(len(alt), 8)
        # One flat style in the table; the call-to-action line above it is the only for-the-badge row.
        self.assertNotIn("style=for-the-badge", block())
        self.assertEqual(readme().split("<!-- project-badges:start -->", 1)[0].count("style=for-the-badge"), 3)
        self.assertEqual(block().count('height="20"'), len(table))

    def test_badge_links_and_workflows_exist(self):
        for href, src, _alt in self.badges:
            with self.subTest(link=href):
                if href.startswith("https://"):
                    self.assertTrue(href.startswith("https://github.com/fantuz/recordbox/"), href)
                else:
                    path, _, anchor = href.partition("#")
                    target = readme()
                    if path:
                        self.assertTrue(path in self.tracked
                                        or any(p.startswith(path.rstrip("/") + "/") for p in self.tracked), path)
                        target = text(path) if path in self.tracked else ""
                    if anchor:
                        self.assertIn(anchor, slugs(target))
            workflow = re.match(r"https://github\.com/fantuz/recordbox/actions/workflows/([^/]+\.yml)/badge\.svg", src)
            if workflow:
                self.assertIn(f".github/workflows/{workflow.group(1)}", self.tracked)

    def test_every_static_badge_is_tied_to_its_source(self):
        ties = {
            "toolchain": self.tie_toolchain, "rustfmt": self.tie_rustfmt, "RustSec audit": self.tie_rustsec,
            "arm64": self.tie_architectures, "x86_64": self.tie_architectures, "platforms": self.tie_architectures,
            "installers": self.tie_installers, "portable": self.tie_portable, "checksums": self.tie_checksums,
            "STEMS": self.tie_stems, "Homebrew": self.tie_homebrew, "controller library": self.tie_controllers,
            "Controllers": self.tie_controllers, "rekordbox library": self.tie_library,
            "packages include": self.tie_bundled_licences, "Recordbox source": self.tie_source_licence,
            "built with": self.tie_rust, "UI": self.tie_ui, "Dependabot": self.tie_dependabot, "USB": self.tie_usb,
            "MIDI": self.tie_midi, "Download": self.tie_download, "Read": self.tie_guides,
        }
        for label in self.static:
            with self.subTest(label=label):
                self.assertIn(label, ties, f"Tie the static badge {label!r} to its source")
                ties[label]()

    def tie_toolchain(self):
        channel = re.search(r'(?m)^channel = "([^"]+)"$', text("rust-toolchain.toml")).group(1)
        self.assertEqual(self.static["toolchain"], [("rust-toolchain.toml", channel)])

    def tie_rustfmt(self):
        build = text(".github/workflows/build.yml")
        self.assertIn("- name: Require rustfmt-clean code", build)
        self.assertIn("cargo fmt --manifest-path app/Cargo.toml --all -- --check", build)
        self.assertEqual(self.static["rustfmt"], [("CONTRIBUTING.md#local-checks", "enforced in CI")])

    def tie_rustsec(self):
        build = text(".github/workflows/build.yml")
        self.assertIn("(cd app && cargo audit --json)", build)
        self.assertIn("python packaging/check_advisories.py --audit reports/cargo-audit.json", build)
        self.assertIn('"""Reject new RustSec findings', text("packaging/check_advisories.py"))
        self.assertIn("lint and audit", text("CONTRIBUTING.md"))
        self.assertEqual(self.message("RustSec audit"), "new advisories fail CI")

    def tie_architectures(self):
        release = text("packaging/prepare_release.py")
        for target in ('("macos", "arm64"): "macOS Apple Silicon"', '("windows", "arm64"): "Windows on Arm"',
                       '("macos", "x86_64"): "macOS Intel"', '("windows", "x86_64"): "Windows x64',
                       '("linux", "x86_64"): "Linux x64'):
            self.assertIn(target, release)
        self.assertNotIn('("linux", "arm64")', release)
        self.assertEqual(self.message("arm64"), "macOS | Windows")
        self.assertEqual(self.message("x86_64"), "macOS | Windows | Linux")
        self.assertEqual(self.message("platforms"), "macOS | Windows | Linux")

    def tie_installers(self):
        installers = text("packaging/prepare_release.py").split("installer_labels = {", 1)[1].split("}", 1)[0]
        self.assertIn('("windows", "x86_64"): "Windows x64"', installers)
        self.assertIn('("macos", "arm64"): "macOS Apple Silicon"', installers)
        self.assertEqual(self.static["installers"], [("docs/INSTALLERS.md", "Windows Setup | macOS DMG")])

    def tie_portable(self):
        self.assertIn('ext = ".tar.gz" if platform == "linux" else ".zip"', text("packaging/build_archive.py"))
        self.assertEqual(self.message("portable"), "ZIP | TAR.GZ")

    def tie_checksums(self):
        self.assertIn('["SHA256SUMS", "COMMIT-LOG.txt"]', text("packaging/prepare_release.py"))
        self.assertIn("SHA256SUMS", text("docs/INSTALL.md"))
        self.assertEqual(self.message("checksums"), "SHA256SUMS")

    def tie_stems(self):
        release = text("packaging/prepare_release.py")
        for name in ("Windows x64 (Windows ML, DirectML, ASIO; GPLv3)", "Linux x64 (Vulkan)",
                     "Windows x64, NVIDIA CUDA 12", "Linux x64, NVIDIA CUDA 12"):
            self.assertIn(name, release)
        self.assertIn('features = ["metal"]', text("app/Cargo.toml"))
        for guide in ("docs/WINML.md", "docs/DIRECTML.md", "docs/CUDA12.md", "docs/VULKAN.md"):
            self.assertIn(guide, self.tracked)
        self.assertEqual(self.message("STEMS"), "Metal | Windows ML | DirectML | CUDA 12 | Vulkan | CPU")

    def tie_homebrew(self):
        self.assertIn("Casks/recordbox-app.rb", self.tracked)
        self.assertIn("Formula/recordbox.rb", self.tracked)
        self.assertIn("## Homebrew on macOS", text("docs/INSTALL.md"))
        self.assertEqual(self.message("Homebrew"), "cask | formula")

    def tie_controllers(self):
        manifest = json.loads(text("app/src/midi/profiles/library.json"))["profiles"]
        templates = sum(bool(p.get("template")) for p in manifest)
        self.assertEqual(self.message("controller library"),
                         f"{len(manifest) - templates} device profiles · {templates} templates")
        self.assertIn('"LEARN"', text("app/src/ui_midi.rs"))
        self.assertEqual(self.message("Controllers"), "profiles · MIDI Learn")

    def tie_library(self):
        sync = text("docs/LIBRARY-SYNC.md")
        for heading in ("## Import into recordbox", "## Write reviewed changes to AlphaTheta Rekordbox"):
            self.assertIn(heading, sync)
        self.assertIn("The write-back pilot", sync)
        self.assertIn("rekordbox XML collection", text("docs/USER-GUIDE.md"))
        self.assertEqual(self.message("rekordbox library"), "import | write-back pilot | XML")

    def tie_bundled_licences(self):
        section = text("docs/LICENSING-AND-CREDITS.md").split("## Project and distribution", 1)[1].split("\n## ", 1)[0]
        for licence in ("GPL-2.0-or-later", "GPLv3 option", "LAME", "SIL Open Font License 1.1"):
            self.assertIn(licence, section)
        self.assertIn("LGPL", text("packaging/lame/README.md"))
        self.assertEqual(self.message("packages include"), "GPL | LGPL | OFL parts")

    def tie_source_licence(self):
        self.assertTrue(text("LICENSE").startswith("MIT License"))
        self.assertEqual(self.message("Recordbox source"), "MIT")

    def tie_rust(self):
        self.assertIn("app/Cargo.toml", self.tracked)
        self.assertEqual(self.message("built with"), "Rust")

    def tie_ui(self):
        version = re.search(r'(?m)^eframe = "([^"]+)"$', text("app/Cargo.toml")).group(1)
        self.assertEqual(self.static["UI"], [("app/Cargo.toml", f"egui {version}")])

    def tie_dependabot(self):
        config = text(".github/dependabot.yml")
        for ecosystem in ("package-ecosystem: cargo", "package-ecosystem: github-actions"):
            self.assertIn("interval: weekly", config.split(ecosystem, 1)[1].split("package-ecosystem:", 1)[0])
        self.assertEqual(self.message("Dependabot"), "weekly")

    def tie_usb(self):
        self.assertEqual(self.static["USB"], [("docs/USB-COMPATIBILITY.md", "export compatibility")])

    def tie_midi(self):
        self.assertEqual(self.static["MIDI"], [("docs/studies/midi-replay/README.md", "replay benchmarks")])

    def tie_download(self):
        self.assertEqual(self.static["Download"],
                         [("https://github.com/fantuz/recordbox/releases/latest", "macOS · Windows · Linux")])

    def tie_guides(self):
        self.assertEqual(self.static["Read"], [("docs/README.md", "the guides")])
        guides = text("docs/README.md")
        for name in sorted(p for p in self.tracked if re.fullmatch(r"docs/[^/]+\.md", p) and p != "docs/README.md"):
            self.assertIn(f"]({name[len('docs/'):]})", guides, f"docs/README.md should list {name}")


class MarkdownLinkTests(unittest.TestCase):
    """Relative links and anchors in every tracked Markdown file, including the README's moved sections."""

    def test_relative_links_and_anchors_resolve(self):
        tracked = tracked_files()
        folders = {posixpath.dirname(p) for p in tracked}
        for folder in list(folders):
            while folder:
                folder = posixpath.dirname(folder)
                folders.add(folder)
        cache: dict[str, set[str]] = {}
        broken = []
        for name in sorted(p for p in tracked if p.endswith(".md")):
            body = re.sub(r"(?s)```.*?```", "", text(name))
            body = re.sub(r"`[^`\n]*`", "", body)
            links = re.findall(r"\]\(([^)\s]+)\)", body) + re.findall(r'(?:href|src|srcset)="([^"]+)"', body)
            for url in links:
                if re.match(r"[a-z]+:", url) or "{" in url:
                    continue
                path, _, anchor = url.partition("#")
                path = unquote(path.split("?", 1)[0])
                target = posixpath.normpath(posixpath.join(posixpath.dirname(name), path)) if path else name
                if path and target not in tracked and target not in folders:
                    broken.append(f"{name}: {url}")
                    continue
                if anchor and target.endswith(".md") and not re.fullmatch(r"L\d+(-L\d+)?", anchor):
                    if anchor not in cache.setdefault(target, slugs(text(target))):
                        broken.append(f"{name}: {url}")
        self.assertEqual(broken, [])

    def test_the_row_pattern_does_not_backtrack_on_hostile_input(self):
        # CodeQL (code scanning alert 15): the badge group must not be able to match the same text two ways.
        import time
        hostile = "| **)** | <a " + "{{</a><a " * 40
        start = time.perf_counter()
        self.assertIsNone(ROW.fullmatch(hostile))
        self.assertLess(time.perf_counter() - start, 1.0)
        row = '| **Build** | <a href="x"><img src="y" alt="z" height="20"></a> <a href="u"><img src="v" alt="w"></a> |'
        self.assertEqual(ROW.fullmatch(row).group(1), "Build")

    def test_slugs_follow_github(self):
        self.assertEqual(slug("Controller presses without a frame ([#117](https://example.com/117))"),
                         "controller-presses-without-a-frame-117")
        self.assertEqual(slug("Linux first launch (including Xubuntu)"), "linux-first-launch-including-xubuntu")
        self.assertEqual(slug("Interface motion from `ef454ed`"), "interface-motion-from-ef454ed")


class ControllerInventoryTests(unittest.TestCase):
    def test_readme_keeps_one_inventory_marker(self):
        sys.path.insert(0, str(ROOT / "tools/controllers"))
        from build_library import INVENTORY_END, INVENTORY_START
        self.assertEqual(readme().count(INVENTORY_START), 1)
        self.assertEqual(readme().count(INVENTORY_END), 1)


if __name__ == "__main__":
    unittest.main()
