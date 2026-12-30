# Developer ID signing and notarization

From 0.11.13 the **Build and package** workflow can sign the macOS apps with a
Developer ID and have Apple notarize them (#80). Signing is off until the owner
turns it on. Until then every Mac ZIP and disk image keeps the ad-hoc seal described
in [Build and packaging](BUILD-AND-PACKAGING.md#distributing-a-macos-app-to-djs).

The setup follows the one the owner's other projects already use for signed releases:
`fantuz/entropy-service`, `fantuz/DNSProxy`, `fantuz/prolink` and `fantuz/onetagger`
(`fantuz/adamaudio-controller` uses the same layout but has not published a signed
build yet). They all keep the same seven secrets in a protected `apple-signing`
environment with a reviewer, and sign in a job of its own.

## How a signed build runs

1. The two Mac package jobs build, test and package the app as always, with an
   ad-hoc seal. They never see an Apple secret. When signing is wanted, each
   keeps the tested `recordbox` binary, `rekordbox-db-helper` and the prolink
   companion in one TAR, with their SHA-256, the architecture, the commit and the
   macOS deployment target (`packaging/macos_signing.py pack-input`).
2. Every package job, signed or not, also starts an ad-hoc build that carries the
   **hardened runtime**. Only the Developer ID seal adds it to a release, so a pull
   request shows whether the app still starts under it before anything is signed.
3. `macos_sign` runs once per architecture in the `apple-signing` environment, so
   it waits for the reviewer. Before any secret is read it checks the TAR: only the
   expected files, the right architecture and commit, and digests that match
   (`unpack-input`). The manifest travels inside the same TAR, so the digests show
   the files arrived intact and complete, not where they came from: the TAR's
   provenance is the run's own artifact, downloaded by name from this run.
4. `packaging/macos_keychain.sh setup` is the only step that receives the secrets.
   It refuses a run from another repository, event or ref, checks each secret's
   encoding, drops invisible characters from the identity and team ID, imports the
   certificate into a temporary keychain, pins Apple's Developer ID G2
   intermediate, checks the identity belongs to the team and stores the
   `notarytool` credentials.
5. The job signs the helper once, seals the app with the Developer ID, the hardened
   runtime and a secure timestamp (`build_archive.py --macos-developer-id`), submits
   it to Apple, staples the ticket and requires Gatekeeper to assess it as
   *Notarized Developer ID* (`macos_signing.py notarize`). The disk image is
   signed, notarized and stapled too (`build_macos_dmg.py --notarize`).
6. It starts the notarized app, checks `codesign`, `spctl` and `stapler validate`,
   deletes the keychain whatever happened, and replaces the target's
   `recordbox-macos-*` and `smoke-macos-*` artifacts with the signed ones. Tag
   builds reuse those `main` artifacts.
7. **Verify release assets** waits for `macos_sign`. When signing was wanted it
   refuses any Mac archive that is not Developer ID signed and notarized
   (`prepare_release.py --require-macos-developer-id`), and the gate job fails if
   `macos_sign` did not succeed. The disk images are checked the same way: their
   `installer.json` must record a Developer ID signature, an accepted notarization
   and a stapled ticket. The release notes then say the app is notarized.

`macos_sign` also waits for the tests and the advisory audit, so the reviewer is
never asked to approve signing a build that has already failed. The signing input
is kept for 31 days, longer than the 30 days an `apple-signing` approval can wait.
In a build that asks for signing, the `recordbox-*` and `smoke-*` artifacts that
release verification reads after the approval are kept for 31 days too, so a late
approval still finds them (#316); other runs keep them for 14 days. If the
approval lapses, run the whole `main` build again.

**Entitlements.** The app bundle requests one entitlement,
`com.apple.security.automation.apple-events` (`packaging/recordbox.entitlements`).
**Load iTunes** asks the Music app for its library by running `/usr/bin/osascript`
(`app/src/itunes.rs`), and under the hardened runtime macOS refuses those Apple
Events without it (error -1743). `Info.plist` carries `NSAppleEventsUsageDescription`,
the sentence macOS shows the first time Recordbox asks the Music app. The Developer
ID seal and CI's ad-hoc hardened-runtime build both pass the file to `codesign`, and
the packager reads the entitlement back from the sealed app. The helper and the
prolink companion send no Apple Events and get none. Recordbox opens no microphone
input on macOS and uses no JIT. Reading `Library.xml` directly needs no entitlement.
Whether Load iTunes works in a notarized build has **not been checked on a Mac
yet** (#315).

## What the owner sets up

Repository settings cannot be changed by the workflow or by an agent session.

| Where | What |
| --- | --- |
| Settings → Environments → `apple-signing` | Required reviewer: the owner. Deployment branches and tags: `main` and `v*`. For the first manual run, also the branch being tested; remove it afterwards. |
| The environment's secrets | The seven secrets below. Environment secrets reach only jobs that name the environment. |
| Settings → Secrets and variables → Actions → Variables | `RECORDBOX_MACOS_DEVELOPER_ID` = `true`, only after a signed manual run has passed. |

| Secret | Contents |
| --- | --- |
| `APPLE_CERTIFICATE_P12` | Base64 of the **Developer ID Application** certificate and its private key, exported from Keychain Access as `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | The password chosen for that `.p12` |
| `APPLE_SIGN_ID` | The certificate's SHA-1, 40 hex digits (`security find-identity -v -p codesigning`). Colons, spaces and lower case are accepted. |
| `APPLE_TEAM_ID` | The 10-character Apple team ID |
| `APPLE_API_ISSUER` | App Store Connect API issuer ID |
| `APPLE_API_KEY_ID` | App Store Connect API key ID |
| `APPLE_API_KEY_P8` | The `.p8` key, as downloaded (PEM) or as Base64 of the file |

The owner handles the private key, the `.p12` password and the one-time `.p8`
download. Nobody else needs to see them.

**Certificate.** Apple allows five Developer ID Application certificates per team.
In December 2026 the team had five, one per signed project plus one created on 27
December, so recordbox reuses one of them rather than creating a sixth: the owner
chose the **prolink** certificate (29 December 2026). Reusing means exporting the
same certificate and key again as a `.p12`. Its public fingerprints:

| | |
| --- | --- |
| SHA-256 | `63416FCDCF2FA177AA346A85DDF8E0CA7B1090569EEE332D472C4EC0E5DFD633` |
| SHA-1 (`APPLE_SIGN_ID`) | `3E52B9AE43EB0D5294E29DB4118694FB7D99CB8B` |

It expires on 23 January 2028; the team's other certificates expire between 22
and 26 January 2028. Because recordbox and prolink share it, revoking it stops
both.

**API key.** Each project has its own App Store Connect team key with the
**Developer** role, so one can be revoked without stopping the others. Create one
named for recordbox.

## Turning it on

1. Create the environment and its secrets as above, with the test branch allowed.
2. Run **Build and package** on that branch with **macos_developer_id** checked and
   approve the waiting `apple-signing` deployment (one approval covers both
   architectures). The run must end green. Download a
   signed ZIP from it and check it on a Mac (see below).
3. Set `RECORDBOX_MACOS_DEVELOPER_ID` to `true` and remove the test branch from the
   environment. From then on pushes to `main` and version tags sign.
4. Merge the release pull request. Its `main` build waits for the reviewer before
   signing; the tag build reuses that build's signed packages.

Merging a `VERSION` change before step 3 publishes an ad-hoc release, as before.
If the variable is set after `main` built ad-hoc packages, the tag build refuses
them: rerun that `main` push run of **Build and package** (all jobs) before
tagging. A manual dispatch with **macos_developer_id** signs too, but the tag
build never reuses it: `select_release_build.py` takes only push runs of `main`.

To turn signing off, delete the variable. Pull requests never sign.

## Checking a signed build

On a Mac, for an extracted or installed app:

```sh
codesign --verify --deep --strict --verbose=2 Recordbox.app
codesign --display --verbose=4 Recordbox.app 2>&1 | grep -E 'Authority|TeamIdentifier|flags'
spctl --assess --type execute --verbose=4 Recordbox.app
xcrun stapler validate Recordbox.app
```

`Authority=Developer ID Application: …`, the team ID, `runtime` among the flags,
`source=Notarized Developer ID` and *The validate action worked* mean the app is
signed, hardened, notarized and stapled. The run's smoke report records Apple's
submission ID for each ZIP, and `check_macos_launch.py` reports `"signature":
"developer-id"` for a Finder launch. On first launch of a browser download macOS
still asks once whether to open an app downloaded from the internet; notarization
removes the unidentified-developer warning, not that question.
[Apple's explanation](https://support.apple.com/en-us/102445)

## Lessons from the other projects

- **PKCS#12 imports.** The signing job requests `security import -f pkcs12`
  so [Apple's command](https://github.com/apple-oss-distributions/Security/blob/Security-61901.120.67/SecurityTool/macOS/keychain_import.c#L84-L143)
  selects `SecPKCS12Import` for the identity. Format detection can reject a
  modern export with a MAC verification error. If import fails, check the
  original export and password together on the owner's machine. The command's
  `-P` option reads ASCII. For a non-ASCII password, export the same identity
  again with a strong random ASCII password and replace both environment
  secrets together. Keep the file and password private.
- **Every rerun of a signing job asks for approval again.** One prolink release
  took 22 approved deployments. Rerun only the failed jobs, and expect a prompt
  for each `macos_sign` rerun, including those started by
  [the automatic rerun](BUILD-AND-PACKAGING.md#when-a-mac-job-gets-no-runner).
- **Invisible characters in secrets.** adamaudio-controller's `APPLE_SIGN_ID`
  held invisible Unicode marks and its signing failed (its issues #219 and #222).
  The keychain step drops them before using the value; an error names the secret,
  never its contents.
- **The `.p8` in either form.** DNSProxy's main branch accepted only Base64 and
  adamaudio-controller only PEM. entropy-service, onetagger and prolink share a
  helper that accepts both, and recordbox uses the same approach.
- **A reviewer for signing, not for building.** The package jobs run on every push
  without waiting; only the signing job waits for a person.
- A universal Mac download, like DNSProxy's (two thin builds joined with `lipo`),
  is a separate change for later.

## Rotation

Before January 2028, create or choose a new certificate, export it, replace
`APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD` and `APPLE_SIGN_ID`, and run
the manual signed build again. Apps signed earlier keep working: the secure
timestamp shows they were signed while the certificate was valid. Replace the API
key secrets the same way if the key is revoked.
