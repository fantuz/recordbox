# Recordbox Windows x64 Setup

Setup is an additional distribution of the standard Windows x64 portable ZIP,
published with every release from 0.11.5 ([installers](../../docs/INSTALLERS.md)).
It does not rebuild or replace the executable, Windows ML runtime, ASIO
distribution notices, or other payload files. The build requires the trusted
archive digest, expected source commit, and successful native smoke artifact
for that same archive. It then uses the existing release verifier before
copying those files into the installer.

A Windows 10 or 11 x64 user can install without elevation or downloads. Setup
adds a Start Menu shortcut and a current-user Apps uninstall entry; it does
not start Recordbox. Files live in `%LOCALAPPDATA%\Programs\Recordbox`, the
same folder for every version.

Setup reads the current-user registration before it changes anything:

| Registered | Setup |
| --- | --- |
| Nothing | Installs, unless a Recordbox shortcut or a `recordbox.exe` it did not register is there (a portable copy is never overwritten). |
| An earlier version | Upgrades: runs that installation's own uninstaller in place (`Uninstall.exe /S _?=<folder>`), waits, then installs. |
| The same version | Repairs the same way. |
| A newer version | Refuses with exit code 3. Uninstall the newer version first. |
| An installer preview (a folder per version) | Refuses; uninstall the preview first. |

The earlier uninstaller deletes `recordbox.exe` first, so a running Recordbox
stops the upgrade before any file changes. It removes the registration only
after every packaged file, and Setup checks both before installing. Setup
registers before copying, so an interrupted installation can be repaired by
running Setup again or removed in **Settings → Apps**.

The uninstaller removes only packaged files and its own registration. It
does not touch the application data folder (`%APPDATA%\Recordbox`) or unrelated
files. If removal is interrupted by an in-use file, close Recordbox and run the
uninstaller again. The portable ZIP remains available for systems where
installing software is restricted. This code does not sign the installer;
follow your organisation's policy for unsigned software.

Exit codes in silent mode (`/S`): 0 installed, 1 not installed (the message
explains why), 3 a newer version is installed.

Example build:

```powershell
python packaging/windows_installer/build.py --archive Recordbox-0.11.5-windows-x86_64.zip --smoke-dir native-smoke --source-commit <commit> --version 0.11.5 --archive-sha256 <trusted-digest> --output dist
```

The builder looks for `makensis` on PATH, then in the usual Program Files
NSIS folders on Windows. Use `--makensis` to select a specific installed
compiler. NSIS on Linux compiles the same script (the tooling tests do). The
output is `Recordbox-<version>-windows-x86_64-setup.exe` and a matching
`.sha256` file.

`--upgrade-test` builds the upgrade check's earlier Setup instead:
`Recordbox-<previous>-upgrade-test-setup.exe` registers as the previous patch
(or minor/major) version and installs one extra file, `upgrade-test-previous-only.txt`.
It wraps the same verified payload and is never a release asset.

Test both only on a fresh Windows test account:

```powershell
powershell -NoProfile -File packaging/windows_installer/smoke.ps1 -Setup dist/Recordbox-0.11.5-windows-x86_64-setup.exe -Version 0.11.5 -PortableArchive Recordbox-0.11.5-windows-x86_64.zip -PreviousSetup upgrade/Recordbox-0.11.4-upgrade-test-setup.exe -PreviousVersion 0.11.4 -Evidence installer.json
```

The smoke installs the earlier Setup, upgrades over it and checks that the
extra file is gone, the payload is byte-for-byte the portable ZIP's and the
installed `--package-check` passes. The earlier Setup must then refuse with
exit code 3 and change nothing. Running Setup again must repair. Uninstall
must leave the synthetic profile, a marker in `%APPDATA%\Recordbox` and an
unrelated file in the installation folder. `-Evidence` writes
`installer.json` for release verification.
