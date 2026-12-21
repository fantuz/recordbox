"""Offline checks for the inline Markdown links used in Recordbox releases."""
from collections import Counter
from pathlib import Path
import posixpath
import re
import subprocess
from urllib.parse import quote, unquote, urlsplit

from build_archive import PackageError, release_archives
import db_helper_kit
import installers


LINK = re.compile(r"\]\(([^)\n]*)\)")
DOWNLOAD = re.compile(r"https?://[^\s()<>]+/releases/(?:latest/)?download/[^\s()<>]+")
ROOT = Path(__file__).resolve().parents[1]
# GitHub's list of releases clips a long body at 10,000 characters including the ellipsis.
PREVIEW_LIMIT = 9_997


def check_guide(source, path, fragment):
    file = (source / path).resolve()
    if not file.is_relative_to(source.resolve()) or not file.is_file():
        raise PackageError(f"Missing release guide: {path}")
    if fragment and path.endswith(".md") and not re.fullmatch(r"L\d+(-L\d+)?", fragment):
        headings = re.findall(r"^#{1,6}\s+(.+)$", file.read_text(encoding="utf-8"), re.M)
        anchors = {re.sub(r"[^\w -]", "", title.lower()).replace(" ", "-") for title in headings}
        if fragment not in anchors:
            raise PackageError(f"Missing release guide heading: {path}#{fragment}")


def pin_guides(notes, repository, tag, source=ROOT):
    """Resolve paths from docs/releases before GitHub can treat them as repository-root links."""
    base = f"https://github.com/{repository}/blob/{quote(tag, safe='')}/"

    def pin(match):
        url = match[1]
        link = urlsplit(url)
        if source is not None and url.startswith(base):
            check_guide(source, unquote(url[len(base):].split("#")[0]), unquote(link.fragment))
            return match[0]
        if link.scheme or url.startswith("#"):
            return match[0]
        path = posixpath.normpath("docs/releases/" + unquote(link.path))
        if (not link.path or link.path.startswith("/") or link.netloc or link.query or "\\" in path
                or path.startswith("../") or path == ".."):
            raise PackageError(f"Invalid relative release link: {url}")
        if source is not None:
            check_guide(source, path, unquote(link.fragment))
        return "](" + base + quote(path) + ("#" + link.fragment if link.fragment else "") + ")"

    return LINK.sub(pin, notes)


def validate_links(body, repository, tag, files):
    """Compare both the table and the complete staged body with the exact asset inventory."""
    base = f"https://github.com/{repository}/releases/download/{quote(tag, safe='')}/"
    expected = Counter(base + quote(name, safe="") for name in files)
    prefix, start, tail = body.partition("<!-- recordbox-downloads:start -->")
    block, end, _ = tail.partition("<!-- recordbox-downloads:end -->")
    if not start or not end:
        raise PackageError("Missing release download markers")
    if len(prefix + start + block + end) > PREVIEW_LIMIT:
        raise PackageError("The GitHub release preview clips the download table. Move the markers directly "
                           "below a shorter introduction or shorten the rendered table.")
    actual = Counter(m[1] for m in LINK.finditer(block) if DOWNLOAD.fullmatch(m[1]))
    if actual != expected or Counter(DOWNLOAD.findall(body)) != expected:
        raise PackageError("Release downloads must link to every expected archive, checksum and commit-log asset once "
                           "with no stale, extra or rolling download links")
    for match in LINK.finditer(body):
        check_url(match[1])


def check_url(url):
    if not url.startswith(("https://", "#")):
        raise PackageError(f"Unresolved release link: {url}")
    if re.match(r"https://github\.com/[^/]+/[^/]+/blob/[a-fA-F0-9]{7,39}/", url):
        raise PackageError(f"Pin the full commit ID in this release link: {url}")


def validate_history(repository, source=ROOT):
    """Check the curated files in CI's full clone, including notes for skipped releases."""
    version = (source / "VERSION").read_text(encoding="utf-8").strip()
    current = "v" + version
    tags = set(subprocess.check_output(
        ["git", "tag", "--list", "v*"], cwd=source, text=True, encoding="utf-8").splitlines())
    base = f"https://github.com/{repository}/"
    objects = set()
    for file in (source / "docs/releases").glob("*.md"):
        tag = "v" + file.stem
        text = file.read_text(encoding="utf-8")
        archived = "Archived milestone." in text
        if tag != current and tag not in tags and not archived:
            raise PackageError(f"{file.name}: missing tag {tag}. Mark an unpublished milestone as archived")
        if archived and DOWNLOAD.search(text):
            raise PackageError(f"{file.name}: archived milestones should link to the shipped release page")
        if DOWNLOAD.search(text):
            names = ([name for *_, name in release_archives(file.stem)]
                     + [name for *_, name in db_helper_kit.release_assets(file.stem)]
                     + [name for *_, name in installers.release_assets(file.stem)]
                     + ["SHA256SUMS", "COMMIT-LOG.txt"])
            validate_links(text, repository, tag, names)
        # Old guides may have moved on main. Resolve relative paths at the original tag.
        text = pin_guides(text, repository, tag, source if tag == current else None)
        for match in LINK.finditer(text):
            url = match[1]
            check_url(url)
            if not url.startswith(base):
                continue
            path = unquote(urlsplit(url.removeprefix(base)).path)
            if path.startswith("blob/"):
                _, ref, guide = path.split("/", 2)
                if ref != current:
                    objects.add(f"{ref}:{guide}")
            elif path.startswith("compare/"):
                objects.update(path.removeprefix("compare/").split("..."))
            elif path.startswith("releases/tag/"):
                objects.add(path.removeprefix("releases/tag/"))
    objects.discard(current)  # A version PR runs before the new tag exists.
    if not objects:
        return
    checked = subprocess.run(
        ["git", "cat-file", "--batch-check"], cwd=source, text=True, encoding="utf-8",
        input="\n".join(sorted(objects)) + "\n", check=True, capture_output=True)
    missing = [line for line in checked.stdout.splitlines() if line.endswith(" missing")]
    if missing:
        raise PackageError(f"Unknown release tags or missing guides: {', '.join(missing)}")
