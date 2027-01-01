# Security policy

## Supported release

Use the [latest stable Recordbox release](https://github.com/fantuz/recordbox/releases/latest) for security fixes. Fixes are developed on the default branch. Older releases remain available for rollback and comparison. Check the release or advisory for any fixes that were backported.

## Report a vulnerability privately

Use [Report a vulnerability](https://github.com/fantuz/recordbox/security/advisories/new) while signed in to GitHub. The repository has private reporting enabled. Include the affected Recordbox version, operating system, component and impact. A small generated fixture or sanitized log is useful. Keep any credentials, private databases, track paths and identifying logs out of the report. Use the [public issue tracker](https://github.com/fantuz/recordbox/issues) for ordinary bugs.

Maintainers can coordinate a fix and disclosure in a repository advisory. See [GitHub's private reporting guide](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately).

## Dependencies and trust boundaries

The build uses reviewed, locked Cargo dependencies and pinned GitHub Actions. CI compares new or changed RustSec advisories with a [reviewed baseline](.github/security/advisory-baseline.json). Dependabot monitors the repository dependency graph in addition to the [scheduled update configuration](.github/dependabot.yml). Report a suspected security issue even if automated checks are green. The [verification guide](docs/RELEASE-VERIFICATION.md) records the scope and limits of those checks.

- **Library and export.** A library, removable drive or import can contain untrusted data. Back up before using [desktop write-back](docs/LIBRARY-SYNC.md) or applying changes with [rekordbox-db-helper](docs/REKORDBOX-DB-HELPER.md). Use a disposable copy for diagnostics and verify that the selected library is the one you intend to modify.
- **Local network.** [PRO DJ LINK sharing](docs/PRO-DJ-LINK-LIBRARY.md) is opt-in. The bundled companion is pinned separately. Only share an export on an interface and network you intend to use.
- **macOS permission.** The app's Apple Events entitlement supports communication with Music for **Load iTunes**. Approve only the expected request. The bundled helper and Prolink companion do not request that entitlement. Reading an exported XML library does not require it.

Download from [official releases](https://github.com/fantuz/recordbox/releases), check the matching checksum and follow the [platform verification instructions](docs/RELEASE-VERIFICATION.md).
