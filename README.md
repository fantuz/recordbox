<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="app/assets/brand/recordbox-icon.svg">
    <img src="app/assets/brand/recordbox-icon-dark.svg" alt="" width="112">
  </picture>
</p>

<h1 align="center">recordbox</h1>

<p align="center">
  <b>Open-source desktop app for preparing DJ sets on macOS, Windows and Linux.</b><br>
  Organise and analyse your music, rehearse the mix with your controller, and export to CDJ/XDJ players.
</p>

<p align="center">
  <a href="https://github.com/fantuz/recordbox/releases/latest">Download</a> ·
  <a href="docs/INSTALL.md">Install</a> ·
  <a href="docs/README.md">Guides</a> ·
  <a href="docs/CONTROLLER-LIBRARY.md">Controllers</a> ·
  <a href="docs/releases/">Release notes</a> ·
  <a href="https://fantuz.github.io/recordbox/">Website</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p align="center">
  <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/badge/Download-macOS_%C2%B7_Windows_%C2%B7_Linux-2e7d32?style=for-the-badge&amp;logo=github" alt="Download the latest recordbox release for macOS, Windows or Linux"></a>
  <a href="docs/README.md"><img src="https://img.shields.io/badge/Read-the_guides-3F4551?style=for-the-badge" alt="Read the recordbox guides"></a>
  <a href="docs/CONTROLLER-LIBRARY.md"><img src="https://img.shields.io/badge/Controllers-profiles_%C2%B7_MIDI_Learn-365aa2?style=for-the-badge" alt="Built-in controller profiles and MIDI Learn"></a>
</p>

