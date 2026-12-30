# Installers

From 0.11.5 every release publishes a Windows x64 Setup and one macOS disk
image per architecture beside the portable archives. Each installer wraps the
exact archive that native CI built and smoke-tested for that release. It does
not compile Recordbox again. Each installer is listed in `SHA256SUMS` and the
release's Downloads table. Release verification refuses to publish a release
without them. The portable ZIPs and TAR.GZ archives and the Homebrew cask and
formula are unchanged.

| Download | What it does | Checked in native CI before each release |
| --- | --- | --- |
| `Recordbox-<version>-windows-x86_64-setup.exe` | Installs Recordbox for the current user in `%LOCALAPPDATA%\Programs\Recordbox`, without administrator rights, downloads, services or a bundled updater. Adds a Start Menu entry and an uninstaller in **Settings → Apps**. Upgrades an earlier Setup installation in place. | The installed files equal the tested ZIP. The installed app's `--package-check` runs. An upgrade over a simulated earlier installation removes a file that only the earlier version shipped. The earlier Setup then refuses to downgrade. Running the same Setup again repairs the installation. Uninstall removes only packaged files and the registration. The synthetic library, a marker in the default data folder and an unrelated file in the installation folder remain. |
| `Recordbox-<version>-macos-arm64.dmg`, `Recordbox-<version>-macos-x86_64.dmg` | Holds the same `Recordbox.app` as that Mac's ZIP, with the same seal, and an Applications shortcut: drag the app onto it. | Mounted read-only, the app passes `codesign --verify --deep --strict`. In a notarized release the image is Developer ID signed, notarized and stapled too. Its files, bytes and modes equal the tested ZIP. The image must contain the Applications link. |

## Upgrades, downgrades and your library

Your library, settings, logs and analysis stay in your user data folder
(`%APPDATA%\Recordbox` on Windows, `~/Library/Application Support/Recordbox`
on macOS). No installer or uninstaller changes it.

**Windows.** Close Recordbox and run the newer Setup. Setup runs the installed
version's own uninstaller first, which removes exactly the files that version
installed, then installs the new files into the same folder. If Recordbox is
still open, Setup stops before changing anything and asks you to close it. If
another file is in use (for example a running Pro DJ Link companion), Setup
stops with the earlier version still registered. Close it and run Setup again
to finish. Pins,
the Start Menu entry and Windows Firewall rules for `recordbox.exe` keep
working, because the path stays the same. Running the same version's Setup again
repairs the installation. An older Setup refuses to replace a newer version
(exit code 3 in silent mode). To go back, uninstall Recordbox in **Settings →
Apps** first. Your library is kept. Silent installation is `Setup.exe /S`.

An installer preview from a CI artifact (before 0.11.5) used a folder per
version. Setup asks you to uninstall such a preview first. A portable copy in
`%LOCALAPPDATA%\Programs\Recordbox` without a Setup registration is never
overwritten.

**macOS.** Quit Recordbox, open the newer disk image and drag the app to
Applications, replacing the older copy.

## Limits

- The Windows Setup is **unsigned**. Windows SmartScreen may warn about an
  unrecognized app. Setup does not change Windows security settings. Verify the
  download against `SHA256SUMS` before choosing to run it.
- Up to 0.11.12 the Mac app keeps its ad-hoc seal: it is **not Developer ID signed
  or notarized**, and the disk image does not remove Gatekeeper checks. Follow the
  [first-launch guide](MACOS-FIRST-LAUNCH.md). From 0.11.13 a release can be
  [signed and notarized](APPLE-SIGNING.md); its notes say which. macOS still asks
  once before opening a notarized app downloaded from the internet.
- There is no installer for Windows on Arm, the CUDA 12 builds or Linux. Use
  their portable archives. The CUDA 12 and Windows on Arm ZIPs can be extracted
  anywhere and do not interact with a Setup installation.
- The Linux amd64 Debian package remains a **CI preview** (`installer-preview-*`
  workflow artifact, Ubuntu 22.04). It is not a release download. Treat other
  distributions and versions as unqualified.

## How it is built and verified

The native package jobs build the installers from the smoke-tested archive in
the same job ([Windows builder](../packaging/windows_installer/README.md),
`packaging/build_macos_dmg.py`). Each job writes `installer.json` into its
smoke evidence. The file records the installer and archive digests, source
commit, version and every check it passed. The Mac evidence also records a
digest of the app on the mounted image. `packaging/prepare_release.py` verifies
each archive first, then binds each installer to it: the checksum sidecar, the
installer format (an NSIS Windows executable, a UDIF disk image), the evidence
digests and checks. For the Mac it recomputes the app digest from the verified
ZIP. The Mac evidence also says whether the disk image is `unsigned` (ad-hoc
builds) or `developer-id`, with Apple's accepted, stapled notarization; a build
that wanted the Developer ID refuses a disk image without it, as it refuses an
ad-hoc ZIP ([Developer ID signing](APPLE-SIGNING.md), #315). `packaging/installers.py` holds the first installer release and the asset
names. Releases before it keep exactly their published assets. The publisher and
the Homebrew pin require the complete asset set.

Before 0.11.5 the same jobs upload the installers only as `installer-preview-*`
workflow artifacts.

The Windows packaging follows the archive-first idea from
[OneTagger](https://github.com/fantuz/onetagger/blob/master/.github/workflows/build.yml),
with [Library Workbench's](https://github.com/fantuz/rekordbox-migration-helper/blob/main/packaging/installers/windows.iss)
per-user scope. The distro package preview is modeled on the separation between
archives and native packages in [DNSProxy](https://github.com/fantuz/DNSProxy/blob/master/packaging/README-packaging.md).
Signing on Windows would need [SmartScreen reputation](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation)
and an Authenticode certificate. On macOS, Developer ID signing and Apple's
[notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)
are described in [Developer ID signing and notarization](APPLE-SIGNING.md).
