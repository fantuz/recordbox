#!/usr/bin/env bash
# Developer ID identity and notarytool credentials for one hosted macOS package job.
#
#   macos_keychain.sh setup     Import the repository's Apple secrets into a new temporary keychain,
#                               store the notarytool profile and export RECORDBOX_MACOS_SIGN_ID,
#                               RECORDBOX_MACOS_TEAM_ID and RECORDBOX_MACOS_KEYCHAIN to later steps.
#   macos_keychain.sh cleanup   Delete that keychain (run it with `if: always()`).
#
# The same secret names as fantuz/entropy-service (scripts/apple_keychain.sh):
#   APPLE_CERTIFICATE_P12       base64 of the Developer ID Application certificate and key (.p12)
#   APPLE_CERTIFICATE_PASSWORD  its export password
#   APPLE_SIGN_ID               the certificate's SHA-1 (40 hex digits; security find-identity -v)
#   APPLE_TEAM_ID               the 10-character Apple team ID
#   APPLE_API_ISSUER            App Store Connect API issuer ID (notarytool)
#   APPLE_API_KEY_ID            App Store Connect API key ID
#   APPLE_API_KEY_P8            base64 of that API key (.p8)
set +x
set -euo pipefail
umask 077

[[ $(uname -s) == Darwin && ${GITHUB_ACTIONS:-} == true && -n ${RUNNER_TEMP:-} && -n ${GITHUB_ENV:-} ]] || {
    echo 'Run this only in a GitHub Actions macOS job.' >&2
    exit 1
}
keychain_dir="$RUNNER_TEMP/recordbox-signing"
keychain="$keychain_dir/recordbox.keychain-db"

case "${1:-}" in
cleanup)
    security delete-keychain "$keychain" >/dev/null 2>&1 || true
    rm -rf -- "$keychain_dir"
    exit 0
    ;;
setup) ;;
*)
    echo "Usage: $0 setup|cleanup" >&2
    exit 2
    ;;
esac

: "${APPLE_CERTIFICATE_P12:?}" "${APPLE_CERTIFICATE_PASSWORD:?}" "${APPLE_SIGN_ID:?}" "${APPLE_TEAM_ID:?}"
: "${APPLE_API_ISSUER:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_KEY_P8:?}"
[[ $APPLE_SIGN_ID =~ ^[0-9A-Fa-f]{40}$ && $APPLE_TEAM_ID =~ ^[A-Z0-9]{10}$ ]] || {
    echo 'APPLE_SIGN_ID must be a 40-digit certificate SHA-1 and APPLE_TEAM_ID a 10-character team ID.' >&2
    exit 1
}
[[ ! -e $keychain_dir ]] || { echo "$keychain_dir already exists." >&2; exit 1; }
mkdir "$keychain_dir"
private=$(mktemp -d "$RUNNER_TEMP/recordbox-signing-input.XXXXXXXX")
trap 'rm -rf -- "$private"' EXIT

# Decode, then drop the exported private values before running tools that do not need them.
printf '%s' "$APPLE_CERTIFICATE_P12" | base64 -D > "$private/identity.p12"
p12_password=$APPLE_CERTIFICATE_PASSWORD
printf '%s' "$APPLE_API_KEY_P8" | base64 -D > "$private/notary.p8"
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
security import "$private/identity.p12" -P "$p12_password" -k "$keychain" -T /usr/bin/codesign
unset p12_password
rm -f "$private/identity.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
unset password
# As in entropy-service: search only the temporary keychain on this throwaway runner.
security list-keychains -d user -s "$keychain"
security find-identity -v -p codesigning "$keychain" |
    awk -v id="$APPLE_SIGN_ID" 'toupper($2) == toupper(id) && /"Developer ID Application: / { found=1 }
        END { exit !found }' || {
    echo 'No matching Developer ID Application identity in the temporary keychain.' >&2
    exit 1
}

xcrun notarytool store-credentials recordbox-notary --keychain "$keychain" \
    --key "$private/notary.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER"
rm -f "$private/notary.p8"
unset APPLE_API_ISSUER APPLE_API_KEY_ID

# Public values only: the certificate fingerprint and team ID appear in every signature.
{
    echo "RECORDBOX_MACOS_SIGN_ID=$APPLE_SIGN_ID"
    echo "RECORDBOX_MACOS_TEAM_ID=$APPLE_TEAM_ID"
    echo "RECORDBOX_MACOS_KEYCHAIN=$keychain"
} >> "$GITHUB_ENV"
echo "Developer ID identity ready for team $APPLE_TEAM_ID."
