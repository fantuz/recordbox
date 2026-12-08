# Installer previews

The native CI jobs can produce optional installer previews from the same
portable archive they already built and smoke-tested. This does not compile
Recordbox again. Preview artifacts are named `installer-preview-*` in the
workflow run and are **not** GitHub release assets. The checked portable
downloads and Homebrew install paths are unchanged.

| Preview | Scope | Native CI check |
| --- | --- | --- |
| Windows Setup | Standard Windows x64, per-user installation and Start Menu entry; no bundled downloader, services, or admin requirement | Compare the installed payload to the tested ZIP, run the installed app's package diagnostics, uninstall, and check that unrelated files and the synthetic library remain. |
| macOS disk image | One DMG per architecture; drag the existing signed app to Applications | Mount read-only, verify the app seal and confirm its files and symlinks match the tested bundle. |
| Debian package | Standard Linux amd64 package, built and exercised on Ubuntu 22.04 CI | Verify archive provenance and package architecture, extract the package, and run the extracted launcher in a temporary profile. |

The Windows preview is unsigned; it does not change Windows security settings
or guarantee SmartScreen reputation. Setup refuses to overwrite an existing
installation. The macOS preview retains the app's ad-hoc seal; it is not
Developer ID signed or notarized, and a DMG does not remove Gatekeeper checks.
There is no installer for Windows Arm64, CUDA, Linux Arm64 or RPM in this
preview. Treat other distributions and versions as unqualified.

The Windows workflow follows the archive-first packaging idea from
[OneTagger](https://github.com/fantuz/onetagger/blob/master/.github/workflows/build.yml),
with [Library Workbench's](https://github.com/fantuz/rekordbox-migration-helper/blob/main/packaging/installers/windows.iss)
per-user scope. The distro package is modeled on the separation between
archives and native packages in [DNSProxy](https://github.com/fantuz/DNSProxy/blob/master/packaging/README-packaging.md).
See [Microsoft’s SmartScreen guidance](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation)
and [Apple’s notarization guidance](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
before promoting previews to ordinary downloads.
