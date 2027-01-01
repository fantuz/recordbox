# Security checks and release verification

Start with the [official downloads](https://github.com/fantuz/recordbox/releases/latest). To report a security issue, use the [private reporting policy](../SECURITY.md).

## What the checks cover

| Check | Scope | Evidence |
| --- | --- | --- |
| Build and security checks | The checked-in ruleset policy requires the full check for ready PRs. Draft CI covers Linux and Windows x64 and Arm, including tests, formatting and advisory checks. The ready run adds the Mac packages and any applicable release checks. | [Workflow](../.github/workflows/build.yml) · [Contributor guide](../CONTRIBUTING.md#what-ci-covers) |
| CodeQL | Separate source analysis required by the checked-in default-branch policy. This analyzes supported source and workflow configurations. | [Runs](https://github.com/fantuz/recordbox/actions/workflows/github-code-scanning/codeql) · [Security overview](https://github.com/fantuz/recordbox/security) |
| RustSec | Compares the app lockfile to the reviewed advisory baseline and audits the pinned Prolink lockfile separately. New or changed app advisories fail the gate. See the baseline and contributor rules before changing an exception. | [Baseline](../.github/security/advisory-baseline.json) · [Package checks](BUILD-AND-PACKAGING.md) |
| Dependabot and Clippy | Dependabot generates alerts and checks Cargo and Actions for weekly updates. Routine patch updates are bundled within each ecosystem. Security updates stay on their own path. Clippy reports findings for review. The build also requires its Rust formatting step to pass. | [Schedule](../.github/dependabot.yml) · [Contributor guide](../CONTRIBUTING.md#local-checks) |
| Publishing and Homebrew | The release job checks the expected commit, asset inventory, package smoke evidence and hashes. Homebrew promotion verifies the release and uses native Mac checks. | [Publish workflow](../.github/workflows/publish-validated.yml) · [Homebrew promotion](../.github/workflows/homebrew-pin.yml) |

Before merging, review the full run and CodeQL for the exact PR head. The repository ruleset was inactive when this guide was prepared, so a merge button alone cannot establish that the checks passed.

A checksum confirms that a file matches the manifest you obtained. Download both from the intended GitHub release. On macOS, the Developer ID signature identifies the signer and notarization records Apple's checks. These checks and the automated scans have limited coverage. They cannot establish runtime safety for every input, device or driver. [Apple's Gatekeeper guide](https://support.apple.com/en-us/102445)

## Package evidence for v0.11.15

[Release and hashes](https://github.com/fantuz/recordbox/releases/tag/v0.11.15) · [Native build and signed Mac packages](https://github.com/fantuz/recordbox/actions/runs/53045796668) · [Publication](https://github.com/fantuz/recordbox/actions/runs/53056032121) · [Homebrew promotion](https://github.com/fantuz/recordbox/actions/runs/53056523134)

| Download | Verification |
| --- | --- |
| macOS Apple Silicon and Intel ZIP and DMG | Developer ID signed and notarized in the release run. Check the app signature and stapled ticket. |
| Windows x64 Setup and portable ZIPs, including Windows Arm | Check the release hashes and package evidence. The Setup and Windows ZIPs ship without Authenticode. |
| Linux x64 standard and CUDA archives | Check the release hashes and package evidence. |
| Homebrew cask | Checks the release ZIP's hash for the selected Mac. The installed app retains that release's signature. |
| Homebrew formula | Builds from the pinned source revision, then applies a local ad-hoc signature. |
| Standalone database helper ZIPs | Check each ZIP against the manifest and review the helper's separate build evidence. Use the app's signing claims only for components covered by those checks. |

The bundled Prolink binaries and standalone database helper have separate source and build paths. Read the [packaging guide](BUILD-AND-PACKAGING.md), [installers](INSTALLERS.md) and [Apple signing guide](APPLE-SIGNING.md) for their boundaries. Confirm the release notes for other versions. Mac releases through 0.11.12 used ad-hoc sealing.

## Check a download

Download the selected asset and its `SHA256SUMS` from the same release. Compare the complete digest on the line for the exact filename. If the values differ or the filename is missing, discard the download.

| System | Command for a downloaded file |
| --- | --- |
| Windows PowerShell | `Get-FileHash -Algorithm SHA256 -LiteralPath 'Recordbox-0.11.15-windows-x86_64-setup.exe'` |
| Linux | `sha256sum Recordbox-0.11.15-linux-x86_64.tar.gz` |
| macOS | `shasum -a 256 Recordbox-0.11.15-macos-arm64.dmg` |

For a notarized Mac release, run the following on the extracted or installed app.

```sh
codesign --verify --deep --strict --verbose=2 Recordbox.app
codesign --display --verbose=4 Recordbox.app
spctl --assess --type execute --verbose=4 Recordbox.app
xcrun stapler validate Recordbox.app
```

Check the Developer ID and team against the [signing guide](APPLE-SIGNING.md#what-the-owner-sets-up). Gatekeeper should report *Notarized Developer ID*. Review [first launch](MACOS-FIRST-LAUNCH.md) for ad-hoc packages and [Homebrew installation](INSTALL.md#homebrew-on-macos) for the cask and source formula.

## Separate qualification

The release checks exercise disposable libraries and specified native test workloads. [Recovery](RECOVERY.md) records renderer and controller limits. A real Apple Music authorization and library load from the notarized distribution remain tracked in [#326](https://github.com/fantuz/recordbox/issues/326).