<!-- project-badges:start -->
| What | State |
| --- | --- |
| **Checks** | <a href="https://github.com/fantuz/recordbox/actions/workflows/build.yml?query=branch%3Amain"><img src="https://github.com/fantuz/recordbox/actions/workflows/build.yml/badge.svg?branch=main" alt="Build and package on main" height="20"></a> <a href="https://github.com/fantuz/recordbox/actions/workflows/github-code-scanning/codeql?query=branch%3Amain"><img src="https://github.com/fantuz/recordbox/actions/workflows/github-code-scanning/codeql/badge.svg?branch=main" alt="CodeQL analysis on main" height="20"></a> <a href="CONTRIBUTING.md#what-ci-covers"><img src="https://img.shields.io/badge/RustSec_audit-new_advisories_fail_CI-2E7D32?logo=rust&amp;logoColor=white" alt="CI fails on a new RustSec advisory beyond the reviewed baseline" height="20"></a> <a href="CONTRIBUTING.md#local-checks"><img src="https://img.shields.io/badge/rustfmt-enforced%20in%20CI-2E7D32" alt="CI fails on any rustfmt change" height="20"></a> |
| **Release** | <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/github/v/release/fantuz/recordbox?label=release&amp;logo=github" alt="Latest stable release" height="20"></a> <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/github/release-date/fantuz/recordbox?label=released" alt="Date of the latest stable release" height="20"></a> <a href="https://github.com/fantuz/recordbox/releases"><img src="https://img.shields.io/github/downloads/fantuz/recordbox/total?label=downloads&amp;logo=github" alt="GitHub release downloads" height="20"></a> <a href="docs/INSTALL.md"><img src="https://img.shields.io/badge/checksums-SHA256SUMS-507269" alt="Every release lists SHA-256 digests of its downloads in SHA256SUMS" height="20"></a> |
| **Runs on** | <a href="docs/INSTALL.md#start-recordbox"><img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux-507269" alt="macOS, Windows and Linux packages" height="20"></a> <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/badge/x86__64-macOS%20%7C%20Windows%20%7C%20Linux-507269" alt="x86_64 packages for macOS Intel, Windows x64 and Linux x64" height="20"></a> <a href="https://github.com/fantuz/recordbox/releases/latest"><img src="https://img.shields.io/badge/arm64-macOS%20%7C%20Windows-507269" alt="Native arm64 packages for macOS and Windows" height="20"></a> <a href="docs/INSTALL.md#start-recordbox"><img src="https://img.shields.io/badge/STEMS-Metal%20%7C%20Windows%20ML%20%7C%20DirectML%20%7C%20CUDA%2012%20%7C%20Vulkan%20%7C%20CPU-507269" alt="STEMS separation on Metal, Windows ML, DirectML, CUDA 12, Vulkan or the CPU, depending on the package" height="20"></a> |
| **Packages** | <a href="docs/INSTALLERS.md"><img src="https://img.shields.io/badge/installers-Windows%20Setup%20%7C%20macOS%20DMG-507269" alt="Windows Setup and macOS disk image installers" height="20"></a> <a href="docs/INSTALL.md#start-recordbox"><img src="https://img.shields.io/badge/portable-ZIP%20%7C%20TAR.GZ-507269" alt="Portable ZIP archives for macOS and Windows and TAR.GZ archives for Linux" height="20"></a> <a href="docs/INSTALL.md#homebrew-on-macos"><img src="https://img.shields.io/badge/Homebrew-cask%20%7C%20formula-FBB040?logo=homebrew" alt="Install recordbox using Homebrew" height="20"></a> |
| **Works with** | <a href="docs/CONTROLLER-LIBRARY.md"><img src="https://img.shields.io/badge/controller_library-105_device_profiles_%C2%B7_14_templates-365aa2" alt="Built-in controller library: device profiles and templates" height="20"></a> <a href="docs/studies/midi-replay/README.md"><img src="https://img.shields.io/badge/MIDI-replay%20benchmarks-365aa2" alt="MIDI input and controller feedback benchmarks" height="20"></a> <a href="docs/USB-COMPATIBILITY.md"><img src="https://img.shields.io/badge/USB-export%20compatibility-365aa2" alt="Check USB export compatibility with your player" height="20"></a> <a href="docs/LIBRARY-SYNC.md"><img src="https://img.shields.io/badge/rekordbox_library-import%20%7C%20write--back%20pilot%20%7C%20XML-365aa2" alt="Import from the rekordbox desktop library, a write-back pilot and collection XML" height="20"></a> |
| **Built with** | <a href="app/Cargo.toml"><img src="https://img.shields.io/badge/built%20with-Rust-555555?logo=rust" alt="Built with Rust" height="20"></a> <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/toolchain-1.100.0-555555?logo=rust" alt="Pinned Rust toolchain 1.100.0, as in rust-toolchain.toml" height="20"></a> <a href="app/Cargo.toml"><img src="https://img.shields.io/badge/UI-egui%200.31.1-555555" alt="User interface built with egui through eframe 0.31.1" height="20"></a> <a href=".github/dependabot.yml"><img src="https://img.shields.io/badge/Dependabot-weekly-025E8C?logo=dependabot&amp;logoColor=white" alt="Dependabot checks Cargo and GitHub Actions dependencies weekly" height="20"></a> |
| **Licences** | <a href="docs/LICENSING-AND-CREDITS.md"><img src="https://img.shields.io/badge/Recordbox_source-MIT-blue" alt="Recordbox source: MIT; see third-party and distribution notices" height="20"></a> <a href="docs/LICENSING-AND-CREDITS.md#project-and-distribution"><img src="https://img.shields.io/badge/packages%20include-GPL%20%7C%20LGPL%20%7C%20OFL%20parts-blue" alt="Packages also carry separately licensed GPL, LGPL and OFL parts with their notices" height="20"></a> |
| **Activity** | <a href="https://github.com/fantuz/recordbox/commits/main"><img src="https://img.shields.io/github/last-commit/fantuz/recordbox/main?label=last%20commit" alt="Last commit on main" height="20"></a> <a href="https://github.com/fantuz/recordbox/graphs/commit-activity"><img src="https://img.shields.io/github/commit-activity/m/fantuz/recordbox" alt="Commits per month on the default branch" height="20"></a> <a href="https://github.com/fantuz/recordbox/stargazers"><img src="https://img.shields.io/github/stars/fantuz/recordbox?style=flat" alt="Stars on the recordbox fork" height="20"></a> <a href="https://github.com/fantuz/recordbox/issues"><img src="https://img.shields.io/github/issues/fantuz/recordbox" alt="Open issues in fantuz/recordbox" height="20"></a> <a href="https://github.com/fantuz/recordbox/pulls"><img src="https://img.shields.io/github/issues-pr/fantuz/recordbox" alt="Open pull requests in fantuz/recordbox" height="20"></a> |
<!-- project-badges:end -->

<p align="center">
  <img src="docs/images/recordbox-performance.png" width="900" alt="recordbox PERFORMANCE view: deck 1 with a demo track and hot cues A–D, the two-channel mixer, an empty deck 2, and a collection of twelve demo loops with ratings, colours, BPM and keys">
  <br>
  <sub><b>PERFORMANCE</b> with two decks, the mixer and STEMS controls, above a rated and colour-tagged collection. Synthetic demo loops, software-rendered on Linux. <a href="docs/images/README.md">How the screenshots were made</a></sub>
