# recordbox guides

Every guide in this folder, one line each. New to recordbox? Start with [Install and first launch](INSTALL.md), then [Prepare and play](USER-GUIDE.md). Back to the [project page](../README.md).

## Start here

- [Install and first launch](INSTALL.md): which download to choose, Linux first launch, the app log, Homebrew and building from source.
- [Security checks and release verification](RELEASE-VERIFICATION.md) shows how to verify a download and [report a vulnerability privately](../SECURITY.md).
- [Prepare and play](USER-GUIDE.md): the user guide, from building a collection to PERFORMANCE, STEMS, LAN Mix and USB export.
- [Installers](INSTALLERS.md): the Windows Setup and macOS disk images, upgrades, downgrades and what each installer leaves alone.
- [Open recordbox on macOS](MACOS-FIRST-LAUNCH.md): verifying a download and getting past Gatekeeper for ad-hoc builds.
- [Developer ID signing and notarization](APPLE-SIGNING.md): how a release signs and notarizes the Mac apps, and how to tell.
- [Maximum performance checklist](PERFORMANCE-CHECKLIST.md): what to check before every set on Windows, macOS and Linux.
- [Recovery during a set](RECOVERY.md): going back to a previous version, and recovering from a display, controller or session failure.
- [Release notes](releases/): what changed in each version.

## Library, analysis and USB drives

