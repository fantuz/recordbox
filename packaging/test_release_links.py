"""Regression checks for release-page links, before and after rendering."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from build_archive import PackageError
import prepare_release as release
import release_links


class ReleaseLinkTests(unittest.TestCase):
    repository = "fantuz/recordbox"
    tag = "v0.11.7"

    def render(self, extra=""):
        notes = f"# Sample\n\n{release.DOWNLOADS_START}\n{release.DOWNLOADS_END}\n\n{extra}"
        return release.validate_release_notes_template(notes, self.repository, self.tag)

    def test_current_downloads_are_split_by_purpose(self):
        body = self.render()
        self.assertLess(body.index("Setup EXE"), body.index("Optional NVIDIA"))
        self.assertLess(body.index("Optional NVIDIA"), body.index("Optional database helper"))
        self.assertEqual(body.count("/releases/download/v0.11.7/"), 17)
        self.assertIn("CPU STEMS", body)
        self.assertIn("read-only check", body)
        self.assertIn("/blob/v0.11.7/docs/CUDA12.md", body)
        self.assertIn("/blob/v0.11.7/docs/MACOS-FIRST-LAUNCH.md", body)

    def test_0103_table_is_visible_in_the_release_list(self):
        note = release_links.ROOT / "docs/releases/0.10.3.md"
        body = release.render_release_downloads(note.read_text(encoding="utf-8"), self.repository,
                                                "v0.10.3", has_macos_guide=True, macos_ad_hoc_signed=True)
        self.assertIn(release.DOWNLOADS_END, body[:9_997])
        self.assertLess(body.index(release.DOWNLOADS_END), body.index("## Controller setup"))

    def test_preview_limit_counts_expanded_urls_and_excludes_later_sections(self):
        def preview(extra):
            notes = (f"# Release\n\n{'a' * extra}\n\n{release.DOWNLOADS_START}\n{release.DOWNLOADS_END}"
                     f"\n\n## Details\n\n{'b' * 10_000}")
            return release.validate_release_notes_template(notes, self.repository, self.tag)

        end = release.DOWNLOADS_END
        space = 9_997 - (preview(1).index(end) + len(end)) + 1
        self.assertTrue(preview(space)[:9_997].endswith(end))
        with self.assertRaisesRegex(PackageError, "preview clips"):
            preview(space + 1)

    def test_relative_links_resolve_from_the_note_at_the_release_tag(self):
        for guide in ("CDJ-FAMILIES.md", "CONTROLLER-LIBRARY.md",
                      "LIBRARY-HEALTH.md#review-a-local-relocation"):
            with self.subTest(guide=guide):
                body = self.render(f"[Guide](../{guide})")
                self.assertIn(f"[Guide](https://github.com/{self.repository}/blob/{self.tag}/docs/{guide})", body)
                self.assertNotIn("](../", body)

    def test_rejects_missing_guide_heading_or_escape(self):
        for target in ("../MISSING.md", "../CDJ-FAMILIES.md#missing", "../../../outside.md",
                       "/docs/MACOS-FIRST-LAUNCH.md", "https://github.com/fantuz/recordbox/blob/v0.11.7/docs/missing"):
            with self.subTest(target=target), self.assertRaises(PackageError):
                self.render(f"[Bad]({target})")

    def test_library_workbench_revision_must_be_complete(self):
        link = "https://github.com/fantuz/rekordbox-migration-helper/blob/{}/cloud_locations.py"
        full = "6f6d5ccc2a13d9c2df9a29954c1a658f54bbeda3"
        with self.assertRaisesRegex(PackageError, "full commit ID"):
            self.render("[Workbench](" + link.format(full.replace("ccc", "cc")) + ")")
        self.assertIn(link.format(full), self.render("[Workbench](" + link.format(full) + ")"))

    def test_body_cannot_add_duplicate_dangling_or_rolling_assets(self):
        for suffix in ("download/v0.11.7/SHA256SUMS", "download/v0.11.7/extra.zip",
                       "download/v0.11.6/SHA256SUMS", "latest/download/SHA256SUMS"):
            with self.subTest(suffix=suffix), self.assertRaisesRegex(PackageError, "stale"):
                self.render(f"[Extra](https://github.com/{self.repository}/releases/{suffix})")

    def test_archived_milestones_reference_only_shipped_versions(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            (root / "VERSION").write_text("0.9.10\n", encoding="utf-8")
            note = root / "docs/releases/0.9.9.md"
            note.parent.mkdir(parents=True)
            for path in ("releases/download/v0.9.9/old.zip", "blob/v0.9.9/docs/OLD.md",
                         "compare/v0.9.8...v0.9.9", "releases/tag/v0.9.9"):
                note.write_text(f"Archived milestone. [Old](https://github.com/{self.repository}/{path})\n",
                                encoding="utf-8")
                with self.subTest(path=path), self.assertRaises(PackageError):
                    release_links.validate_history(self.repository, root)
            note.write_text("Archived milestone. [Release](https://github.com/fantuz/recordbox/releases/tag/v0.9.10)\n",
                            encoding="utf-8")
            release_links.validate_history(self.repository, root)