</p>

recordbox prepares DJ sets on the desktop. Import and analyse your music, set cues and beat grids, rehearse a mix on two or four decks with a controller, and export playlists for CDJ/XDJ players that read the classic Device Library format. It runs locally, without an account or cloud service.

This is the **fantuz/recordbox** fork of Adam Sardo’s original macOS app. It builds on his work on the music library, track analysis and USB export. [Original project](https://github.com/adamsardo/recordbox)

> **Not affiliated with AlphaTheta or Pioneer DJ.** rekordbox is a trademark of AlphaTheta Corporation. This is an independent project that uses rekordbox's preparation workflow as the reference for how things should behave.
>
> — Adam Sardo, [original project notice](https://github.com/adamsardo/recordbox/blob/fcffc8d3733f7eba0f1545344d36b99572e2800d/README.md#L5)

## Highlights

- **Library and analysis.** Import folders, M3U playlists, a rekordbox XML collection or the installed rekordbox library. Analyse BPM, key, waveforms, beat grids and phrases, and search by field: `bpm:120-128 key:~8A -genre:house`. [User guide](docs/USER-GUIDE.md#prepare-and-play)
- **Track preparation.** Hot cues A–H, memory cues, loops and beat-grid editing in EXPORT, with Related Tracks, Track Suggestion and **Plan Mix Order** for building a set. [User guide](docs/USER-GUIDE.md#prepare-and-play)
- **Mixing in PERFORMANCE.** Two or four decks with EQ, Beat FX, Sound Color FX, MERGE FX and headphone cue. The EDIT timeline arranges and renders a local track. [Live Beat FX](docs/FX-LIVE-CONTROLS.md) · [Playback performance](docs/PLAYBACK-PERFORMANCE.md)
- **STEMS.** Separate drums, bass, instruments and vocals locally with HTDemucs on Metal, Windows ML, DirectML, CUDA 12, Vulkan or the CPU, play the parts on any deck, and export a vocal or instrumental. [Choose a package](docs/INSTALL.md#start-recordbox) · [STEMS benchmarks](docs/STEMS-BENCHMARKS.md)
- **Controllers.** The built-in library holds <!-- controller-inventory:start -->119 entries (105 device profiles and 14 templates)<!-- controller-inventory:end -->, matched by MIDI port name, with jog and pad feedback; MIDI Learn covers the rest, and `--midi-coverage` checks a map offline. [Controller library](docs/CONTROLLER-LIBRARY.md) · [Mapping coverage](docs/studies/CONTROLLER-MAPPING-COVERAGE.md)
- **Grid editing and end warning from a controller.** Holding GRID ADJUST or GRID SLIDE turns the jog into a beat-grid control (locked grids stay untouched); an optional Track End Warning (Preferences → Controller → Deck) turns the remaining time red and lights a controller's end-warning lamp (not tested on hardware). [GRID ADJUST and GRID SLIDE](docs/CONTROLLER-JOGS.md#grid-adjust-and-grid-slide)
- **MIDI clock output.** Send 24 clocks per beat at the master deck's tempo to an effects unit or synth, with Start/Stop on its PLAY and a delay setting; off by default, chosen in MIDI → Controller setup (not tested on hardware). [MIDI clock output](docs/MIDI-CLOCK.md)
- **CDJ/XDJ USB export.** Device Sync Manager writes the classic Device Library catalog, music and analysis files; a read-only check shows which players read each catalog and which references resolve. [USB export compatibility](docs/USB-COMPATIBILITY.md)
- **rekordbox library compatibility.** Import from a private snapshot of the desktop library, review a write-back pilot for ratings, BPM, key, cues and grids, and audit library health and file locations. [Library sync](docs/LIBRARY-SYNC.md) · [Library health](docs/LIBRARY-HEALTH.md)
- **LAN Mix.** A guest DJ sends stereo master audio over a trusted local network; the host sets its level, mute and receive buffer. [LAN Mix](docs/LAN-MIX.md)
- **Installers and packages.** Windows Setup, a disk image for each Mac, portable ZIP and TAR.GZ archives, CUDA 12 builds and a Homebrew cask and formula. Release verification checks every archive against its CI smoke test, and each installer wraps the exact tested archive. [Installers](docs/INSTALLERS.md) · [Build and packaging](docs/BUILD-AND-PACKAGING.md)

> [!NOTE]
> CI smoke tests prove that each package starts and renders; they do not prove physical audio playback or player compatibility. Many controller profiles come from published MIDI message lists and were checked against those lists, not on the device. If you own one, a report on [#320](https://github.com/fantuz/recordbox/issues/320) helps most.

## What you can do with it

| [Prepare cues and grids](docs/USER-GUIDE.md#prepare-and-play) | [Search by field](docs/USER-GUIDE.md#prepare-and-play) | [Plan the mix order](docs/USER-GUIDE.md#prepare-and-play) |
| --- | --- | --- |
| [![EXPORT view: a demo track's waveform with hot cues A–D and the hot cue list, above the collection](docs/images/export-prepare.png)](docs/USER-GUIDE.md#prepare-and-play) | [![The browser search box filtering the collection with bpm:120-126 key:~8A -genre:breaks](docs/images/search-fields.png)](docs/USER-GUIDE.md#prepare-and-play) | [![Plan Mix Order preview listing each transition's score, tempo change and key move](docs/images/plan-mix-order.png)](docs/USER-GUIDE.md#prepare-and-play) |
| [**Map a controller**](docs/CONTROLLER-LIBRARY.md) | [**Export to a CDJ/XDJ USB drive**](docs/USB-COMPATIBILITY.md) | [**Find the next track**](docs/USER-GUIDE.md#prepare-and-play) |
| [![MIDI setting window with a mapping table and the Template menu listing Korg and Novation templates](docs/images/controller-midi.png)](docs/CONTROLLER-LIBRARY.md) | [![Sync Manager choosing playlists for a USB device's classic Device Library, beside the device's track list](docs/images/usb-export.png)](docs/USB-COMPATIBILITY.md) | [![Track Suggestion panel ranking demo tracks with BPM and key beside the collection](docs/images/track-suggestion.png)](docs/USER-GUIDE.md#prepare-and-play) |

<sub>Search and Plan Mix Order show 0.9.17; the other views show a development build after 0.11.13. All use recordbox's synthetic demo loops. [How the screenshots were made](docs/images/README.md)</sub>

## Get it

| I want to | Choose |
| --- | --- |
| Install on Windows 10 or 11 (x64) | **Setup** `Recordbox-<version>-windows-x86_64-setup.exe`: for your user, no administrator rights, upgrades in place. Or the portable `windows-x86_64.zip`. [Installers](docs/INSTALLERS.md) |
| Separate STEMS on an NVIDIA GPU | `windows-x86_64-cuda12.zip` or `linux-x86_64-cuda12.tar.gz`. [CUDA 12 requirements](docs/CUDA12.md) |
| Run on Windows on Arm | `windows-arm64.zip`. [Install](docs/INSTALL.md#start-recordbox) |
| Install on a Mac | `macos-arm64.dmg` for Apple Silicon or `macos-x86_64.dmg` for Intel, or the matching ZIP. [First launch on macOS](docs/MACOS-FIRST-LAUNCH.md) |
| Install on a Mac with Homebrew | `brew tap fantuz/recordbox https://github.com/fantuz/recordbox`, then `brew install --cask fantuz/recordbox/recordbox-app`. [Homebrew](docs/INSTALL.md#homebrew-on-macos) |
| Run on Linux x64 | `linux-x86_64.tar.gz`: extract it, then run `./recordbox --linux-runtime-check` and `./recordbox`. [Linux first launch](docs/INSTALL.md#linux-first-launch-including-xubuntu) |
| Check rekordbox's own `master.db` | `rekordbox-db-helper-<version>-<platform>.zip`, also inside the standard archives. [rekordbox-db-helper](docs/REKORDBOX-DB-HELPER.md) |
| Build it from source | `git clone https://github.com/fantuz/recordbox.git`, then `cargo run --release --locked` in `recordbox/app`. [Build from source](docs/INSTALL.md#build-from-source) |

### Security and release integrity

Use the [official release downloads](https://github.com/fantuz/recordbox/releases/latest). The [release verification guide](docs/RELEASE-VERIFICATION.md) shows how to check hashes and signatures and links to the package and security checks. Report suspected vulnerabilities through the [private reporting policy](SECURITY.md).

All files are under **Assets** of the [latest release](https://github.com/fantuz/recordbox/releases/latest); check each against `SHA256SUMS`. Windows downloads, including Setup, are unsigned, so SmartScreen may warn. Mac downloads up to 0.11.12 carry an ad-hoc seal; from 0.11.13 a release can be [Developer ID signed and notarized](docs/APPLE-SIGNING.md), and its notes say which. Your library, settings and analysis stay in your user data folder across upgrades. [Install and first launch](docs/INSTALL.md) · [App log](docs/INSTALL.md#app-log)

## When something else fits better

| You want | Look at |
| --- | --- |
| To prepare your own collection, rehearse a mix with a controller and take playlists to CDJ/XDJ players, locally on macOS, Windows or Linux | **recordbox** |
| AlphaTheta's own licensed software, with Cloud Library Sync, OneLibrary export, streaming services and official hardware support | [rekordbox](https://rekordbox.com/) |
| A long-established free DJ application with a large community, many controller mappings, vinyl control and live broadcasting | [Mixxx](https://mixxx.org/). recordbox's library includes conversions of some Mixxx mappings |
| To drive lights, video or a DAW from Pioneer DJ players on the network | [Beat Link Trigger](https://github.com/Deep-Symmetry/beat-link-trigger) |
| To tag a collection from Beatport, Discogs, MusicBrainz and other catalogs | [OneTagger](https://github.com/Marekkon5/onetagger). recordbox can call its command line |
| To script against rekordbox databases, XML and analysis files in Python | [pyrekordbox](https://github.com/dylanljones/pyrekordbox) |
| To inspect libraries and plan a migration or cleanup | [Library Workbench](https://github.com/fantuz/rekordbox-migration-helper), recordbox's sibling project |

## Take part

| You want to | Go to |
| --- | --- |
| Report a bug | [New issue](https://github.com/fantuz/recordbox/issues/new): include the recordbox version, operating system, steps to reproduce and, if you can, the [app log](docs/INSTALL.md#app-log) |
| Say how a built-in profile worked on your controller | [#320](https://github.com/fantuz/recordbox/issues/320): what works and what doesn't |
| Ask for a controller that has no profile | [#319](https://github.com/fantuz/recordbox/issues/319) |
| Measure STEMS on your GPU | [Help benchmark STEMS](docs/STEMS-BENCHMARKS.md) |
| Propose a fix or a feature | [Contributor guide](CONTRIBUTING.md), then a [pull request](https://github.com/fantuz/recordbox/pulls) against `fantuz/recordbox` |
| See what is open | [Issues](https://github.com/fantuz/recordbox/issues) and [milestones](https://github.com/fantuz/recordbox/milestones) |

## Documentation

| Task | Start here |
| --- | --- |
| Install, update or remove recordbox | [Install and first launch](docs/INSTALL.md), [Installers](docs/INSTALLERS.md) |
| Open the app on a Mac for the first time | [First launch on macOS](docs/MACOS-FIRST-LAUNCH.md), [Developer ID signing](docs/APPLE-SIGNING.md) |
| Learn the features, from collection to USB | [Prepare and play](docs/USER-GUIDE.md) |
| Get glitch-free playback | [Maximum performance checklist](docs/PERFORMANCE-CHECKLIST.md), [Playback CPU](docs/PLAYBACK-PERFORMANCE.md), [Linux low latency](docs/LINUX-LOW-LATENCY.md) |
| Set up a controller | [Controller library](docs/CONTROLLER-LIBRARY.md), [Jog wheels](docs/CONTROLLER-JOGS.md), [Checking a mapping](docs/studies/CONTROLLER-MAPPING-COVERAGE.md) |
| Choose a STEMS build for your GPU | [Windows ML](docs/WINML.md), [Radeon](docs/DIRECTML.md), [CUDA 12](docs/CUDA12.md), [Vulkan](docs/VULKAN.md) |
| Work with a rekordbox library | [Library sync](docs/LIBRARY-SYNC.md), [Library health](docs/LIBRARY-HEALTH.md), [Collection cleanup](docs/COLLECTION-CLEANUP.md), [rekordbox-db-helper](docs/REKORDBOX-DB-HELPER.md) |
| Export to a USB drive | [USB export compatibility](docs/USB-COMPATIBILITY.md) |
| Mix with a second DJ | [LAN Mix](docs/LAN-MIX.md) |
| Recover during a set | [Recovery](docs/RECOVERY.md) |
| Develop or release | [Contributing](CONTRIBUTING.md), [Engineering practices](docs/development-practices.md), [Real-time engineering](docs/ENGINEERING.md), [Build and packaging](docs/BUILD-AND-PACKAGING.md) |

**[All guides, one line each](docs/README.md)**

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

## Licence

The original Recordbox application source carries the [MIT notice](LICENSE), copyright © 2026 Adam Sardo. Packages also carry separately licensed GPL, LGPL and OFL parts with their notices, and embedded assets, runtime files and model checkpoints have separate terms. See [licences, attribution and distribution limits](docs/LICENSING-AND-CREDITS.md).
