## Downloads

Choose the installer for a typical Windows x64 or Mac installation. Use the archive for a portable copy, Windows on Arm or Linux. Check the filename against [SHA256SUMS]({download}/SHA256SUMS) before opening your download.

| Platform | Installer | Archive | STEMS and audio |
| --- | --- | --- | --- |
| Windows x64 | [Setup EXE]({download}/Recordbox-{version}-windows-x86_64-setup.exe) | [ZIP]({download}/Recordbox-{version}-windows-x86_64.zip) | Windows ML, DirectML and ASIO (GPLv3) |
| Windows on Arm | — | [ARM64 ZIP]({download}/Recordbox-{version}-windows-arm64.zip) | CPU STEMS |
| macOS Apple Silicon | [DMG]({download}/Recordbox-{version}-macos-arm64.dmg) | [ZIP]({download}/Recordbox-{version}-macos-arm64.zip) | Metal with CPU fallback |
| macOS Intel | [DMG]({download}/Recordbox-{version}-macos-x86_64.dmg) | [ZIP]({download}/Recordbox-{version}-macos-x86_64.zip) | Metal with CPU fallback |
| Linux x64 | — | [TAR.GZ]({download}/Recordbox-{version}-linux-x86_64.tar.gz) | Vulkan and CPU |

**Windows Setup** installs the standard x64 build for your account without administrator rights. It adds a Start Menu entry and uninstaller. Upgrading an existing Setup installation keeps your settings and library. Windows SmartScreen may flag the unsigned installer. [Installer guide]({docs}/INSTALLERS.md)

**macOS** users can drag Recordbox from the disk image to Applications, or extract the ZIP and move the same app there. {macos_note}

**Linux** users can run `./recordbox --install-desktop-entry` in the extracted folder to add the app to the applications menu. This optional step requires Python 3.

### Optional NVIDIA CUDA 12 builds

[Windows x64 ZIP with ASIO (GPLv3)]({download}/Recordbox-{version}-windows-x86_64-cuda12.zip) · [Linux x64 TAR.GZ]({download}/Recordbox-{version}-linux-x86_64-cuda12.tar.gz)

Check the [GPU and runtime requirements]({docs}/CUDA12.md) first. Missing NVIDIA libraries can prevent the Linux CUDA build from starting. On Windows x64, the standard build can help you choose. Open **Preferences → Extensions → STEMS → Download for this computer** or run `recordbox.exe --package-check`.

### Optional database helper

The separate `rekordbox-db-helper` checks AlphaTheta rekordbox’s `master.db` and reports missing tracks. Start with a read-only check. Before optimization, back up the library, close both apps and the rekordbox agent, and pause sync. Default compaction preserves existing planner statistics. The `targeted` profile is experimental and can change the database. Read the [helper guide]({docs}/REKORDBOX-DB-HELPER.md) before using it.

| Platform | Standalone helper |
| --- | --- |
| Windows x64 | [ZIP]({download}/rekordbox-db-helper-{version}-windows-x86_64.zip) |
| Windows Arm64 | [ZIP]({download}/rekordbox-db-helper-{version}-windows-arm64.zip) |
| macOS Apple Silicon | [ZIP]({download}/rekordbox-db-helper-{version}-macos-arm64.zip) |
| macOS Intel | [ZIP]({download}/rekordbox-db-helper-{version}-macos-x86_64.zip) |
| Linux x64 | [ZIP for library copies]({download}/rekordbox-db-helper-{version}-linux-x86_64.zip) |

Standard archives already include the helper in `extras/rekordbox-db-helper`, inside `Recordbox.app/Contents/Resources` on macOS. CUDA users can download the x64 helper separately. Scheduling scripts are available on Windows and macOS.

[Build and packaging guide]({docs}/BUILD-AND-PACKAGING.md) · [Source history]({download}/COMMIT-LOG.txt)
