#!/usr/bin/env python3
"""The Developer ID keychain step and its identity text rules, against stand-in Apple tools (#80).

Nothing here needs a signing identity or contacts a host: `security`, `xcrun`, `curl`, `openssl`,
`shasum` and `uname` are replaced by small scripts that record their arguments. The real
macos_keychain.sh, macos_signing_lib.sh and macos_identity_text.py run unchanged.
"""
from __future__ import annotations

import base64
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import macos_identity_text as identity  # noqa: E402

FINGERPRINT = "0123456789ABCDEF0123456789ABCDEF01234567"
TEAM = "Z5RR42UDV5"
P8 = "-----BEGIN PRIVATE KEY-----\nMIGTAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBHkwdwIBAQQg\n-----END PRIVATE KEY-----\n"
# A PKCS#12 file starts with a DER SEQUENCE (0x30); the rest only has to survive the round trip.
P12 = bytes([0x30, 0x82, 0x01, 0x00]) + b"stand-in identity"

STUBS = {
    "uname": 'echo Darwin\n',
    "curl": 'out=""\nwhile [ $# -gt 0 ]; do if [ "$1" = -o ]; then out=$2; shift; fi; shift; done\n'
            'printf "issuer" > "$out"\necho "curl" >> "$STUB_LOG"\n',
    "shasum": 'cat > /dev/null\n',
    "openssl": 'echo 0000000000000000000000000000000000000000000000000000000000000000\n',
    "xcrun": 'echo "xcrun $*" >> "$STUB_LOG"\n',
    # base64 -D is the macOS spelling; Linux test hosts know only -d.
    "base64": 'if [ "$1" = -D ]; then shift; set -- -d "$@"; fi\nexec "$REAL_BASE64" "$@"\n',
    "security": textwrap.dedent('''\
        echo "security $*" >> "$STUB_LOG"
        case "$1" in
        import)
            case "$2" in
            */identity.p12)
                # Only explicit PKCS#12 selects SecPKCS12Import. Model the
                # auto-detection failure on a modern, valid export.
                if [ "$3" != -f ] || [ "$4" != pkcs12 ]; then
                    echo 'SecKeychainItemImport: MAC verification failed' >&2
                    exit 1
                fi
                [ "$5" = -P ] && [ "$6" = "$STUB_PASSWORD" ] || exit 1
                [ "$7" = -k ] && [ "$8" = "$RUNNER_TEMP/recordbox-signing/recordbox.keychain-db" ] || exit 1
                [ "$9" = -T ] && [ "${10}" = /usr/bin/codesign ] && [ "$#" = 10 ] || exit 1 ;;
            esac ;;
        list-keychains)
            # list-keychains -d user [-s KEYCHAIN...]
            if [ "$4" = -s ]; then shift 4; : > "$STUB_LIST"; for k in "$@"; do echo "$k" >> "$STUB_LIST"; done
            else while IFS= read -r k; do printf '    "%s"\\n' "$k"; done < "$STUB_LIST"; fi ;;
        find-identity)
            printf '  1) %s "Developer ID Application: Example (%s)"\\n' "$STUB_IDENTITY" "$STUB_TEAM"
            echo "     1 valid identities found" ;;
        esac
        '''),
}


