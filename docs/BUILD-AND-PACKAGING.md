# Native builds and application archives

For published downloads, see [security checks and release verification](RELEASE-VERIFICATION.md).

Recordbox currently starts as a desktop app. The packaging helpers use Python 3.11+
and its standard library to package an **already-built release executable**. They do
not change Rust code, install dependencies, import a library, or download models.

The Windows x64 package job checks archive construction, extraction and the
isolated command-line tools before the native build. To repeat the check from
the repository root, run
`python -I -B -m unittest discover -s packaging -p "test_archives.py" -v`.
Windows staging derives Linux and macOS executable permissions from the
intended paths inside the bundle. The manifest and archive use the same modes.
Native POSIX builds keep the staged file permissions.

The fixture launches a synthetic script from the extracted host archive. On
Windows the test uses Python to launch that script and runs the DLL preflight
in its usual child process. If Windows denies symlink creation (error 1314),
the companion test simulates the link attribute on one file. The production
link check and the requirement to smoke-test a release on its native OS still
apply.

| Artifact | Native build/inspection tools | Status |
| --- | --- | --- |
| macOS ARM64 `.app` + ZIP | Rust, Xcode SDK/Clang, `lipo`, `otool` | Primary platform |
| macOS x86_64 `.app` + ZIP | Same, on a native x86_64 runner | Primary platform |
| Windows x86_64 portable ZIP | Rust MSVC, Visual Studio tools including `dumpbin`, OpenSSL runtime, Steinberg's ASIO SDK and libclang, the pinned Windows ML runtime | Supported; from 0.10.0 Windows ML, DirectML and ASIO (SDK GPLv3 option) |
| Windows x86_64 CUDA 12 ZIP | As Windows x86_64, plus CUDA Toolkit 12.9 | Supported; ASIO from 0.10.0 (SDK GPLv3 option) |
| Windows ARM64 portable ZIP | Rust MSVC for `aarch64-pc-windows-msvc`, ARM64 Visual Studio tools, `clang-cl`, OpenSSL runtime | Supported from 0.9.21, CPU STEMS |
| Linux x86_64 TAR.GZ (Vulkan from 0.10.0) and CUDA 12 TAR.GZ | Rust, C compiler, `pkg-config`, ALSA/OpenSSL development packages, `readelf`, `ldd`; CUDA Toolkit 12.9 for the CUDA archive | Supported |
| Windows x86_64 Setup, macOS arm64/x86_64 DMG | NSIS (`makensis`), `hdiutil` and `codesign`; built from the smoke-tested archive above | Release assets from 0.11.5. [Installers](INSTALLERS.md) |

The root `rust-toolchain.toml` pins Rust **1.100.0**, rustfmt and Clippy, matching
CI. The project has no independently validated minimum Rust version. Build each
architecture separately. There is no universal macOS binary or cross-platform
compatibility claim in an archive's name. See [Contributing](../CONTRIBUTING.md)
for developer commands, dependency policy and repository settings.

## Build checks worth keeping

Run native compilation and targeted tests as required checks, with logs and
artifacts retained even on failure:

```sh
cargo build --locked --release --manifest-path app/Cargo.toml
cargo test --locked --release --manifest-path app/Cargo.toml backup::tests:: -- --nocapture
python -m unittest discover -s packaging -p 'test_*.py' -v
```

The backup filter exercises round trips, refusal to overwrite existing music, and
mismatched ZIP header rejection. Dependency auditing belongs in a separate check
against the committed `app/Cargo.lock`; retain its detailed advisory report.
Formatting is a gate: CI fails when `cargo fmt --check` reports a change.
Clippy reports existing findings without blocking builds while that debt is
reviewed. Keep mechanical cleanup separate from behavioral fixes.

