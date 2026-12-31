# Install and first launch

Choose your package from the **Downloads** table on the [latest release](https://github.com/fantuz/recordbox/releases/latest). Check its SHA-256 digest against `SHA256SUMS`, then extract the whole archive or run the installer.

From 0.11.5 each release also offers a Windows x64 Setup (per user, no administrator rights, upgrades in place and keeps your library) and a disk image for each Mac. They install the same tested app as the ZIPs. Mac downloads up to 0.11.12 carry an ad-hoc seal without Apple notarization; from 0.11.13 a release can be [Developer ID signed and notarized](APPLE-SIGNING.md), and its notes say which. Windows downloads, including Setup, are unsigned, so SmartScreen may warn. [Installers](INSTALLERS.md) · [Runtime requirements and verification](BUILD-AND-PACKAGING.md)

## Start recordbox

| Platform | Start recordbox | STEMS processing |
| --- | --- | --- |
| macOS | Choose the Apple Silicon or Intel ZIP or disk image (DMG) for your Mac. Extract the ZIP and move `Recordbox.app` to Applications, or open the DMG and drag Recordbox onto Applications. The app runs without Rust or Homebrew. If macOS blocks the first launch, check the warning against [Apple’s instructions for opening a trusted app](https://support.apple.com/en-us/102445) and the [macOS first-launch guide](MACOS-FIRST-LAUNCH.md). | The standard app uses Metal when available. |
| Windows x64 | Run the Setup, then start Recordbox from the Start Menu, or run `recordbox.exe` from the extracted portable ZIP. Setup installs the standard Windows x64 ZIP's files; the CUDA 12 build is ZIP only. The Windows x64 executable links Steinberg ASIO under its GPLv3 option. Packaged runtimes retain their own notices. [Licences](LICENSING-AND-CREDITS.md) | The Windows x64 ZIP separates stems through Windows ML on Intel, AMD and recent NVIDIA GPUs (Windows 11 24H2 and later), with DirectML on AMD Radeon, and on the CPU otherwise. The CUDA 12 ZIP uses NVIDIA GPUs from the GeForce 10 / Quadro P series on any Windows 10 or 11. Not sure which one? Either ZIP says so in **Preferences → Extensions → STEMS → Download for this computer**, or run `recordbox.exe --package-check`. [Windows ML](WINML.md) · [CUDA and driver requirements](CUDA12.md) · [Radeon drivers](DIRECTML.md) · [Help benchmark STEMS](STEMS-BENCHMARKS.md) |
| Windows on Arm | Run `recordbox.exe` from the extracted ARM64 ZIP. | The ARM64 ZIP uses the CPU. An x64 ZIP started on an Arm PC points you to this one. |
| Linux x64 | Run `./recordbox` from the extracted tarball. See [Linux first launch](#linux-first-launch-including-xubuntu). | The Linux x64 tarball uses Vulkan alongside the CPU where a Vulkan GPU is present, and the CPU otherwise. The CUDA 12 tarball uses compatible NVIDIA GPUs. [CUDA setup](CUDA12.md) · [Vulkan setup](VULKAN.md) · [Help benchmark STEMS](STEMS-BENCHMARKS.md) |

Before a set, the [maximum performance checklist](PERFORMANCE-CHECKLIST.md) lists what to check on each system.

## Linux first launch (including Xubuntu)

Use the **standard Linux x64 TAR.GZ** first unless you know you need the NVIDIA CUDA build. In the extracted directory, open a terminal and run:

```sh
./recordbox --linux-runtime-check
./recordbox
```

The first command checks linked libraries and reports when no desktop session is visible. It does not open your library or test the GPU, audio device or file chooser. Keep the entire extracted directory together and run the top-level launcher, not `bin/recordbox`. If Linux reports a missing runtime or GLIBC version, compare the message with the linked requirements in `runtime-manifest.json` and the [Linux runtime notes](BUILD-AND-PACKAGING.md#package-a-build). Do not copy a system library from another distribution to get around a GLIBC mismatch.

Linux releases are the self-contained TAR.GZ archives. A Debian package is built only as a CI preview and is not a release download. For a launch report, include the archive name, Xubuntu version, desktop session type and the exact first error from the terminal, with personal paths removed.

To add Recordbox to the **Applications menu** on Xubuntu or another Linux desktop, keep the extracted folder in a permanent location and run `./recordbox --install-desktop-entry` there. This optional step uses Python 3 and needs no administrator rights. Run `./recordbox --remove-desktop-entry` from the same folder before moving it or switching builds. It removes only the matching shortcut. Your library and the application files stay in place.

On Linux, `./recordbox --disable-load` disables deck loading for the session. Use `./recordbox --disable-play` to browse and load tracks with audio playback and previews disabled. [Playback and analysis guide](PLAYBACK-PERFORMANCE.md)

For lower output latency on Linux, run `./tools/recordbox-linux-audio-check.sh` in the extracted folder. It changes nothing: it suggests a buffer size, Exclusive mode and optional system settings for your machine. [Linux low-latency guide](LINUX-LOW-LATENCY.md)

## App log

Open **Help → Open the App Log Folder** (**About recordbox** shows the folder too) to find `logs/recordbox.log` under `%APPDATA%\Recordbox` on Windows, `~/Library/Application Support/Recordbox` on macOS or `~/.local/share/Recordbox` on Linux. Review panic and device details before attaching a log to a bug report.

The log records startup, audio outputs, deck loads by track ID, stem separations, controllers, errors and memory use every minute. When available, startup details include the build's Git revision, CPU, usable RAM and Windows build. Each deck's start and stop is logged when it happens, and while anything plays a `state:` line follows every 30 seconds with the playing decks, the output's rate and buffer, and the overruns and lock timeouts since the previous line. With the NVIDIA OpenGL memory workaround in its muted mode, errors and warnings reported by the OpenGL driver are counted and logged once a minute. The logger keeps up to five files of 5 MiB each (25 MiB in all). It syncs ordinary entries to disk about once a second and warnings and errors at once. Queued messages can still be lost during a crash or power cut.

If recordbox did not close normally the last time its window was open (a crash, a forced quit, or the computer stopping), the next start logs a warning with the time of the last entry the previous session wrote. The entries before it show what recordbox was doing. Closing the window or quitting ends the session with `recordbox closed normally`. So does signing out, restarting or shutting down Windows (the preferences are saved and the library checkpointed as the session ends), and on Linux and macOS a SIGTERM or SIGHUP, which closes the window as an orderly exit.

A second copy exits if another process holds the data folder lock. If recordbox cannot use the lock file, it warns and starts without that protection.

For playback and batch-analysis timing, the source checkout includes a
[frame-stats report](FRAME-TIMING.md#check-frame-gaps-after-analysis-saves)
that compares update intervals without sharing track or file names.

## Homebrew on macOS

For a prebuilt app, install the binary cask. It does not require compiling Rust:

```sh
brew tap fantuz/recordbox https://github.com/fantuz/recordbox
brew install --cask fantuz/recordbox/recordbox-app
```

The binary cask downloads the release ZIP for your Mac and installs `Recordbox.app` in Applications. It installs that app unchanged, ad-hoc signed or notarized as the release is; for an ad-hoc build the usual [macOS first-launch guidance](MACOS-FIRST-LAUNCH.md) applies.

Already installed from a ZIP? If your app is identical to the cask's published bundle, use [Homebrew's adoption option](https://docs.brew.sh/Tips-and-Tricks#adopt-a-manually-installed-app-as-a-cask):

```sh
brew install --cask --adopt fantuz/recordbox/recordbox-app
```

If you have an older or changed bundle, quit Recordbox and move the app aside before installing the cask normally. Leave your separate Recordbox data folder, including the library, untouched.

The tap can briefly offer an older build than GitHub while both Mac install checks run. To see the version the tap currently offers, run `brew update` and `brew info --cask fantuz/recordbox/recordbox-app`. If the cask has not caught up, the [verified GitHub ZIP](https://github.com/fantuz/recordbox/releases/latest) is available separately.

If you prefer to build from source, install the Xcode Command Line Tools and use the formula. Allow time for the first build: it downloads the pinned Rust toolchain and compiles the app.

```sh
brew tap fantuz/recordbox https://github.com/fantuz/recordbox
brew install --verbose --build-from-source fantuz/recordbox/recordbox
recordbox
```

To open the Homebrew app in Finder, run `open "$(brew --prefix fantuz/recordbox/recordbox)/libexec/Recordbox.app"`. Homebrew applies a local ad-hoc signature. Use the Cargo instructions below when developing or testing a particular revision. [macOS distribution and notarization](BUILD-AND-PACKAGING.md#distributing-a-macos-app-to-djs)

## Build from source

Install Rust with rustup and the native prerequisites for your platform. The repository selects the toolchain used by CI. [Toolchain setup](../CONTRIBUTING.md#toolchain-and-dependencies) · [Build guide](BUILD-AND-PACKAGING.md)

```bash
git clone https://github.com/fantuz/recordbox.git
cd recordbox/app
cargo run --release --locked
```

## Upgrades and your library

Your library, settings, logs and analysis stay in your user data folder; installers and uninstallers leave it in place. Close every copy of Recordbox before upgrading and keep a separate backup of the library. [Upgrades, downgrades and your library](INSTALLERS.md#upgrades-downgrades-and-your-library) · [Recovery during a set](RECOVERY.md)