class IdentityTextTests(unittest.TestCase):
    def test_copied_separators_and_invisible_marks_are_dropped(self):
        spaced = " ".join(FINGERPRINT[i:i + 2] for i in range(0, 40, 2)).lower()
        self.assertEqual(identity.fingerprint(spaced), FINGERPRINT)
        self.assertEqual(identity.fingerprint(":".join(FINGERPRINT[i:i + 2] for i in range(0, 40, 2))), FINGERPRINT)
        self.assertEqual(identity.fingerprint("\u200e" + FINGERPRINT + "\ufeff\n"), FINGERPRINT)
        self.assertEqual(identity.fingerprint(FINGERPRINT[:20] + "\u00a0\u200b-" + FINGERPRINT[20:]), FINGERPRINT)
        self.assertEqual(identity.team_id("\ufeff" + TEAM + " \u200f\n"), TEAM)

    def test_anything_beyond_the_narrow_forms_is_refused_without_echoing_it(self):
        refused_fingerprints = [FINGERPRINT[:-1], FINGERPRINT + "0", "SHA-1: " + FINGERPRINT,
                                FINGERPRINT[:-1] + "G", FINGERPRINT[:-1] + "\x07",
                                FINGERPRINT[:-1] + "\uff10"]  # a fullwidth zero
        for value in refused_fingerprints:
            with self.subTest(value=value), self.assertRaises(ValueError) as caught:
                identity.fingerprint(value)
            self.assertNotIn(value.strip(), str(caught.exception))
        for value in ["TEAM-ID123", "TEAM:ID123", TEAM.lower(), TEAM[:-1], TEAM + "1", "Team " + TEAM]:
            with self.subTest(value=value), self.assertRaises(ValueError) as caught:
                identity.team_id(value)
            self.assertNotIn(value, str(caught.exception))