- [Sync the desktop rekordbox library](LIBRARY-SYNC.md): import from AlphaTheta rekordbox, the write-back pilot and where STEMS are saved.
- [rekordbox library health and file locations](LIBRARY-HEALTH.md): a read-only check of a rekordbox library and an audit of every file location.
- [Review collection cleanup](COLLECTION-CLEANUP.md): find missing tracks and duplicates, with backups and recovery.
- [USB export compatibility](USB-COMPATIBILITY.md): which catalog each player reads, what the export writes and what has been checked.
- [ANLZ import integrity](ANLZ-IMPORT-INTEGRITY.md): how imported beat grids and phrase boundaries keep their timing.
- [rekordbox-db-helper](REKORDBOX-DB-HELPER.md): the standalone tool that checks rekordbox's own `master.db`, with backups and measurements.
- [PRO DJ LINK library sharing](PRO-DJ-LINK-LIBRARY.md): the opt-in prolink companion and what has been qualified.
- [Reading the two pulse positions](PULSE-COMPARISON.md): the Pulse confidence view on a loaded deck.
- [Auto phase recovery](AUTO-PHASE-RECOVERY.md): the extra check when the first pulse misleads the Auto phase repair (#251).
- [Measuring the desktop database reader](SQLITE-MEASUREMENTS.md): native tests for the rekordbox database reader (#187).

## Playback and performance

- [Playback CPU and repeatable checks](PLAYBACK-PERFORMANCE.md): the audio callback, deck rendering, analysis workers and how each is measured.
- [Low-latency playback on Linux](LINUX-LOW-LATENCY.md): buffer sizes, Exclusive mode and system settings.
- [Memory during playback](MEMORY.md): the memory budget for four decks with STEMS, and how it is kept.
- [Compare playback frame timings](FRAME-TIMING.md): the opt-in frame stats capture and report.

## STEMS

- [Windows ML STEMS](WINML.md): stem separation on Intel, AMD and NVIDIA GPUs on Windows 11 24H2 and later.
- [Radeon STEMS on Windows](DIRECTML.md): DirectML on AMD Radeon GPUs and the drivers it needs.
- [NVIDIA CUDA 12 STEMS](CUDA12.md): the CUDA 12 archives for Windows and Linux and their driver requirements.
- [Linux Vulkan STEMS](VULKAN.md): GPU separation on Linux through Vulkan compute.
- [Benchmarking STEMS acceleration](STEMS-BENCHMARKS.md): what has been measured and how to send a benchmark.

## Effects

- [Live Beat FX and deck filtering](FX-LIVE-CONTROLS.md): MERGE FX, Beat FX and Color FX on two or four decks.
- [A safe delay core for Beat FX](FX-DELAY-SAFETY.md): how a failing effect bus is quarantined while the other buses keep playing.
- [Beat FX quality baseline and benchmark](FX-QUALITY-BASELINE.md): the measured baseline every build must match.
- [FX and playback sound report](FX-SOUND-REPORT.md): one report on how every Beat FX and the deck paths sound.
- [Comparing Recordbox's effects with rekordbox 7.3.0](FX-AB-REKORDBOX.md): an A/B procedure against rekordbox.
- [Compare an FX level drop](FX-LEVEL-CHECK.md): recordings to compare when engaging Beat FX sounds quieter.
- [Windows Beat FX on generated and recorded audio](FX-MUSIC.md): the comparison for #148.
- [Offline Beat FX signal checks](FX-OFFLINE-RENDER.md): rendering effects offline from the repository.
- [Independent FX and interoperability roadmap](FX-INTEROPERABILITY-ROADMAP.md): how effects are compared with public behavior and accepted, without another product's code.
- [Compare Active Censor monitoring](CENSOR-COMPARISON.md): the comparison for #179.

## Controllers and players

- [Built-in controller library](CONTROLLER-LIBRARY.md): every built-in device profile and template, with its source and licence.
- [Controller jog wheels](CONTROLLER-JOGS.md): rotation and platter touch, and how to check them.
- [CDJ USB MIDI](CDJ-MIDI.md): CDJ-2000, 2000NXS, 2000NXS2, 3000 and 3000X input profiles.
- [CDJ players in Recordbox and Prolink](CDJ-FAMILIES.md): what each CDJ model can do over USB drive, USB control and Ethernet.
- [XDJ players in Recordbox and Prolink](XDJ-PLAYERS.md): standalone XDJ players as deck controllers.
- [Pioneer DJM USB MIDI profiles](DJM-MIDI.md): DJM mixers as control surfaces.
- [Pioneer DJM-750 USB MIDI](DJM-750-MIDI.md): the original four-channel DJM-750.
- [Korg NTS-3 kaoss pad kit template](NTS-3-MIDI.md): the Total FX pad as a Beat FX touch control.
- [MIDI clock output](MIDI-CLOCK.md): MIDI clock from the master deck to an effects unit or synth; the NTS-3 and KAOSS PAD V settings.
- [Korg SQ-1 sampler template](SQ-1-MIDI.md): the SQ-1 as a step sequencer for the Sampler.
- [Groove Circuit: drum capture and MIDI](GROOVE-CIRCUIT-CAPTURE.md): the DDJ-GRV6 prototype.
- [USB HID diagnostics for CDJ and XDJ players](CDJ-2000-HID-PROBE.md): the HID probe and what it records.
- [Check a DVS input recording](DVS-INPUT-CHECK.md): checking a control-signal recording without live deck control.
- [Experimental PRO DJ LINK tempo follower](PRO-DJ-LINK-TEMPO.md): the opt-in LINK tempo input.
- Controller studies: [DDJ-FLX2, FLX4, FLX6 and FLX10](studies/DDJ-FLX.md) · [DDJ-GRV6](studies/DDJ-GRV6.md) · [FLX2, XDJ-AZ and T10](studies/FLX2-XDJ-AZ-T10.md) · [Hercules](studies/HERCULES-MIDI.md) · [Numark](studies/MIXTRACK-PRO-FX.md) · [OPUS-QUAD](studies/OPUS-QUAD.md) · [Traktor Kontrol X1](studies/TRAKTOR-KONTROL-X1.md) · [XDJ-RX3](studies/XDJ-RX3.md) · [XDJ-RR, XDJ-RX2, DDJ-200 and DDJ-400](studies/XDJ-RR-RX2-DDJ-200-400.md)
- Controller coverage: [Numark and Pioneer coverage](studies/CONTROLLER-COVERAGE.md) · [Lights and jog displays](studies/CONTROLLER-FEEDBACK.md) · [Checking a mapping](studies/CONTROLLER-MAPPING-COVERAGE.md) · [Hand-made profiles compared with Mixxx](studies/HANDMADE-VS-MIXXX.md) · [MIDI replay benchmarks](studies/midi-replay/README.md)

## LAN Mix

- [LAN Mix for two DJs](LAN-MIX.md): one guest's program feed to a host over a trusted local network.
- [LAN Mix tempo and Beat Sync design](LAN-MIX-SYNC.md): the design for opt-in tempo sharing.

## Studies and verification

- [What changes in the upstream integration](UPSTREAM-INTEGRATION.md): Adam Sardo's EDIT timeline, layouts, recorder, sampler and effects in the fork, with measurements.
- [What landed in Recordbox 0.11.0](0.11.0-VERIFICATION.md): a source review of the issues closed for 0.11.0.
- [Cloud sync and direct devices](studies/CLOUD-SYNC-AND-DIRECT-DEVICES.md): the design draft for library sync and direct controllers.
- [OneLibrary round trips, DDJ-GRV6 controls and quality STEMS](studies/onelibrary-grv6-quality-stems.md): a three-part study on 0.9.0.
- [Track Suggestion and Related Tracks timing](studies/track-suggestion/README.md): a timing study of the ranking on 40,000 synthetic tracks across revisions.

## Develop and release

- [Contributing](../CONTRIBUTING.md): toolchain, local checks, what CI covers and how releases work.
- [Engineering practices](development-practices.md): the agreement for contributors, maintainers and coding agents.
- [Engineering Recordbox's live paths](ENGINEERING.md): keeping audio, controllers and the window responsive.
- [Native builds and application archives](BUILD-AND-PACKAGING.md): building, packaging, Homebrew and the release process.
- [Windows x64 Setup builder](../packaging/windows_installer/README.md): how the Setup is built from the tested ZIP.
- Developer tools: [CDJ USB HID replay](../tools/cdj-hid/README.md) · [OneLibrary write-safety lab](../tools/onelibrary-lab/README.md) · [PRO DJ LINK offline replay](../tools/pro-dj-link/README.md)
- [Licences, contributors and research sources](LICENSING-AND-CREDITS.md): what ships under which licence, and who to credit.
- [Screenshots](images/README.md): how the pictures on the project page were made.