The workflow's **Build and security checks** job requires every native package,
the application tests and the advisory gate to succeed. Require this status on
`main` in a branch ruleset, alongside the existing CodeQL Rust analysis. In
repository settings, keep Dependabot alerts/security updates and CodeQL enabled;
the committed Dependabot configuration schedules weekly Cargo and Actions updates.
Build jobs have read-only contents access, Actions use immutable commits, and
builds use `--locked`. Reports/development artifacts expire after 14 days. In a
build that asks for Developer ID signing, the Mac signing input and the
`recordbox-*` and `smoke-*` artifacts that release verification reads are kept
for 31 days, longer than an `apple-signing` approval can wait (#316).
Published release assets are retained separately. Only the fork's gated release
publication jobs and the Homebrew pin's promotion job receive contents-write
access; the dispatched publication may also create a new version tag.
Automation does not change repository protection settings.

For the downloadable Mac ZIP, see the [checksum and first-launch instructions](MACOS-FIRST-LAUNCH.md).

## Homebrew on macOS

The tap offers two installation routes: the **binary cask** installs the prebuilt GitHub app, and the **source formula** builds the tagged Rust source on your Mac. Only the source formula needs the Xcode Command Line Tools. For cask installation and upgrades, see [Install and first launch](INSTALL.md#homebrew-on-macos).

```sh
brew tap fantuz/recordbox https://github.com/fantuz/recordbox
brew install --verbose --build-from-source fantuz/recordbox/recordbox
brew test fantuz/recordbox/recordbox
open "$(brew --prefix fantuz/recordbox/recordbox)/libexec/Recordbox.app"
```

You can also start `recordbox` from the terminal. A source install downloads the pinned compiler and locked dependencies, then compiles an optimized binary. Homebrew normally shows each command and logs its output. Use `--verbose` to see the compiler's progress. To time a direct source build, run `cargo build --locked --release --manifest-path app/Cargo.toml --timings` from the repository root. Repeating the command from the same checkout lets Cargo reuse its build output.

On some macOS Tahoe versions, Homebrew Python can fail to import `pyexpat` because the system Expat library is missing a symbol. Older recordbox recipes encountered this through `plistlib` after Cargo finished. The current recipe checks the packager and `plutil` up front. It uses the native tool to write the app's property list. [Homebrew Python issue](https://github.com/Homebrew/homebrew-core/issues/277330)

The Homebrew pull-request and manual jobs start on macOS 26 on both Intel and Apple Silicon. Even-numbered attempts use macOS 15. Tap promotion checks macOS 26 Apple Silicon and macOS 15 Intel. Homebrew installs the pinned release. The package jobs build the PR's source.

On Intel Macs, Homebrew no longer publishes prebuilt packages for new versions of its formulae. A source install there can first compile Python and the libraries Python needs. On the Intel CI runner this took about 25 minutes in December 2026. The Intel CI job also removes one link before it installs Python: the runner image points `/usr/local/bin/openssl` at `openssl@1.1` by hand. With that link in place, Homebrew cannot link the `openssl@3` it has just built, and it reports a failure although every package was built. [Native install checks](../.github/workflows/homebrew.yml)

The installed app uses macOS system libraries. The formula signs it ad hoc after Homebrew finishes cleaning the installation and adjusting linkage. CI opens the bundle through Homebrew's `opt` path with a temporary library and verifies both that path and the physical Cellar bundle before and after launch. Developer ID signing and Apple notarization are separate distribution processes.

The recordbox formula pins both the release tag and the full merge commit. Projects that pin only a version, such as OneTagger, can prepare their formula at the version bump. For recordbox, the release identifies the final commit after merge. Once published, the Homebrew workflow checks the tag, release notes and source `VERSION`, then tests the formula update on Apple Silicon and Intel. It advances the tap by that exact tested commit if the default branch still has the same parent. Users can then run `brew update` and `brew upgrade fantuz/recordbox/recordbox`. [Homebrew formula](../Formula/recordbox.rb) · [Native install checks](../.github/workflows/homebrew.yml)

To replay after an interrupted run, select **Actions → Pin Homebrew to the published release → Run workflow** on `main`. A matching pin finishes immediately. The workflow records the release, candidate and result in its job summary. A newer release or a default-branch change gets a fresh reconciliation. If repository protection blocks the update, the summary links to the tested tap change for normal pull-request review. [Publication workflow](../.github/workflows/homebrew-pin.yml)

## Distributing a macOS app to DJs

The release ZIP already contains a standalone `Recordbox.app` for the chosen
architecture. The packager checks the linked libraries so someone downloading
the app can run it without installing Homebrew, Xcode or Rust. The Homebrew
formula is an alternative for users who already use Terminal and prefer
Homebrew-managed upgrades. It builds from source. Cargo is useful for testing
a branch or changing the code.

For a Finder-first installation the app is signed with a **Developer ID
Application** certificate using the hardened runtime and a secure timestamp,
submitted to Apple with `notarytool`, stapled, validated and packaged as that
exact app, with the release hashes taken from the final archive. From 0.11.13 the
workflow does this once the owner turns it on: see
[Developer ID signing and notarization](APPLE-SIGNING.md). The Homebrew **cask**
installs the published prebuilt app as it is; it does not change its signature. [Apple’s notarization guide](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution) · [Homebrew cask documentation](https://docs.brew.sh/Cask-Cookbook)

The package jobs seal the finished macOS bundle with an ad-hoc signature and
verify it after extraction; when Developer ID signing is on, `macos_sign`
replaces that seal with the Developer ID one before release (below). Release notes report the verified executable's
code directory hash (CDHash) for each architecture. The packager accepts only
system dylibs on macOS. If a release starts bundling a framework or dylib, sign
it before signing the enclosing app, then verify the nested code with
`codesign --verify --deep --strict`. Gatekeeper can still block an ad-hoc signed
browser download.
[Developer ID](https://developer.apple.com/developer-id/) · [Customizing the notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)

### Developer ID signing and notarization

The Mac package jobs always seal ad-hoc and hold no Apple secrets. When the owner
has turned signing on, a separate `macos_sign` job in the protected
`apple-signing` environment repackages the build those jobs tested with the
Developer ID and the hardened runtime, notarizes and staples the app and its disk
image, starts it again and replaces the Mac artifacts. Release verification then
refuses any Mac archive that is not notarized. Every pull request that is ready
for review also starts an ad-hoc build carrying the hardened runtime. The secrets, the environment, how to
turn it on and how to check a signed app are in
[Developer ID signing and notarization](APPLE-SIGNING.md).

## Fork release process

The first packaged release of `fantuz/recordbox` is **0.5.0**. Each release goes
through a pull request: update root `VERSION`, `app/Cargo.toml`, the matching
package entry in `app/Cargo.lock`, and `docs/releases/<version>.md` together. The
release notes distinguish delivered changes from the application's existing
feature baseline and disclose the tracked test/security findings below.

After the release pull request passes its checks, merge it to the fork's `main`.
From 0.10.4, when **Build and package** finishes successfully for that push and
`VERSION` has no tag yet, **Publish a validated release bundle** runs by itself:
it creates the immutable `v<version>` tag at that exact validated commit and
publishes the verified bundle. A push to `main` that keeps an already released
`VERSION` publishes nothing, and a failed or cancelled main build publishes
nothing. A maintainer can still create and push the tag, or run the workflow by
hand (see below).

The tag starts the same **Build and package** workflow for that exact revision.
Before heavy builds, its version gate requires the tag, `VERSION`, Cargo manifest
and lockfile to agree. It can reuse every native package (from 0.9.21 including
the Windows on Arm archive, and the ASIO archive from 0.9.21 to 0.9.23) and the matching smoke artifacts from
**one completed, successful `main` push** of this workflow in the
same repository, for the exact tag SHA and embedded `VERSION`. PR/fork runs,
other branches/revisions, incomplete or expired sets, and mixed runs are refused.
Immutable artifact IDs select the original archives and smoke reports; the old
release bundle is not used as a substitute for verifying them again.

The complete application suite and a **fresh dependency-advisory audit** still
run on the tag.
Publication requires those gates plus fresh verification of the four standard
archives and their matching smoke evidence. From v0.5.5, the Windows and Linux
package jobs also supply CUDA 12 archives. The verifier checks their native
executables, CUDA imports, Pascal FP32 kernels, setup guide and checksums.
The one-song comparison runs on a physical GPU. [CUDA setup and test](CUDA12.md)

Apple Silicon packaging requests the native macOS 26 image on odd attempts and macOS 15 on even attempts. Each attempt uses the matching build cache. Both images build the ARM64 archive and launch the extracted app.

Draft pull requests run Linux and Windows checks and request no macOS runner.
The **Build and package** workflow runs the application tests and audit and
packages Windows x64, Windows on Arm and Linux x64. The database helper runs on
Linux and Windows, and the grid comparison and engineering guidance run on
Linux. The Mac packages, Developer ID signing, Intel Tahoe check, release
verification and Homebrew source install are skipped. **Build and security
checks (draft)** summarizes the draft results under its own check name.

Finish the batch and check the draft results before marking it **Ready for
review**. The `ready_for_review` event starts the full validation on the current
head. Opening, updating or reopening a ready pull request also starts full
validation. It reports **Build and security checks**, the branch ruleset's
required status in the checked-in configuration. Pushes to `main`, tags,
manual runs and the Homebrew pin's
`workflow_call` follow their existing conditions. `packaging/ci_targets.py`
sets each native matrix and `packaging/test_workflows.py` checks the runner
labels, conditions and status names for these events.

A new push cancels the older run of the same branch or pull request. A rerun (attempt 2 or later) queues in a concurrency group of its own, keyed by the head SHA it builds, so rerunning an obsolete run cannot cancel the current head's run, and a full rerun of a pull request run whose head has moved on stops in its first step. Reruns keep `cancel-in-progress` on within their own group: with it off, GitHub cancelled a rerun's own macOS job as superseded by "a higher priority waiting request" (#299, 27 Dec). Use **Re-run** on the current head's run.

**Packages from 0.10.0.** Each platform has one main archive with every feature
it can use, plus CUDA 12 archives for NVIDIA GPUs:

| Archive | Features | Built by |
| --- | --- | --- |
| `Recordbox-<version>-windows-x86_64.zip` | Windows ML (with the classic Radeon DirectML path), ASIO outputs, Rmx HID, Traktor Kontrol X1 USB. ASIO SDK under its GPLv3 option. | `packages` job, Windows: `native_checks.py build` (the `standard` variant on Windows x64 is the Windows ML build) and `build_archive.py --winml-runtime DIR --asio` |
| `Recordbox-<version>-windows-x86_64-cuda12.zip` | CUDA 12 STEMS, ASIO, Rmx HID, X1 USB. ASIO SDK under its GPLv3 option. NVIDIA's libraries are delay-loaded, so it starts without them. | `packages` job, Windows: `build_cuda12.py`, `build_archive.py --cuda12 --asio` |
| `Recordbox-<version>-windows-arm64.zip` | Rmx HID, X1 USB, CPU STEMS | `windows_targets` job |
| `Recordbox-<version>-linux-x86_64.tar.gz` | Vulkan + CPU STEMS, Rmx HID, X1 USB | `packages` job, Linux: `build_archive.py --vulkan` |
| `Recordbox-<version>-linux-x86_64-cuda12.tar.gz` | CUDA 12 STEMS, Rmx HID, X1 USB; the launcher lists missing NVIDIA libraries | `packages` job, Linux |
| macOS arm64 and x86_64 ZIPs | Metal STEMS, Rmx HID, X1 USB | `packages` job, macOS |

`packaging/native_checks.py` adds the platform features (`asio` on Windows x64,
`vulkan` on Linux x64) to every variant it builds; `build_cuda12.py` adds
`asio` on Windows. The Windows job fetches Steinberg's ASIO SDK, checks for a
licence notice and checks the archived GPLv3 text against its expected hash. Each Windows x64 ZIP carries the
GPL text, the SDK with its licence, and `ASIO-README.txt`, which points to the
recordbox source at that commit. CI starts the extracted Windows x64 ZIP on
Windows Server 2022 (build 20348, before Windows 11 24H2) and checks
`--stems-status`, `--stems-device`, CPU selection and `--package-check`; it
starts the extracted CUDA ZIP without an NVIDIA driver and checks that it
chooses the CPU and recommends the Windows x64 ZIP. For a fresh ASIO build, MSVC and bindgen both need
the SDK root on their include paths in addition to its subdirectories.
`packaging/set_asio_env.ps1` sets these paths in CI. The Windows x64 job
cleans only `asio-sys` after cache restore so an old library or generated
bindings cannot hide an SDK layout change. The Linux job runs the
Vulkan projection tests on Mesa's software driver against the main archive's
test harness. Release verification checks the Windows ML runtime files, the
GPL text, the Vulkan shader, the CUDA kernels and imports (and on Windows the
delay-loaded NVIDIA libraries), the guides and the checksums.
[Windows ML](WINML.md) · [CUDA](CUDA12.md) · [Vulkan](VULKAN.md) · [DirectML](DIRECTML.md)

From v0.5.6 to 0.9.23 the Windows runner also built a separate Radeon DirectML
archive, from v0.6.0 to 0.9.23 the Linux job a separate Vulkan + CPU archive,
and from v0.9.21 to 0.9.23 the `windows_targets` job a separate ASIO archive
(`-asio.zip`, GPLv3) beside Windows on Arm. The packager still accepts
`--directml-runtime`, `--vulkan` and `--asio` for those versions and names their
archives with the old suffixes.

Only the native compilation/smoke
jobs are skipped when that complete trusted set was explicitly selected.
If discovery finds no complete set or the API is unavailable, every native build
and smoke job runs as before. Artifact expiry/deletion after selection fails
publication closed: use **Re-run all jobs** to run selection again and fall back
to native builds. A failed-jobs-only retry retains the previous selection.
Artifacts normally expire after 14 days; a `main` build that asks for Developer
ID signing keeps its package and smoke artifacts for 31 days, so a tag can reuse
them for as long. Waiting for the exact merged `main` run
to turn green before tagging avoids a second Apple Silicon build request; free
hosted runner availability remains best effort. Existing tags are never moved,
and this workflow improvement only applies to tags containing it.

#### When a Mac job gets no runner

Hosted macOS runners are sometimes short (#308). Such a job ends as cancelled with
"The job was not acquired by Runner of type hosted even after multiple attempts",
and the run fails through its gate. Each Mac package and signing job then asks for
its other image on even-numbered attempts (Apple Silicon: macOS 26 and 15; Intel:
macOS 15 and 26). **Rerun jobs that got no runner**
([rerun-unacquired.yml](../.github/workflows/rerun-unacquired.yml)) reruns the
failed jobs of **Build and package**, **Homebrew source install**, **Pin
Homebrew to the published release** and **rekordbox-db-helper** (its Apple Silicon
job, #325) by itself when every failed job is one that got no runner, or the gate,
up to 15 attempts per run. Any other failure waits for a person. It never reruns a
run whose head has moved on: a pull request run must still match the pull request's
head, and any other run must still be the newest run of its workflow for its branch
and event. The database helper's workflow runs only for changes to its paths, so a
later `main` commit that does not touch them leaves its newest run current. A rerun
of `macos_sign` asks the reviewer to approve again. The 0.11.13 release build (run
52680129821) shows it working: attempts 2 and 3 were started by the workflow after
"not acquired" cancellations.

A rerun keeps the event of its first attempt. Rerunning a run that started while
the pull request was a draft repeats the draft subset (everything but macOS),
even after the pull request is marked ready. The attempt warns and reports the
draft status on that head. Before merging, open the current head's **Build and
package** run and verify it reports **Build and security checks** and includes
both native Mac package jobs and release asset verification. If the version
changes, also check the Intel Tahoe smoke test. To retry an unassigned Mac job, use
**Re-run failed jobs** on that full run after it finishes. Draft reruns cannot
fill in a missing Mac result or replace the required check.

Runner capacity alone does not hold a pull request. When the only missing results
are Mac jobs that got no hosted runner, and the pull request's Apple Silicon package
has passed, a maintainer may merge: the push build on `main` builds and tests both
Mac packages again, and a release cannot publish without them, because release
verification and the tag build require every native package.

If a tag build cannot acquire a runner, maintainers can run **Publish a
validated release bundle** from the default branch with the existing tag. It
requires a complete, successful `main` build for that exact tagged commit and
verifies the bundle before making the release public.

From 0.9.21, a maintainer without a local Git client can tick **create_tag**
when running that workflow on the default branch with the new version tag. It
tags the current head of `main` only if its `VERSION` matches the tag, the tag
does not exist yet and that commit has a complete, successful `main` build;
then it publishes from that build's verified bundle in the same job. A tag made
with the workflow's own token starts no tag build, so this path does not repeat
the application suite and advisory audit that the `main` build already ran.
The Homebrew pin starts after successful release publication, not after an
ordinary `main` build. A maintainer-pushed release tag still triggers it when
the tag build publishes. If reconciliation is interrupted, run **Pin Homebrew
to the published release** on `main`.

`packaging/prepare_release.py` validates the notes, complete archive/checksum set,
and each archive's manifest, source revision, runtime/file hashes and target,
together with the native smoke evidence. From 0.11.5 it also requires the
Windows x64 Setup and both macOS disk images. It binds each one to its verified
archive through the `installer.json` evidence in that target's smoke artifact.
The evidence covers the installer and archive digests, the source commit and
version and every native install, upgrade, downgrade and uninstall or mount and
seal check. For the Macs, it also requires a digest of the mounted app that must
equal the ZIP's. The installers travel in the same `recordbox-*` and `smoke-*`
artifacts as the archives, so a tag build that reuses a `main` build selects the
same set. [Installers](INSTALLERS.md)
Its required `--repository owner/repo` argument sets the download destinations;
CI passes `--repository "$GITHUB_REPOSITORY"`. The checked-in
`docs/releases/<version>.md` contains a short introduction, then an empty
Downloads placeholder before the first section:

```markdown
# Recordbox <version>

One or two sentences summarizing the release.

<!-- recordbox-downloads:start -->
<!-- recordbox-downloads:end -->

## Changes
```

Do not paste a table or a second Downloads heading into the notes. CI checks the
placeholder before native builds. The publisher fills it with the platform
archives, checksums and commit log for the exact repository and tag, so readers
can find them near the top of the published description. Historical notes still
use the renderer's previous fallback when recovering an older release.

From 0.11.7 the [download template](../packaging/release_downloads.md)
groups installers with the standard archives, then lists CUDA builds and
standalone helpers separately. Write inline guide links relative to the note
(e.g. `[Sync](../LIBRARY-SYNC.md)`). The renderer checks the file and Markdown
heading and expands the path at the release tag. Use a full commit ID when
pinning a file in a companion project.

The metadata gate checks historical references against the fetched tags. If
a planned version never shipped, label the note **Archived milestone.** and
link to the release that includes those changes. Remove the original table
and comparisons that use the missing tag. Run the same check in a clone
with the full set of published tags.

```sh
PYTHONPATH=packaging python -c "from release_links import validate_history; validate_history('fantuz/recordbox')"
```

Keep the full download block within the first 9,997 characters of the
rendered description. GitHub truncates longer previews in the releases list.
The check counts expanded links through the closing marker. Detailed notes
can follow the table.

The preflight, bundle preparation and publisher check the complete description
against the expected assets. Every asset must appear once in the generated
table. A stale URL elsewhere also fails validation. Keep approved edits to
published descriptions separate from bundle recovery. Editing the description
does not change the original bundle, so a verification rerun can report a
description mismatch. Preserve the existing tag, provenance markers, hashes
and asset bytes.

From 0.11.4 each release also carries `rekordbox-db-helper-VERSION-PLATFORM-ARCH.zip`
for macOS (Apple Silicon and Intel), Windows x64 and Linux x64. Starting with 0.11.7,
release bundles also include a native Windows Arm64 helper ZIP and its embedded copy. The package job for that
target builds it with `packaging/db_helper_kit.py`, runs the helper from the extracted ZIP
and adds it beside the Recordbox archive. Before staging, `prepare_release.py` checks each
ZIP's checksum, single `rekordbox-db-helper` folder, file list and modes, that its guide,
queries, licence and scheduling script match the tagged source, and the executable's
format and architecture. The verifier compares every standalone file's name, SHA-256 and
permissions with the copy in the corresponding standard archive under
`extras/rekordbox-db-helper` (inside `Recordbox.app/Contents/Resources` on macOS).
CUDA 12 variants omit this folder by design (#238): the helper has no GPU code, so CUDA
users take the standalone ZIP for their platform. `build_archive.py` refuses `--db-helper`
with `--cuda12`, and the verifier refuses a variant archive that embeds the folder.
For development builds still numbered 0.11.6,
CI tests the embedded Windows Arm64 helper and uploads its standalone ZIP as a preview.
The published 0.11.6 release keeps its original four helper ZIPs.

`packaging/publish_release.py` creates a draft GitHub Release, uploads the
platform archives, the helper ZIPs, `COMMIT-LOG.txt` and `SHA256SUMS`, and verifies the uploads
before publishing. If the release is already public, a rerun uses read-only
requests to compare the tag, release notes and every asset's size and SHA-256
with the prepared bundle. A mismatch fails the job. Publication jobs run one
at a time, and only a newer stable version can become latest.
Pull-request runs and ordinary branch pushes do not
publish. A tag workflow publishes only to the repository where that tag was
pushed: a tag in this fork does not create an upstream tag or release. If upstream
adopts the workflow, its maintainer enables Actions and pushes a matching version
tag there to start that repository's own release.

Download the archive for your operating system and architecture and the release's
`SHA256SUMS` file. Verify the checksum before extraction. Until the owner turns on
[Developer ID signing](APPLE-SIGNING.md), the Mac ZIPs ship with an ad-hoc seal and
without Apple notarization; each release's notes say which.

`python packaging/run_tests.py --output reports` runs the complete serial
application suite and requires a complete successful result with no failed
tests. The former PDB overflow failure allowance has been removed. Compilation
errors, failed tests, incomplete or filtered runs fail the check. Ignored tests
remain visible in the retained report; they are not counted as executed
coverage. Serial execution avoids existing shared test-fixture races.

**No new dependency advisories** retains the raw cargo-audit JSON, stderr and
exit status. `.github/security/advisory-baseline.json` records the exact unresolved
findings. A new vulnerability/unsoundness, changed package/version/source, stale
baseline, filtered report or execution error fails the check. Informational
findings remain visible. An accepted advisory baseline does not mean a clean
security audit; remaining entries still need separate remediation.

**Tests and lint report** checks formatting and reports Clippy warnings. The
application crate is rustfmt-clean, so `cargo fmt --all -- --check` must report no
changes; a failure names the first places to fix. Run
`cargo fmt --manifest-path app/Cargo.toml --all` before committing. The
formatting-only commits are listed in `.git-blame-ignore-revs`. `app/src/analysis.rs`,
`app/src/analysis/` and `app/src/model.rs` are marked `#[rustfmt::skip]`: the beat-grid
reconstruction harness patches them by exact text, so reformat them only together with it. Clippy uses
`--cap-lints warn` so its existing deny-by-default lint findings are visible without
requiring Rust source cleanup; compilation/type errors still fail. Regular builds
and tests retain their normal compiler lint policy. After the Clippy baseline is
cleaned up, make `cargo clippy --all-targets -- -D warnings` strict too.
Native GUI smoke is a rendering/startup check, not a substitute for exercising
real library imports, audio playback, USB devices or signed installers.
The full serial application suite and Clippy run on Linux. Every native package
job runs backup, SQLCipher/WAL, audio-import, analysis-path migration, browser
cache, playback and PDB-boundary regressions plus GUI smoke. To run the full
serial suite, start **Build and package** with `windows_full_tests` or
`macos_full_tests` enabled. Each selected target reuses its standard package job's
test executable and saves the result in its own artifact such as
`checks-windows-full-*` or `checks-macos-arm64-full-*`. The standard Intel package
job uses macOS 15 and macOS 26 on even-numbered reruns. Pull-request Homebrew
installs use macOS 26 on both architectures and macOS 15 on even-numbered reruns;
tap promotion keeps macOS 26 on Apple Silicon and macOS 15 on Intel (#78). Every
pull request that changes `VERSION` also
launches that run's exact Intel ZIP on macOS 26 and checks its bundle seal before
and after startup; enable `macos_intel_tahoe` on a manual **Build and package** run
for the same check at other times. A push to `main` never runs this check, but
since #308 the Intel package job itself asks for `macos-26-intel` on even-numbered
reruns, so a rerun of the publishing push can wait for that image. The separate
`macos-intel-tahoe-check-*` artifact
records the runner OS, architecture, screenshot and smoke report.

The optional USB real-export oracle group is explicitly ignored and requires
`RECORDBOX_TEST_ORACLES` fixtures. See
[Contributing](../CONTRIBUTING.md#optional-format-oracles) for the targeted command
and explicit fixture requirements.

On native macOS, also run:

```sh
set -o pipefail
cargo test --locked --manifest-path app/Cargo.toml --bin recordbox \
  stems::htdemucs::tests::metal_kernels_match_reference_graph \
  -- --exact --nocapture 2>&1 | tee metal-test.log
```

This existing test returns early when `Device::new_metal(0)` fails. Cargo's `ok`
alone therefore does not prove GPU execution. Actual execution prints all four
`fused kernels vs reference` lines for `drums`, `bass`, `other`, and `vocals`.
Report Metal execution as unverified if these are absent. No checkpoint or audio
download is needed; its inputs are synthetic. Candle 0.11.1 embeds shader source
and compiles it through Metal at runtime, so a separate Metal command-line
toolchain download is unnecessary.

## Package a build

For a native ARM64 macOS build, from the repository root:

```sh
python packaging/build_archive.py \
  --binary app/target/release/recordbox \
  --platform macos --arch arm64 --macos-ad-hoc-sign \
  --source-commit "$(git rev-parse HEAD)" --output dist/macos-arm64
```

Use `--arch x86_64` on a native Intel build. `lipo` checks the actual architecture;
`otool` supplies the minimum macOS version and linked dylibs. External/Homebrew or
unresolved `@rpath` dylibs cause packaging to fail. The normal native SQLCipher
build uses Apple CommonCrypto/Security/CoreFoundation; leave OpenSSL overrides
unset for this build. In release builds `--macos-ad-hoc-sign` seals the app bundle
before archiving. Homebrew seals its locally configured bundle after installation.

The output contains `Recordbox.app`, a ZIP, and its SHA-256 sidecar. `Info.plist`
uses the Cargo version, bundle identifier `io.github.adamsardo.recordbox`, and the
executable's deployment target. Branding/fonts and shader text are already
embedded. No asset tree or vendor application's resources are copied.

For Windows, use an MSVC developer shell where `dumpbin` is available. Supply
only trusted build-runtime directories, for example the pinned vcpkg
`installed/x64-windows/bin` and Visual Studio's
`VC/Redist/MSVC/<version>/x64/Microsoft.VC143.CRT`:

```text
python packaging/build_archive.py --binary app/target/release/recordbox.exe
  --platform windows --arch x86_64 --source-commit <full-git-commit> --output dist/windows
  --runtime-dir <vcpkg>/installed/x64-windows/bin
  --runtime-dir <Visual-Studio-VC-redist>/x64/Microsoft.VC143.CRT
  --runtime-notice <vcpkg>/installed/x64-windows/share/openssl/copyright
```

The command above is shown across lines for readability; use your shell's line
continuation syntax. `dumpbin` is run on the EXE and each required DLL. Only the
recursive dependency closure is copied. This includes `libcrypto-3-x64.dll` and
any imported VC++ redistributable DLLs; it does not bulk-copy `libssl`, OpenSSL
providers, debug runtimes, or files found through arbitrary `PATH` entries.
Windows/API-set DLLs stay external. A missing DLL or architecture mismatch fails
packaging. Pass additional runtime license/notice files with `--runtime-notice`.
The workflow pins vcpkg to `9eec002df1cd109f8f104cd966a763daf9751489`
(OpenSSL 3.6.5, port revision 2). VC runtime DLLs come only from the official
Visual Studio redistributable directory; see Microsoft's
[redistribution guidance](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files?view=msvc-170)
and [VS 2022 redistributable list](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution).

The STEMS downloader uses `ureq` with rustls and AWS-LC.
Building AWS-LC for Windows on Arm requires `clang-cl`. Its build script looks
on `PATH` and in Visual Studio (the **C++ Clang Compiler for Windows** component).
Build with `--target aarch64-pc-windows-msvc` and pass
`--arch arm64` with the `arm64-windows` vcpkg directory and the `arm64`
redistributable directory; the binary is then under
`app/target/aarch64-pc-windows-msvc/release/`. `--asio` packages a Windows
x86_64 build made with the `asio` feature: `runtime-manifest.json` records
`target.audio` as `asio`, and the GPLv3 text must be passed as the runtime
notice `COPYING-GPL-3.0.txt`. From 0.10.0 every Windows x86_64 archive needs
`--asio`, and the main one `--winml-runtime DIR` (fetched with
`packaging/winml_runtime.py DIR`). Before 0.10.0 `--asio` named a separate
`-asio` archive of the standard build.

For Linux:

```sh
python packaging/build_archive.py \
  --binary app/target/release/recordbox \
  --platform linux --arch x86_64 \
  --source-commit "$(git rev-parse HEAD)" --output dist/linux
```

`readelf` checks architecture and records the highest referenced GLIBC/GLIBCXX/
CXXABI versions. Build on the oldest supported distribution: a build against a
newer glibc will not become compatible with older systems by archiving it.
`ldd` records linked system dependencies. Unresolved or non-system libraries must
be supplied explicitly through `--runtime-library` or `--runtime-dir`; selected
non-system libraries go under `lib/`. A small launcher adds that directory to the
loader path. System glibc, graphics/audio drivers, ALSA and OpenSSL remain runtime
requirements rather than being copied from the build host.

On Ubuntu 22.04, the ordinary runtime baseline includes `libasound2` and `libssl3`
(glibc 2.35); newer distribution package names can differ. The archive manifest,
not that example, records the actual linked ABI baseline. X11/Wayland/OpenGL
libraries loaded dynamically do not appear in `ldd`: a desktop must provide
`libX11`, `libX11-xcb`, `libXcursor`, `libXi`, `libxkbcommon`,
`libxkbcommon-x11`, `libGL`/`libEGL`, or the selected Wayland client/cursor/EGL
stack. Native file dialogs also need a working XDG Desktop Portal and backend.

Every Linux archive, the CUDA 12 one included, carries the read-only
`tools/recordbox-linux-audio-check.sh` (mode 0755, from `packaging/linux/`) and
`LINUX-LOW-LATENCY.md` (from `docs/`). Packaging fails without them, release
verification compares both with the tagged source, and the Debian preview
installs them under `/usr/lib/recordbox`. The tests job runs ShellCheck on the
script at warning level, and `packaging/test_linux_audio_check.py` runs it
against synthetic logs and a simulated PipeWire.
[Linux low-latency guide](LINUX-LOW-LATENCY.md)

Archives carry the application-source MIT notice, Inter notice and full OFL, LAME source/rebuild notices, and any applicable Mixxx or runtime notices, including the licence and credit guide. These identify the underlying components, not a single licence for the entire archive. [Licences and credits](LICENSING-AND-CREDITS.md). The
manifest records the caller-supplied source revision, Cargo manifest/lock hashes,
version, target, runtime requirements, file hashes and permission modes. The
macOS bundle seal (ad-hoc, or Developer ID once signing is on) covers the sealed executable and resources. The release's
ZIP checksum covers the completed bundle. This
metadata identifies the build; it does not recover source provenance from a
binary. The packager never scans a home directory or copies music, databases,
models, credentials, screenshots, or caches. It refuses to overwrite prior output.

## Smoke the extracted archive

```sh
python packaging/smoke_app.py \
  --archive "dist/macos-arm64/Recordbox-$(cat VERSION)-macos-arm64.zip" \
  --output smoke/macos-arm64 --timeout 240
```

Use the corresponding ZIP/TAR.GZ on Windows/Linux. This extracts the archive,
checks its manifest hashes, verifies the macOS bundle seal (ad-hoc, or Developer ID with its stapled ticket), and runs the extracted entrypoint. `--help` lists
supported launch options and exits. To exercise the graphical app, the
helper uses `--screenshot` mode, removes inherited
`PREPDECK_*` research flags, and assigns a fresh temporary `PREPDECK_DATA` directory.
The app generates synthetic demos there; screenshot mode skips rekordbox library
sync and automatic stem downloads. Temporary demo audio/database files are removed
after the run. The archive remains free of these files. Startup may check whether
an existing rekordbox database path exists; it does not open it in this mode.

Smoke requires both a zero exit status and a complete PNG with valid chunk CRCs.
It writes a synthetic screenshot, application log, and `smoke.json`. Loader
overrides are removed; Windows uses a system-only child `PATH` and explicitly
loads bundled DLLs before GUI startup. A successful smoke demonstrates archive
startup and rendering, not audio hardware operation or feature parity. A runner
without a working graphics session must report that limitation as a smoke failure.
For headless Linux, use an X11 session such as `xvfb-run` with Mesa software GL.

If a hosted Windows runner cannot initialize desktop OpenGL, CI can supply a
pinned, SHA-256-verified Mesa x64 release directory only for the test:

```text
python packaging/smoke_app.py --archive <Windows-ZIP> --output smoke/windows
  --windows-opengl-dir <verified-Mesa-extraction>/x64 --timeout 240
```

This optional hook runs **after** the archive's manifest/hash verification. It
checks both `opengl32.dll` and `libgallium_wgl.dll` and their non-OS dependency
closure with `dumpbin`, requires x86_64 throughout, and copies only that closure
into the temporary extracted application. Unknown dependencies or conflicting
application DLLs fail the test. It sets `GALLIUM_DRIVER=llvmpipe` and
`LIBGL_ALWAYS_SOFTWARE=1` for the child processes. `smoke.json` records the temporary
override and each driver file's SHA-256. The original ZIP, application manifest,
and distribution files are unchanged; Mesa is never shipped in the product
archive. CI pins [Mesa 26.2.7 MinGW x64](https://github.com/pal1000/mesa-dist-win/releases/tag/26.2.7)
and verifies its download SHA-256 before extraction. That test build requires
SSSE3; hosted x64 runners provide it. Upstream Mesa/component and distribution
tool notices apply to this external test dependency.

The smoke report also records the child's exit status and whether its temporary
profile/database were created, even when no screenshot appears. These are startup
diagnostics, not substitutes for the required PNG. In the current application,
graphics initialization precedes profile creation; a zero exit with neither
profile nor PNG therefore does not count as a successful smoke test.

Windows x64, Windows on Arm and Linux x64 have supported archives.
Finder, Apple Music, Audio MIDI Setup, Metal and the `diskutil` eject action use
macOS integrations. USB auto-discovery scans `/Volumes`. Native menus attach on
macOS and the menu state can suppress some shortcuts on other platforms.
Windows reports physical memory through the system API.
Windows certificate signing is not performed. Developer ID signing and
notarization are performed only once the owner turns them on
([Developer ID signing and notarization](APPLE-SIGNING.md)).