@unittest.skipUnless(shutil.which("bash") and shutil.which("git"), "needs bash and git")
class KeychainStepTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        stubs = self.root / "stubs"
        stubs.mkdir()
        for name, body in STUBS.items():
            path = stubs / name
            path.write_text("#!/bin/sh\n" + body)
            path.chmod(0o755)
        self.runner_temp = self.root / "runner"
        self.runner_temp.mkdir()
        self.log = self.root / "stub.log"
        self.search_list = self.root / "search-list"
        self.search_list.write_text("/Users/runner/Library/Keychains/login.keychain-db\n")
        self.github_env = self.root / "github-env"
        self.github_env.touch()
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=HERE, check=True, capture_output=True, text=True)
        self.env = {
            "PATH": f"{stubs}{os.pathsep}{os.environ['PATH']}",
            "HOME": str(self.root),
            "REAL_BASE64": shutil.which("base64") or "/usr/bin/base64",
            "STUB_LOG": str(self.log), "STUB_LIST": str(self.search_list),
            "STUB_IDENTITY": FINGERPRINT, "STUB_TEAM": TEAM,
            "GITHUB_ACTIONS": "true", "RUNNER_TEMP": str(self.runner_temp), "GITHUB_ENV": str(self.github_env),
            "GITHUB_REPOSITORY": "fantuz/recordbox", "GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/main",
            "GITHUB_SHA": head.stdout.strip(),
            "APPLE_CERTIFICATE_P12": base64.b64encode(P12).decode(),
            "APPLE_CERTIFICATE_PASSWORD": "stand-in $! with spaces ", "STUB_PASSWORD": "stand-in $! with spaces ",
            "APPLE_SIGN_ID": FINGERPRINT, "APPLE_TEAM_ID": TEAM, "APPLE_API_ISSUER": "issuer",
            "APPLE_API_KEY_ID": "KEYID12345", "APPLE_API_KEY_P8": P8,
        }

    def step(self, command="setup", **overrides):
        env = dict(self.env, **overrides)
        return subprocess.run(["bash", str(HERE / "macos_keychain.sh"), command], cwd=HERE, env=env,
                              capture_output=True, text=True, check=False)

    def calls(self):
        return self.log.read_text() if self.log.exists() else ""

    def keychain(self):
        return str(self.runner_temp / "recordbox-signing" / "recordbox.keychain-db")

    def test_setup_exports_public_values_and_cleanup_restores_the_search_list(self):
        result = self.step(APPLE_SIGN_ID="\u200e" + " ".join(FINGERPRINT[i:i + 4] for i in range(0, 40, 4)))
        self.assertEqual(result.returncode, 0, result.stderr)
        exported = self.github_env.read_text()
        self.assertIn(f"RECORDBOX_MACOS_SIGN_ID={FINGERPRINT}\n", exported)
        self.assertIn(f"RECORDBOX_MACOS_TEAM_ID={TEAM}\n", exported)
        self.assertNotIn("stand-in", exported + result.stdout + result.stderr)
        # The temporary keychain goes first; the existing entry stays.
        self.assertEqual(self.search_list.read_text().splitlines(),
                         [self.keychain(), "/Users/runner/Library/Keychains/login.keychain-db"])
        self.assertIn("xcrun notarytool store-credentials recordbox-notary", self.calls())
        # No private file outlives the step.
        leftovers = [p.name for p in self.runner_temp.iterdir() if p.name.startswith("recordbox-signing-input")]
        self.assertEqual(leftovers, [])

        cleaned = self.step("cleanup")
        self.assertEqual(cleaned.returncode, 0, cleaned.stderr)
        self.assertEqual(self.search_list.read_text().splitlines(),
                         ["/Users/runner/Library/Keychains/login.keychain-db"])
        self.assertIn(f"security delete-keychain {self.keychain()}", self.calls())
        self.assertFalse((self.runner_temp / "recordbox-signing").exists())

    def test_a_base64_api_key_is_accepted_too(self):
        result = self.step(APPLE_API_KEY_P8=base64.b64encode(P8.encode()).decode())
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejected_pkcs12_stops_before_notarization_and_cleans_up(self):
        result = self.step(APPLE_CERTIFICATE_PASSWORD="incorrect stand-in")
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("stand-in", result.stdout + result.stderr)
        self.assertEqual(self.calls().count("/identity.p12"), 1)
        self.assertNotIn("set-key-partition-list", self.calls())
        self.assertNotIn("notarytool", self.calls())
        self.assertIn(f"security delete-keychain {self.keychain()}", self.calls())
        self.assertFalse(list(self.runner_temp.glob("recordbox-signing*")))
        self.assertEqual(self.github_env.read_text(), "")

    def test_wrong_encodings_are_refused_before_a_keychain_or_any_host(self):
        cases = {
            "APPLE_CERTIFICATE_P12": ("not base64 at all!", "APPLE_CERTIFICATE_P12"),
            "APPLE_API_KEY_P8": ("not a key", "APPLE_API_KEY_P8"),
        }
        cases_extra = {"APPLE_CERTIFICATE_P12": base64.b64encode(b"PK\x03\x04 a zip").decode()}
        for name, (value, named) in cases.items():
            for bad in (value, cases_extra.get(name)):
                if bad is None:
                    continue
                with self.subTest(secret=name, value=bad):
                    self.log.unlink(missing_ok=True)
                    result = self.step(**{name: bad})
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(named, result.stderr)
                    self.assertNotIn(bad, result.stderr)
                    self.assertNotIn("create-keychain", self.calls())
                    self.assertNotIn("curl", self.calls())
                    self.assertFalse((self.runner_temp / "recordbox-signing").exists())

    def test_a_malformed_fingerprint_is_refused_before_anything_is_decoded(self):
        result = self.step(APPLE_SIGN_ID="SHA-1: " + FINGERPRINT)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("APPLE_SIGN_ID", result.stderr)
        self.assertNotIn(FINGERPRINT, result.stderr)
        self.assertEqual(self.calls(), "")

    def test_pull_requests_and_other_repositories_never_reach_the_secrets(self):
        for overrides in ({"GITHUB_EVENT_NAME": "pull_request", "GITHUB_REF": "refs/pull/1/merge"},
                          {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/feature"},
                          {"GITHUB_REPOSITORY": "someone/recordbox"}):
            with self.subTest(**overrides):
                result = self.step(**overrides)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(self.calls(), "")
                self.assertFalse((self.runner_temp / "recordbox-signing").exists())

    def test_an_identity_of_another_team_fails_and_leaves_nothing_behind(self):
        result = self.step(STUB_TEAM="AAAAAAAAAA")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("No Developer ID Application identity", result.stderr)
        self.assertNotIn("notarytool", self.calls())
        self.assertIn(f"security delete-keychain {self.keychain()}", self.calls())
        self.assertEqual(self.search_list.read_text().splitlines(),
                         ["/Users/runner/Library/Keychains/login.keychain-db"])
        self.assertFalse((self.runner_temp / "recordbox-signing").exists())
        self.assertEqual(self.github_env.read_text(), "")


if __name__ == "__main__":
    unittest.main()
