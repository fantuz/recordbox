# recordbox

<!-- project-badges:start -->
<p align="center">
  <a href="https://github.com/fantuz/recordbox/actions/workflows/build.yml?query=branch%3Amain"><img src="https://github.com/fantuz/recordbox/actions/workflows/build.yml/badge.svg?branch=main" alt="Build and package on main" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/actions/workflows/github-code-scanning/codeql?query=branch%3Amain"><img src="https://github.com/fantuz/recordbox/actions/workflows/github-code-scanning/codeql/badge.svg?branch=main" alt="CodeQL analysis on main" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/github/v/release/fantuz/recordbox?label=release" alt="Latest stable release" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/github/release-date/fantuz/recordbox?label=released" alt="Date of the latest stable release" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/releases"><img src="https://img.shields.io/github/downloads/fantuz/recordbox/total?label=downloads" alt="GitHub release downloads" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/commits/main"><img src="https://img.shields.io/github/last-commit/fantuz/recordbox/main?label=last%20commit" alt="Last commit on main" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/stargazers"><img src="https://img.shields.io/github/stars/fantuz/recordbox?style=flat" alt="Stars on the recordbox fork" height="20"></a>
  <br>
  <a href="docs/LICENSING-AND-CREDITS.md"><img src="https://img.shields.io/badge/Recordbox_source-MIT-blue" alt="Recordbox source: MIT; see third-party and distribution notices" height="20"></a>
  <a href="docs/LICENSING-AND-CREDITS.md#project-and-distribution"><img src="https://img.shields.io/badge/packages%20include-GPL%20%7C%20LGPL%20%7C%20OFL%20parts-blue" alt="Packages also carry separately licensed GPL, LGPL and OFL parts with their notices" height="20"></a>
  <a href="app/Cargo.toml"><img src="https://img.shields.io/badge/built%20with-Rust-555555?logo=rust" alt="Built with Rust" height="20"></a>
  <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/toolchain-1.100.0-555555?logo=rust" alt="Pinned Rust toolchain 1.100.0, as in rust-toolchain.toml" height="20"></a>
  <a href="CONTRIBUTING.md#local-checks"><img src="https://img.shields.io/badge/rustfmt-enforced%20in%20CI-555555" alt="CI fails on any rustfmt change" height="20"></a>
  <br>
  <a href="#running-it"><img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-507269" alt="macOS, Windows and Linux packages" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/badge/arm64-macOS%20%7C%20Windows-507269" alt="Native arm64 packages for macOS and Windows" height="20"></a>
  <a href="docs/INSTALLERS.md"><img src="https://img.shields.io/badge/installers-Windows%20Setup%20%7C%20macOS%20DMG-507269" alt="Windows Setup and macOS disk image installers" height="20"></a>
  <br>
  <a href="#homebrew-on-macos"><img src="https://img.shields.io/badge/Homebrew-cask%20%7C%20formula-FBB040?logo=homebrew" alt="Install recordbox using Homebrew" height="20"></a>
  <a href="docs/USB-COMPATIBILITY.md"><img src="https://img.shields.io/badge/USB-export%20compatibility-365aa2" alt="Check USB export compatibility with your player" height="20"></a>
  <a href="docs/studies/midi-replay/README.md"><img src="https://img.shields.io/badge/MIDI-replay%20benchmarks-507269" alt="MIDI input and controller feedback benchmarks" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/issues"><img src="https://img.shields.io/github/issues/fantuz/recordbox" alt="Open issues in fantuz/recordbox" height="20"></a>
  <a href="https://github.com/fantuz/recordbox/pulls"><img src="https://img.shields.io/github/issues-pr/fantuz/recordbox" alt="Open pull requests in fantuz/recordbox" height="20"></a>
</p>
<!-- project-badges:end -->

recordbox is an open-source desktop app for preparing DJ sets. Organise and analyse your music, rehearse a mix across decks, and export playlists for CDJ/XDJ players that read the classic Device Library format.

