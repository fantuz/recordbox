# Open recordbox on macOS

The GitHub ZIP contains a standalone `Recordbox.app`. It runs without Homebrew, Xcode or Rust. From 0.9.16 to 0.11.12, ZIPs carry an **ad-hoc bundle signature** so macOS can verify the bundle seal. They ship without an Apple Developer ID signature or notarization ticket, and macOS may block the first launch of a browser download. From 0.11.13 a release can be [Developer ID signed and notarized](APPLE-SIGNING.md); its release notes say which. macOS then only asks once whether to open an app downloaded from the internet, and the steps below for a blocked app do not apply. [Official recordbox releases](https://github.com/fantuz/recordbox/releases)

## Verify your download

1. In **Apple menu → About This Mac**, choose the **arm64** ZIP for an Apple silicon chip or the **x86_64** ZIP for an Intel processor.
2. Download the ZIP and `SHA256SUMS` from the **same recordbox release**. Open `SHA256SUMS` in a text editor and find the line with your ZIP's exact filename.
3. In Terminal, type `shasum -a 256` followed by a space. Drag the **ZIP** from Finder into Terminal and press Return. Compare all 64 hexadecimal characters with the value on that line. If they differ, discard the download.
4. Double-click the verified ZIP, move `Recordbox.app` to **Applications**, then double-click the app in Finder. If it opens, setup is complete.

From 0.11.5 each release also offers a disk image per architecture (`Recordbox-<version>-macos-arm64.dmg` or `-x86_64.dmg`) with the same app. Verify the DMG against `SHA256SUMS` the same way, open it and drag Recordbox onto **Applications**. The disk image does not change the first-launch steps below. [Installers](INSTALLERS.md)

The matching digest confirms you received the archive published with that release. The decision to trust the publisher is yours.

## If Recordbox reports a temporary location

macOS can run the downloaded app from an App Translocation mount even after you copy it into Applications. Recordbox checks the running executable at launch. The notice and the package report in **Preferences → Extensions → STEMS** identify this condition without recording the temporary path. The check leaves the app, library and macOS security settings alone.

After playback, quit Recordbox, eject the installer disk image if mounted and open the verified copy from Applications. If the notice returns, share the package report and macOS version with support. For a physical installation check, open the browser-downloaded app in Finder and inspect the running process in Activity Monitor under **Open Files and Ports**. A package check launched separately in Terminal describes that separate process.

### Record a Finder launch for support

For [#80](https://github.com/fantuz/recordbox/issues/80), keep the original
browser download and its quarantine attributes. Verify the download as above
before opening the installed app in Finder. Locate its PID in Activity Monitor.
From a Recordbox source checkout with Python 3.11 or newer, run the following
command with your PID, original file, its SHA-256 from `SHA256SUMS` and the
signed executable CDHash for your architecture in the same release notes.

```sh
python3 packaging/check_macos_launch.py --pid 12345 \
  --download "/path/to/original.zip" --sha256 "64_HEX_DIGITS" --cdhash "40_HEX_DIGITS"
```

Use the original DMG instead of the ZIP for a disk-image install. The default
copy is `/Applications/Recordbox.app`. Supply `--app` for another location.
The check reads the [process executable path](https://github.com/apple-oss-distributions/xnu/blob/main/libsyscall/wrappers/libproc/libproc.h),
verifies the bundle seals (ad-hoc, or Developer ID in a notarized release),
reports which one the app carries and compares executable digests. It leaves the app,
quarantine and trust settings untouched. Share the JSON with the release
version. Paths, PIDs and quarantine contents are omitted.

Exit 0 indicates an `installed` launch. Exit 1 means the verified copy ran
from a `translocated` mount or a `different_copy` ran. Exit 2 means inspection
or verification failed. A `null` quarantine value means the attribute could
not be read. This check cannot establish notarization or Gatekeeper approval.

## If macOS cannot verify the developer

If the message says the developer cannot be verified or Apple cannot check the app for malicious software, dismiss the message. If you trust this copy and choose to run it, open **System Settings → Privacy & Security**, scroll to **Security**, find the entry for **Recordbox**, and click **Open Anyway**. Confirm and authenticate if prompted. Apple makes this option available for about an hour after the blocked launch. This approval applies to the selected app. [Apple’s illustrated instructions](https://support.apple.com/en-us/102445#openanyway) · [Mac User Guide](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac)

## If macOS says the app is damaged

Compare the ZIP with `SHA256SUMS` before retrying. From 0.9.16, you can also check the extracted bundle after moving it to Applications.

```sh
codesign --verify --deep --strict --verbose=2 /Applications/Recordbox.app
```

A valid bundle seal confirms the files match the signature. Gatekeeper can still deny launch based on its policy. If the seal check fails, or a fresh verified copy still shows **is damaged** with only **Cancel** and **Move to Bin**, share the recordbox version, your macOS version and the verification output in a bug report. If macOS says the app **will damage your computer**, stop. On an organization-managed Mac, your administrator may control which apps you can approve. [Apple’s explanation of the alerts](https://support.apple.com/en-us/102445) · [Apple deployment guidance](https://support.apple.com/guide/deployment/app-security-on-a-mac-dep323ab8aa3/web)

## Homebrew installation

The Homebrew **cask** installs the same prebuilt app as the GitHub ZIP, unchanged: ad-hoc signed, or notarized when that release is. The **formula** builds tagged source on your Mac and signs that local build ad hoc; it is never notarized. Apple-issued publisher identification and notarization require separate steps. [Homebrew installation instructions](../README.md#homebrew-on-macos)
