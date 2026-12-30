#!/usr/bin/env bash
# Developer ID identity and notarytool credentials for the protected macOS signing job (#80).
#
#   macos_keychain.sh setup     Import the apple-signing environment's secrets into a new temporary
#                               keychain, store the notarytool profile and export RECORDBOX_MACOS_SIGN_ID,
#                               RECORDBOX_MACOS_TEAM_ID and RECORDBOX_MACOS_KEYCHAIN to later steps.
#   macos_keychain.sh cleanup   Restore the keychain search list and delete that keychain
#                               (run it with `if: always()`).
#
# The same seven secret names as fantuz/entropy-service, DNSProxy, onetagger, prolink and
# adamaudio-controller (docs/APPLE-SIGNING.md has the encodings):
#   APPLE_CERTIFICATE_P12       Base64 of the Developer ID Application certificate and key (.p12)
#   APPLE_CERTIFICATE_PASSWORD  its export password
#   APPLE_SIGN_ID               the certificate's SHA-1 (40 hex digits; security find-identity -v)
#   APPLE_TEAM_ID               the 10-character Apple team ID
#   APPLE_API_ISSUER            App Store Connect API issuer ID (notarytool)
#   APPLE_API_KEY_ID            App Store Connect API key ID
#   APPLE_API_KEY_P8            that API key: the .p8 PEM text, or Base64 of the file
set +x
set -euo pipefail
umask 077

here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=packaging/macos_signing_lib.sh
. "$here/macos_signing_lib.sh"

[[ $(uname -s) == Darwin && ${GITHUB_ACTIONS:-} == true && -n ${RUNNER_TEMP:-} && -n ${GITHUB_ENV:-} ]] || {
    echo 'Run this only in a GitHub Actions macOS job.' >&2
    exit 1
}
keychain_dir="$RUNNER_TEMP/recordbox-signing"
keychain="$keychain_dir/recordbox.keychain-db"

full_cleanup() {
    # Give the search list back before the keychain goes.
    keychain_search_list_restore "$keychain_dir/search-list" >/dev/null 2>&1 || true
    security delete-keychain "$keychain" >/dev/null 2>&1 || true
    rm -rf -- "$keychain_dir"
}

case "${1:-}" in
cleanup)
    full_cleanup
    exit 0
    ;;
setup) ;;
*)
    echo "Usage: $0 setup|cleanup" >&2
    exit 2
    ;;
esac

# Only this repository's release builds and the owner's manual runs may hold the identity. The
# apple-signing environment's deployment rules decide which of those may start; this refuses the
# rest before any secret is read. Pull requests never sign.
case "${GITHUB_EVENT_NAME:-}:${GITHUB_REF:-}" in
push:refs/heads/main | push:refs/tags/v* | workflow_dispatch:refs/*) ;;
*)
    echo 'Developer ID signing runs only for pushes to main, release tags and manual runs.' >&2
    exit 1
    ;;
esac
[[ ${GITHUB_REPOSITORY:-} == fantuz/recordbox && $(git rev-parse HEAD) == "${GITHUB_SHA:-}" ]] || {
    echo 'Developer ID signing runs only on the checked-out commit of fantuz/recordbox.' >&2
    exit 1
}

: "${APPLE_CERTIFICATE_P12:?}" "${APPLE_CERTIFICATE_PASSWORD:?}" "${APPLE_SIGN_ID:?}" "${APPLE_TEAM_ID:?}"
: "${APPLE_API_ISSUER:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_KEY_P8:?}"
# Drop copied separators and invisible marks; refuse anything else (never echoing a value).
identity=$(python3 -I "$here/macos_identity_text.py")
sign_id=$(printf '%s\n' "$identity" | sed -n 1p)
team_id=$(printf '%s\n' "$identity" | sed -n 2p)
unset identity APPLE_SIGN_ID APPLE_TEAM_ID

[[ ! -e $keychain_dir ]] || { echo "$keychain_dir already exists." >&2; exit 1; }
mkdir "$keychain_dir"
private=$(mktemp -d "$RUNNER_TEMP/recordbox-signing-input.XXXXXXXX")
setup_exit() {
    local status=$?
    rm -rf -- "$private"
    # A failed setup leaves nothing behind for later steps to find.
    if [[ $status -ne 0 ]]; then full_cleanup; fi
    return "$status"
}
trap setup_exit EXIT

# Check both encodings before a keychain exists or any host is contacted, then drop the exported
# private values before running tools that do not need them.
decode_p12 "$APPLE_CERTIFICATE_P12" "$private/identity.p12"
p12_password=$APPLE_CERTIFICATE_PASSWORD
decode_p8 "$APPLE_API_KEY_P8" "$private/notary.p8"
unset APPLE_CERTIFICATE_P12 APPLE_CERTIFICATE_PASSWORD APPLE_API_KEY_P8

# Pin Apple's public Developer ID G2 intermediate. Never change system trust settings.
curl --fail --silent --show-error --max-time 45 --retry 2 \
    https://www.apple.com/certificateauthority/DeveloperIDG2CA.cer -o "$private/issuer.cer"
(cd "$private" && echo 'f16cd3c54c7f83cea4bf1a3e6a0819c8aaa8e4a1528fd144715f350643d2df3a  issuer.cer' | shasum -a 256 -c -)
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 5400 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$private/issuer.cer" -k "$keychain"
# Select SecPKCS12Import explicitly. Format detection can send modern exports to
# SecKeychainItemImport, which may report a MAC failure even for a valid pair.
security import "$private/identity.p12" -f pkcs12 -P "$p12_password" -k "$keychain" -T /usr/bin/codesign
unset p12_password
rm -f "$private/identity.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
unset password
# codesign finds the pinned intermediate through the search list. Add the temporary keychain in
# front of the existing entries; cleanup restores them.
keychain_search_list_prepend "$keychain" "$keychain_dir/search-list"
# The fingerprint must name a Developer ID Application identity of the stated team.
security find-identity -v -p codesigning "$keychain" |
    awk -v id="$sign_id" -v team="($team_id)\"" '
        toupper($2) == id && /"Developer ID Application: / && index($0, team) { found=1 }
        END { exit !found }' || {
    echo 'No Developer ID Application identity with that fingerprint and team in the temporary keychain.' >&2
    exit 1
}

xcrun notarytool store-credentials recordbox-notary --keychain "$keychain" \
    --key "$private/notary.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER"
rm -f "$private/notary.p8"
unset APPLE_API_ISSUER APPLE_API_KEY_ID

# Public values only: the certificate fingerprint and team ID appear in every signature.
{
    echo "RECORDBOX_MACOS_SIGN_ID=$sign_id"
    echo "RECORDBOX_MACOS_TEAM_ID=$team_id"
    echo "RECORDBOX_MACOS_KEYCHAIN=$keychain"
} >> "$GITHUB_ENV"
echo "Developer ID identity ready for team $team_id."