This is the **fantuz/recordbox** fork of Adam Sardo’s original macOS app. It builds on his work on the music library, track analysis and USB export. [Original project](https://github.com/adamsardo/recordbox)

> **Not affiliated with AlphaTheta or Pioneer DJ.** rekordbox is a trademark of AlphaTheta Corporation. This is an independent project that uses rekordbox's preparation workflow as the reference for how things should behave.
>
> — Adam Sardo, [original project notice](https://github.com/adamsardo/recordbox/blob/fcffc8d3733f7eba0f1545344d36b99572e2800d/README.md#L5)

<p align="center">
  <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/badge/Download-latest%20release-2e7d32?style=for-the-badge&logo=github" alt="Download the latest recordbox release" height="32"></a>
  <br>
  <a href="#running-it">Installation details</a> · <a href="docs/MACOS-FIRST-LAUNCH.md">First launch on macOS</a> · <a href="https://github.com/fantuz/recordbox/releases">All releases</a>
</p>

<p align="center">
  <img src="docs/images/export-prepare.png" alt="recordbox EXPORT view: a demo track with hot cues A–D on its beat grid, above a rated and colour-tagged collection" width="900">
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/images/search-fields.png" alt="The browser search box filtering the collection with bpm:120-126 key:~8A -genre:breaks"></td>
    <td width="50%"><img src="docs/images/plan-mix-order.png" alt="Plan Mix Order preview listing each transition's score, tempo change and key move"></td>
  </tr>
  <tr>
    <td align="center"><sub><b>Search by field.</b> <code>bpm:120-126 key:~8A -genre:breaks</code> keeps tracks you can mix with an 8A track.</sub></td>
    <td align="center"><sub><b>Plan Mix Order.</b> Orders a playlist by tempo, key and sound, and explains each transition.</sub></td>
  </tr>
</table>

<sub>Screenshots of recordbox 0.9.17 on Linux, with its original synthetic demo loops. Regenerate them with <code>PREPDECK_SHOT_EXTRA=1 PREPDECK_SHOT_VIEW=hotcue recordbox --screenshot FILE</code>. Use the <code>query</code> or <code>mixplan</code> view for the other two.</sub>

## Project scope

recordbox focuses on local libraries and audio files you own or have permission to use. Streaming-service integration is outside this fork’s roadmap. Dropbox and Google Drive are possible future options for accessing a DJ’s own files. Today, audio from those services needs to be available on the local filesystem.

The deck layouts and preparation controls draw on rekordbox’s visual style and workflows. recordbox implements them in Rust. Its compatibility work draws on public file-format research, tests with exported libraries, and reverse engineering of behavior such as MP3 cue timing and audio effects. The optional high-precision beat-grid analyzer reads model weights from a local rekordbox installation. [USB format sources](docs/USB-COMPATIBILITY.md#what-the-files-contain) · [MP3 timing](app/src/analysis/mp3_timebase.rs) · [Effect implementation](app/src/fx_spiral.rs) · [Beat-grid model reader](app/src/analysis/rb_hp_net.rs)

## Running it

Choose your package from the **Downloads** table on the latest release. Check its SHA-256 digest against `SHA256SUMS`, then extract the whole archive or run the installer.
From 0.11.5 each release also offers a Windows x64 Setup (per user, no administrator rights, upgrades in place and keeps your library) and a disk image for each Mac. They install the same tested app as the ZIPs. Mac downloads up to 0.11.12 carry an ad-hoc seal without Apple notarization; from 0.11.13 a release can be [Developer ID signed and notarized](docs/APPLE-SIGNING.md), and its notes say which. Windows downloads, including Setup, are unsigned, so SmartScreen may warn. [Latest release and downloads](https://github.com/fantuz/recordbox/releases/latest) · [Installers](docs/INSTALLERS.md) · [Runtime requirements and verification](docs/BUILD-AND-PACKAGING.md)

| Platform | Start recordbox | STEMS processing |
| --- | --- | --- |
| macOS | Choose the Apple Silicon or Intel ZIP or disk image (DMG) for your Mac. Extract the ZIP and move `Recordbox.app` to Applications, or open the DMG and drag Recordbox onto Applications. The app runs without Rust or Homebrew. If macOS blocks the first launch, check the warning against [Apple’s instructions for opening a trusted app](https://support.apple.com/en-us/102445). | The standard app uses Metal when available. |
| Windows x64 | Run the Setup, then start Recordbox from the Start Menu, or run `recordbox.exe` from the extracted portable ZIP. Setup installs the standard Windows x64 ZIP's files; the CUDA 12 build is ZIP only. The Windows x64 executable links Steinberg ASIO under its GPLv3 option. Packaged runtimes retain their own notices. [Licences](docs/LICENSING-AND-CREDITS.md) | The Windows x64 ZIP separates stems through Windows ML on Intel, AMD and recent NVIDIA GPUs (Windows 11 24H2 and later), with DirectML on AMD Radeon, and on the CPU otherwise. The CUDA 12 ZIP uses NVIDIA GPUs from the GeForce 10 / Quadro P series on any Windows 10 or 11. Not sure which one? Either ZIP says so in **Preferences → Extensions → STEMS → Download for this computer**, or run `recordbox.exe --package-check`. [Windows ML](docs/WINML.md) · [CUDA and driver requirements](docs/CUDA12.md) · [Radeon drivers](docs/DIRECTML.md) · [Help benchmark STEMS](docs/STEMS-BENCHMARKS.md) |
| Windows on Arm | Run `recordbox.exe` from the extracted ARM64 ZIP. | The ARM64 ZIP uses the CPU. An x64 ZIP started on an Arm PC points you to this one. |
| Linux x64 | Run `./recordbox` from the extracted tarball. | The Linux x64 tarball uses Vulkan alongside the CPU where a Vulkan GPU is present, and the CPU otherwise. The CUDA 12 tarball uses compatible NVIDIA GPUs. [CUDA setup](docs/CUDA12.md) · [Vulkan setup](docs/VULKAN.md) · [Help benchmark STEMS](docs/STEMS-BENCHMARKS.md) |

### Linux first launch (including Xubuntu)

Use the **standard Linux x64 TAR.GZ** first unless you know you need the NVIDIA CUDA build. In the extracted directory, open a terminal and run:

```sh
./recordbox --linux-runtime-check
./recordbox
```

The first command checks linked libraries and reports when no desktop session is visible. It does not open your library or test the GPU, audio device or file chooser. Keep the entire extracted directory together and run the top-level launcher, not `bin/recordbox`. If Linux reports a missing runtime or GLIBC version, compare the message with the linked requirements in `runtime-manifest.json` and the [Linux runtime notes](docs/BUILD-AND-PACKAGING.md#package-a-build). Do not copy a system library from another distribution to get around a GLIBC mismatch.

Linux releases are the self-contained TAR.GZ archives. A Debian package is built only as a CI preview and is not a release download. For a launch report, include the archive name, Xubuntu version, desktop session type and the exact first error from the terminal, with personal paths removed.

To add Recordbox to the **Applications menu** on Xubuntu or another Linux desktop, keep the extracted folder in a permanent location and run `./recordbox --install-desktop-entry` there. This optional step uses Python 3 and needs no administrator rights. Run `./recordbox --remove-desktop-entry` from the same folder before moving it or switching builds. It removes only the matching shortcut. Your library and the application files stay in place.

On Linux, `./recordbox --disable-load` disables deck loading for the session. Use `./recordbox --disable-play` to browse and load tracks with audio playback and previews disabled. [Playback and analysis guide](docs/PLAYBACK-PERFORMANCE.md)

For lower output latency on Linux, run `./tools/recordbox-linux-audio-check.sh` in the extracted folder. It changes nothing: it suggests a buffer size, Exclusive mode and optional system settings for your machine. [Linux low-latency guide](docs/LINUX-LOW-LATENCY.md)

### App log

Open **Help → Open the App Log Folder** to find `logs/recordbox.log` under `%APPDATA%\Recordbox` on Windows, `~/Library/Application Support/Recordbox` on macOS or `~/.local/share/Recordbox` on Linux. Review panic and device details before attaching a log to a bug report.

The log records startup, audio outputs, deck loads by track ID, stem separations, controllers, errors and memory use every minute. When available, startup details include the build's Git revision, CPU, usable RAM and Windows build. Each deck's start and stop is logged when it happens, and while anything plays a `state:` line follows every 30 seconds with the playing decks, the output's rate and buffer, and the overruns and lock timeouts since the previous line. With the NVIDIA OpenGL memory workaround in its muted mode, errors and warnings reported by the OpenGL driver are counted and logged once a minute. The logger keeps up to five files of 5 MiB each (25 MiB in all). It syncs ordinary entries to disk about once a second and warnings and errors at once. Queued messages can still be lost during a crash or power cut.

If recordbox did not close normally the last time its window was open (a crash, a forced quit, or the computer stopping), the next start logs a warning with the time of the last entry the previous session wrote. The entries before it show what recordbox was doing. Closing the window or quitting ends the session with `recordbox closed normally`. So does signing out, restarting or shutting down Windows (the preferences are saved and the library checkpointed as the session ends), and on Linux and macOS a SIGTERM or SIGHUP, which closes the window as an orderly exit.

A second copy exits if another process holds the data folder lock. If recordbox cannot use the lock file, it warns and starts without that protection.

For playback and batch-analysis timing, the source checkout includes a
[frame-stats report](docs/FRAME-TIMING.md#check-frame-gaps-after-analysis-saves)
that compares update intervals without sharing track or file names.

### Homebrew on macOS

For a prebuilt app, install the binary cask. It does not require compiling Rust:

```sh
brew tap fantuz/recordbox https://github.com/fantuz/recordbox
brew install --cask fantuz/recordbox/recordbox-app
```

The binary cask downloads the release ZIP for your Mac and installs `Recordbox.app` in Applications. It installs that app unchanged, ad-hoc signed or notarized as the release is; for an ad-hoc build the usual [macOS first-launch guidance](docs/MACOS-FIRST-LAUNCH.md) applies.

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

To open the Homebrew app in Finder, run `open "$(brew --prefix fantuz/recordbox/recordbox)/libexec/Recordbox.app"`. Homebrew applies a local ad-hoc signature. Use the Cargo instructions below when developing or testing a particular revision. [macOS distribution and notarization](docs/BUILD-AND-PACKAGING.md#distributing-a-macos-app-to-djs)

## Prepare and play

- **Adjust the interface.** EXPORT and PERFORMANCE offer a Light appearance and a detachable library. Choose Full, Reduced or Off under **Preferences → Advanced → Others → recordbox → Interface motion**. [Interface behavior and measurements](docs/UPSTREAM-INTEGRATION.md#interface-motion-from-ef454ed)
- **Build a collection.** Import local tracks and folders, M3U playlists or a rekordbox XML collection. Rate and tag tracks, organise playlists, and back up or restore your recordbox library. **File → Import → Watch Folders…** imports new files from chosen folders automatically. With **Track → Write Tag Edits to Files** on, edits to titles, artists, genres, BPM, key and other standard fields are also written to the audio files.
- **Search by field.** Type `bpm:120-128 key:~8A -genre:house` in the browser search box to combine tempo ranges, compatible keys and exclusions with ordinary words. Hover the box for every field.
- **Lighten the scrolling waveform.** In **Preferences → View → Waveform**, choose **Balanced** or **Fast** under **Scrolling waveform detail** to draw wider peak-preserving columns. Keep **Detailed** for the original view. Lower **Playback animation** to 30 frames/s to also cut redraws. These settings do not change audio quality or exported waveform data.
- **Get the most from your computer.** The [maximum performance checklist](docs/PERFORMANCE-CHECKLIST.md) lists what to check before every set on Windows, macOS and Linux, deeper system settings with what each costs and how to undo it, and how to confirm the result with the audio-load bar, **Check buffer size…** and the app log.
- **Prepare a track in EXPORT.** Analyse BPM, key and waveforms, edit the beat grid, and set loops, memory cues and hot cues. New analysis uses the Rekordbox-compatible beat detector. Choose **recordbox classic** in **Preferences → Analysis → Beat grid estimator** to use the earlier detector. Optional high-precision refinement works with either choice.
  By default, press **1–8** to set or recall hot cues A–H. Hold **Shift** and press the same number to clear that slot.
- **Prepare phrases.** The beat grid places beats and bar downbeats in time. Phrase analysis groups those beats into musical sections. Select **Rekordbox-compatible** or **recordbox classic** under **Preferences → Analysis → Phrase estimator**. Compatible imported phrase data can retain the original section labels. Local analysis results depend on the recording and the grid. [Beat and phrase compatibility](docs/ANLZ-IMPORT-INTEGRITY.md)
- **Mix in PERFORMANCE.** Open **MIDI → Controller setup** to inspect a folder of local mappings or automatically select a built-in test profile when a controller connects. Profiles include the DDJ-200, DDJ-400, DDJ-800, DDJ-1000, DDJ-GRV6, XDJ-RX3, OPUS-QUAD, Hercules DJControl Instinct P8, the original DJControl Inpulse 200, the original DJ Console Rmx and, over direct USB, the first Traktor Kontrol X1. The [controller library's source inventory](docs/CONTROLLER-LIBRARY.md) lists <!-- controller-inventory:start -->119 entries (105 device profiles and 14 templates)<!-- controller-inventory:end -->, including mappings authored from AlphaTheta's published MIDI message lists (among them the DDJ-SX, SR, SZ, RZ and RR families, the DDJ-SB3, the DDJ-SP1, XP1 and XP2 pad controllers, the XDJ-RX, RX2 and RR and the DJM-S7, S9 and S11), opt-in templates such as the Korg SQ-1 and [NTS-3](docs/NTS-3-MIDI.md), and conversions from Mixxx (GPL-2.0-or-later). Device profiles are matched by MIDI port name; general-purpose templates have to be chosen explicitly. You can customize the result with MIDI Learn. The decks support jog and pad feedback, Beat FX, Sound Color FX and headphones monitoring. PERFORMANCE snaps controls immediately and gives the audio callback extra headroom after a missed deadline. [DDJ-GRV6](docs/studies/DDJ-GRV6.md) · [XDJ-RX3](docs/studies/XDJ-RX3.md) · [OPUS-QUAD](docs/studies/OPUS-QUAD.md) · [Pioneer DJM USB MIDI](docs/DJM-MIDI.md) · [Hercules profiles](docs/studies/HERCULES-MIDI.md) · [Rmx direct HID input](docs/studies/HERCULES-MIDI.md#direct-hid-input) · [Traktor Kontrol X1 over USB](docs/studies/TRAKTOR-KONTROL-X1.md) · [Controller feedback](docs/studies/CONTROLLER-FEEDBACK.md) · [Playback performance](docs/PLAYBACK-PERFORMANCE.md)
- **Find the recording controls.** In PERFORMANCE, the top-left buttons show Effects, optional Groove Circuit, Mix Point Link, Sampler, Mixer and Recording. A blue tile with a short line below it means its panel is open. Use the circle to show or hide Recording. An amber dot means it is waiting for audio and a red dot means it is recording. Hiding the controls leaves recording or standby active. In Browse, return to a deck layout to see the controls.
- **Navigate MIDI with the keyboard.** Up and Down select a mapping, Home and End jump to the first and last rows, and Left and Right switch tabs. Escape dismisses the current layer, including an active Learn session, before closing MIDI. The main library keeps its selection while you navigate MIDI.
- **Give a list more room.** Drag the lower-right corner to resize a window. In MIDI, Controller setup and the larger review windows, click the green square button or double-click the title bar to fill the available space. Repeat to restore the previous position and size. Collection cleanup has the same green button beside its heading.
- **Check a MIDI map before connecting.** Run `recordbox --midi-coverage FILE` for row-by-row inputs and outputs, with the reason for each row recordbox leaves unbound; rows that rekordbox itself gives no function, or that set up the hardware, are counted apart as not applicable. Use `recordbox --midi-coverage-summary FILE [FILE ...]` for a JSON comparison. Both commands work offline, including with just the standalone executable. [Factory mapping comparison](docs/studies/CONTROLLER-MAPPING-COVERAGE.md)
- **Check a connected controller.** In **MIDI → Controller Setup**, select **Check this input** to see what Play, Cue, jog and touch reach on a stopped or empty deck. The Inpulse 500 can report its rim and platter separately; the MC7000 adds four-deck jog and touch rows. [Controller checks](docs/CONTROLLER-JOGS.md)
- **Check a DVS recording.** In **Preferences → DVS**, inspect a short stereo control-signal WAV for routing or level problems without opening an audio device. This does not enable live deck control. [DVS input guide](docs/DVS-INPUT-CHECK.md)
- **Edit an arrangement.** Use the EDIT timeline to arrange, audition and render a local track. WAV, AIFF and FLAC are available across platforms. M4A uses the macOS AAC encoder.
- **Use the library on a second screen.** The overlapping-windows button at the far right of the top bar detaches the library browser. Your playlist, search, selection and scroll position follow it. Close the library window to reattach it.
  **F11** toggles fullscreen for both windows together. **Space** plays or pauses the active deck when you’re outside a text field.
- **Mix with a guest on the LAN.** Click **EXPORT ▼** or **PERFORMANCE ▼** at the upper left and choose **LAN Mix…**. One guest sends stereo master audio over a trusted local network and cues locally. The host controls the guest's level, mute and receive buffer, which adapts to the link. Use wired Ethernet for live sets. [Setup and latency checks](docs/LAN-MIX.md)
- **Find tracks for a mix.** **Related Tracks** filters the collection or a playlist using your saved criteria. **Track Suggestion** ranks eligible tracks using tempo, key, waveform and catalog evidence. Two different recordings on the same verified release can surface together. A verified credit can also connect tracks with an empty library Artist. Hover a suggestion to see why it ranked. **Plan Mix Order…** on a playlist's right-click menu orders the playlist by tempo, key and sound and saves the result as a new playlist.
- **Identify and check selected tracks.** Select up to 100 tracks and choose **Look up related track tags…**. Use **Choose OneTagger CLI…** to select the OneTagger 2.6.9 executable. On Mac, extract the notarized `-cli.zip` for Apple Silicon or Intel and stay online for its first check. Review the artist and full mix title before approving a lookup. You can also read embedded tags, check the whole audio file, or opt in to Shazam fingerprint recognition. **Check saved beat grids** shows readable anchors, BPM and key. Catalog lookups save their sources in the active recordbox library. [OneTagger 2.6.9 CLI downloads](https://github.com/fantuz/onetagger/releases/tag/v2.6.9)
- **Choose lookup services.** OneTagger supports MusicBrainz, US and UK iTunes, Deezer, Discogs, Beatport, Jamendo and Spotify’s US catalog in recordbox. Expand **Set up additional catalog services** for credential requirements. **Select all configured services** searches those catalogs for the approved artist and full title. [Catalog setup and source fields](https://github.com/fantuz/onetagger/blob/v2.6.9/docs/provider-api-capabilities.md#recording-metadata-for-related-track-software)
- **Check this computer’s hardware setup.** On first launch of a new version, recordbox checks the CPU, memory and available acceleration. **Preferences → Analysis** shows the automatic worker limit and **Extensions → STEMS** shows the backend and its availability. [Hardware setup and analysis workers](docs/PLAYBACK-PERFORMANCE.md#hardware-setup)
- **Separate a track into STEMS.** In **Preferences → Extensions → STEMS**, download HTDemucs for speed or HTDemucs fine-tuned for sound quality. Both save drums, bass, instruments and vocals as four stereo parts. Completed separations are available across decks and restarts. The checkpoints are optional research downloads, not covered by the Demucs code licence or included in the archives. [Model provenance](docs/LICENSING-AND-CREDITS.md#models-compatibility-research-and-test-fixtures)
  In **Export → Dual Player**, each deck has its own **STEMS** control. Request A and B in either order. One full separation runs at a time, and the other deck can play while its request waits.
  Saved parts from both models share a **50 GB** budget by default. Every save leaves at least **10% free on the cache drive**, including when **Keep all saved stems** is selected. [STEMS storage and backups](docs/LIBRARY-SYNC.md#how-much-separation-is-saved)
- **Export vocals or an instrumental.** Use **Track → Export Stems** to make a new local audio file from a separation and add it to your collection with its cues and grid. Choose WAV, FLAC or AIFF for lossless output. The first export shows the destination and playlist option. [Export behavior and format support](docs/UPSTREAM-INTEGRATION.md#exporting-vocals-and-instrumentals)

If an imported MP3 cue sounds early or late, you can audition the same timestamp using a separate collection. [Compare MP3 cue timing](docs/PLAYBACK-PERFORMANCE.md#auditioning-rekordbox-mp3-timing) · [Integration report and measurements](docs/UPSTREAM-INTEGRATION.md)

## Working with AlphaTheta libraries and USB drives

Library preparation runs locally without an account. recordbox saves routine edits in its own `library.db` and displays its path in the collection footer.
Desktop sync reads the original audio files without modifying them. Use the sync arrows at the lower left to review the source, destination and direction.

- **Import · AlphaTheta Rekordbox → recordbox** reads a private snapshot of the installed desktop `master.db` and its write-ahead log. It imports locally accessible tracks and their preparation data into recordbox. Each sync rebuilds the imported playlist folder.
- **Write back · recordbox → AlphaTheta Rekordbox** is a pilot for recognised local desktop libraries. Try it with a disposable local profile first. Import to establish a baseline, then review eligible changes to ratings, BPM, key, existing cues and beat grids.
  Resize the review window and its columns for long paths. Choose 20, 50 or 100 changes per page. Review can include eligible changes selected on several pages. Hide blocked rows to focus on eligible edits. A blocked ANLZ sidecar shows the native registration fields that need attention. The local grid stays in recordbox.
  Close AlphaTheta Rekordbox and its agent before applying changes. Each write-back preview starts with **Keep a recovery backup** checked. You can clear it for that operation. The final review shows the destination, the selected changes and whether a recovery copy will be kept. For newly created or retimed cues, use collection XML export. [Supported edits, limits and recovery](docs/LIBRARY-SYNC.md) · [ANLZ import compatibility](docs/ANLZ-IMPORT-INTEGRITY.md)

For **USB export**, select tracks in the collection and click **USB export…** in the EXPORT toolbar. Review the tracks, choose a destination and click **Export**. Playlists are optional. Use **Add drive or folder…** to remember a mounted drive that is missing from Devices. Choose the drive root containing PIONEER. You can also drag a selection to a writable device or use **Device Sync Manager** for playlist sync. Recordbox writes the classic Device Library catalog, music and analysis files. Wait for export to finish before ejecting. On Windows and Linux, eject through the operating system.
On a drive with both catalogs, recordbox updates the classic library. To inspect OneLibrary playlists, right-click the device and choose **Inspect OneLibrary playlists…**. The optional reader can compare the two catalogs’ track order. Use AlphaTheta Rekordbox to update OneLibrary. [Reader setup](docs/USB-COMPATIBILITY.md#inspect-onelibrary-playlists)
Right-click the device and choose **Check USB export integrity…** to see which deck models use each catalog, which audio references resolve, and what cue evidence could be checked. This is a read-only check, not a playback test. [USB formats and player compatibility](docs/USB-COMPATIBILITY.md)

The separate **rekordbox-db-helper** command line checks `master.db` and audits missing files. With rekordbox closed, the current source defaults to compaction and preserves existing planner statistics. **Avoid applying the 0.11.0 helper's default optimization to a live library.** Its `flags` profile slowed Cloud Library Sync in a measured test. The experimental `targeted` profile cut rekordboxAgent's background reads from about 1.5 GB to 22 MB per 5 idle minutes in rekordbox 7.3.0, and `--if-needed` lets it run on a schedule. Download the [standalone helper ZIP](https://github.com/fantuz/recordbox/releases/latest) for macOS (Apple Silicon or Intel), Windows (x64 or Arm64) or Linux x64. The standard Recordbox archives for these platforms also include `extras/rekordbox-db-helper` (under `Recordbox.app/Contents/Resources` on macOS). Only Windows and macOS include scheduling scripts. CUDA 12 archives omit the helper. [Checks, backups and measurements](docs/REKORDBOX-DB-HELPER.md)

Inside Recordbox, **Check library health and file locations** in the desktop library sync review shows the same read-only facts without changing the library, plus a location audit of every entry (present, relocatable, missing, another computer's, cloud twin, cloud with or without a local copy) that you can filter and export as CSV or JSON. A move suggestion rests on the relative path and the recorded size only: treat it as advice, not proof, and check the file before relocating anything. [Library health and file locations](docs/LIBRARY-HEALTH.md)

## Review missing tracks and duplicates

Right-click **All** under **Collection** and choose **Review collection cleanup…**. The report groups references by drive or volume and protects references to recognised cloud locations, external disks and paths from another operating system.
On Windows and macOS, recordbox backs up the collection before moving selected eligible references to **Removed Tracks**. The audio files stay on disk. Linux provides a read-only review. [Cleanup criteria and recovery](docs/COLLECTION-CLEANUP.md)

## Build from source

Install Rust with rustup and the native prerequisites for your platform. The repository selects the toolchain used by CI. [Toolchain setup](CONTRIBUTING.md#toolchain-and-dependencies) · [Build guide](docs/BUILD-AND-PACKAGING.md)

```bash
git clone https://github.com/fantuz/recordbox.git
cd recordbox/app
cargo run --release --locked
```

## Purpose and project credits

This fork is an independent, non-commercial project built for personal library
maintenance and interoperability. It works alongside [Library Workbench](https://github.com/fantuz/rekordbox-migration-helper)
to help people consolidate, tag, review, import and export their own collections.
It is not affiliated with AlphaTheta or Pioneer DJ and is not intended to clone
or replace their licensed software. See the
[project statement and notices](docs/LICENSING-AND-CREDITS.md#purpose-independence-and-interoperability).

Thank you to Adam for building the original recordbox in the open with Claude Code through Craft Anything and sharing the source under the MIT licence. [Upstream history and original brief](https://github.com/adamsardo/recordbox/blob/8e9f30ec516836739137ff191d89be10549da081/README.md#the-brief).

**Massimiliano Fantuzzi** maintains this fork and contributes development, compatibility testing and packaging. See the [fork’s releases](https://github.com/fantuz/recordbox/releases) and [contribution history](https://github.com/fantuz/recordbox/graphs/contributors). The fork uses OpenAI GPT models through Codex to help develop, test and review changes.

## Library format credits

- Dylan Jones’s **pyrekordbox** documents the desktop database and tagged analysis files. Its public v6 fixtures exercise our encrypted-library and USB checks. **rbox** supplies the v7 desktop and mixed Device Library/OneLibrary fixtures. [pyrekordbox](https://github.com/dylanljones/pyrekordbox) · [rbox](https://github.com/dylanljones/rbox)
- **Deep Symmetry** publishes DeviceSQL and ANLZ format research. A reader generated from **Crate Digger**’s Kaitai schema independently reopens the classic USB catalogs in our compatibility study. [Crate Digger](https://github.com/Deep-Symmetry/crate-digger) · [rekordbox export analysis](https://djl-analysis.deepsymmetry.org/rekordbox-export-analysis/exports.html)
- **rekordcrate** provides ANLZ and cue layouts, MIT-licensed player-settings definitions and public USB exports. **vdj-ui** documented the signed PQTZ timing adjustment. **rekordbox-pdb** contributed another public classic catalog used for comparison. [rekordcrate](https://github.com/Holzhaus/rekordcrate) · [vdj-ui timing change](https://github.com/teknopaul/vdj-ui/commit/7b33c57344c4cb6bb745d8f84dea445c732bc2a1) · [rekordbox-pdb](https://github.com/fragmede/rekordbox-pdb)
- Our sibling **Library Workbench** provides an independent inspection of catalog headers, analysis companions and player settings. The compatibility report records which files each reader checked. [Library Workbench](https://github.com/fantuz/rekordbox-migration-helper) · [USB compatibility report](docs/USB-COMPATIBILITY.md)
- **SQLite** documents the database and WAL format. **SQLCipher** and the Rust **rusqlite** bindings underpin the active catalog and the guarded desktop-library snapshot workflow. [SQLite database and WAL format](https://www.sqlite.org/fileformat.html) · [SQLCipher](https://github.com/sqlcipher/sqlcipher) · [rusqlite](https://github.com/rusqlite/rusqlite)
- **OneTagger** supplies optional recording identification and catalog enrichment. Its file inspection uses **Symphonia** for decoding and **SongRec** for acoustic fingerprint recognition. [Original OneTagger](https://github.com/Marekkon5/onetagger) · [CLI used by this fork](https://github.com/fantuz/onetagger) · [Symphonia](https://github.com/pdeljanov/Symphonia) · [SongRec](https://github.com/marin-m/SongRec)
- **AlphaTheta** publishes the XML interchange specification and application manuals used as workflow references. [Collection XML format](https://cdn.rekordbox.com/files/20200410160904/xml_format_list.pdf) · [Developer documentation](https://rekordbox.com/en/support/developer/?lang=en)

## Feedback

Report bugs and feature requests in this fork. For a bug, include the recordbox version, operating system, steps to reproduce it and, if you can, the [app log](#app-log). To propose a fix, open a pull request against `fantuz/recordbox`. [Open an issue](https://github.com/fantuz/recordbox/issues/new) · [Pull requests](https://github.com/fantuz/recordbox/pulls) · [Contributor guide](CONTRIBUTING.md)

## Licence

The original Recordbox application source carries the [MIT notice](LICENSE), copyright © 2026 Adam Sardo. Embedded assets, runtime files and model checkpoints have separate terms. See [licences, attribution and distribution limits](docs/LICENSING-AND-CREDITS.md).
