# Recordbox Windows x64 Setup

Setup is an additional distribution of the standard Windows x64 portable ZIP.
It does not rebuild or replace the executable, Windows ML runtime, ASIO
distribution notices, or other payload files. The build requires the trusted
archive digest, expected source commit, and successful native smoke artifact
for that same archive. It then uses the existing release verifier before
copying those files into the installer.

A Windows 10 or 11 x64 user can install without elevation or downloads. Setup
adds a Start Menu shortcut and a current-user Apps uninstall entry; it does
not start Recordbox. Files live in
`%LOCALAPPDATA%\Programs\Recordbox\<version>`. Close Recordbox and remove the
older installation before running a newer Setup. If removal is interrupted by
an in-use file, close Recordbox and run the installed uninstaller again.
The uninstaller removes only packaged files and its own registration. It
does not touch the application data folder or unrelated files. The portable
ZIP remains available for systems where installing software is restricted.
This code does not sign the installer; follow your organisation's policy for
unsigned software.

Example build:

```powershell
python packaging/windows_installer/build.py --archive Recordbox-0.10.1-windows-x86_64.zip --smoke-dir native-smoke --source-commit <commit> --version 0.10.1 --archive-sha256 <trusted-digest> --output dist
```

The builder looks for `makensis` on PATH, then in the usual Program Files
NSIS folders on Windows. Use `--makensis` to select a specific installed
compiler. The output is `Recordbox-<version>-windows-x86_64-setup.exe` and a
matching `.sha256` file. Test the installer only on a fresh Windows test
account:

```powershell
powershell -NoProfile -File packaging/windows_installer/smoke.ps1 -Setup dist/Recordbox-0.10.1-windows-x86_64-setup.exe -Version 0.10.1 -PortableArchive Recordbox-0.10.1-windows-x86_64.zip
```

The smoke verifies byte-for-byte identity with the portable payload, tests
the installed `--package-check`, then uninstalls and checks that synthetic
profile data and an unrelated local file survive.
