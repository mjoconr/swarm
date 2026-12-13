#!/bin/bash
# Checks the signing gate without printing or requiring real secrets.
set +x
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
mode=$here/signing-mode.sh
sentinel='sentinel-value-do-not-print'

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

run() {
  set +e
  out=$(env -i PATH="$PATH" HOME="${HOME:-/tmp}" "$@" bash "$mode" 2>&1)
  st=$?
  set -e
  [[ "$out" != *"$sentinel"* ]] || fail "leaked the sentinel: $out"
}

cert=(
  MACOS_CERT_P12_BASE64="$sentinel"
  MACOS_CERT_PASSWORD="$sentinel"
  APPLE_TEAM_ID="$sentinel"
)
api=(
  APPLE_API_KEY_P8="$sentinel"
  APPLE_API_KEY_ID="$sentinel"
  APPLE_API_ISSUER="$sentinel"
)
apple=(
  APPLE_ID="$sentinel"
  APPLE_APP_PASSWORD="$sentinel"
)

# All absent.
run
[[ "$st" -eq 10 ]] || fail "absent secrets exited $st: $out"
[[ "$out" == *"Unsigned macOS DMG"* ]] || fail "absent secrets missing warning: $out"
[[ "$out" == *"MACOS_CERT_P12_BASE64"* ]] || fail "absent secrets should name the certificate: $out"
[[ "$out" == *"APPLE_API_KEY_P8"* ]] || fail "absent secrets should name the API key: $out"

# Whitespace-only values count as absent, including the API key.
run \
  MACOS_CERT_P12_BASE64='  ' \
  MACOS_CERT_PASSWORD=$'\n' \
  APPLE_TEAM_ID=$'\t' \
  APPLE_API_KEY_P8=' ' \
  APPLE_API_KEY_ID='' \
  APPLE_API_ISSUER=$'\n' \
  APPLE_ID='' \
  APPLE_APP_PASSWORD=' '
[[ "$st" -eq 10 ]] || fail "blank secrets exited $st: $out"
[[ "$out" == *"Unsigned"* ]] || fail "blank secrets missing warning: $out"

# Certificate plus Apple ID, no API key: the alternative path.
run "${cert[@]}" "${apple[@]}"
[[ "$st" -eq 0 ]] || fail "Apple ID path exited $st: $out"
[[ "$out" == *"notarize=apple-id"* ]] || fail "Apple ID path should select apple-id: $out"
[[ "$out" != *"notarize=api"* ]] || fail "Apple ID path selected the API key: $out"

# Certificate plus API key: the preferred path.
run "${cert[@]}" "${api[@]}"
[[ "$st" -eq 0 ]] || fail "API key path exited $st: $out"
[[ "$out" == *"notarize=api"* ]] || fail "API key path should select api: $out"

# Both notarization sets complete: API key wins.
run "${cert[@]}" "${api[@]}" "${apple[@]}"
[[ "$st" -eq 0 ]] || fail "both paths exited $st: $out"
[[ "$out" == *"notarize=api"* ]] || fail "both paths should prefer the API key: $out"

# Certificate only: name both notarization sets.
run "${cert[@]}"
[[ "$st" -eq 1 ]] || fail "certificate only exited $st: $out"
[[ "$out" == *"APPLE_API_KEY_P8"* ]] || fail "certificate only should name the API key: $out"
[[ "$out" == *"APPLE_ID"* ]] || fail "certificate only should name APPLE_ID: $out"
[[ "$out" == *"APPLE_APP_PASSWORD"* ]] || fail "certificate only should name APPLE_APP_PASSWORD: $out"

# API key only: name the certificate secrets.
run "${api[@]}"
[[ "$st" -eq 1 ]] || fail "API key only exited $st: $out"
[[ "$out" == *"MACOS_CERT_P12_BASE64"* ]] || fail "API key only should name the certificate: $out"
[[ "$out" == *"MACOS_CERT_PASSWORD"* ]] || fail "API key only should name the certificate password: $out"
[[ "$out" == *"APPLE_TEAM_ID"* ]] || fail "API key only should name APPLE_TEAM_ID: $out"

# A partial API key is not ignored in favour of a complete Apple ID.
run "${cert[@]}" "${apple[@]}" APPLE_API_KEY_P8="$sentinel"
[[ "$st" -eq 1 ]] || fail "partial API key exited $st: $out"
[[ "$out" == *"APPLE_API_KEY_ID"* ]] || fail "partial API key should name APPLE_API_KEY_ID: $out"
[[ "$out" == *"APPLE_API_ISSUER"* ]] || fail "partial API key should name APPLE_API_ISSUER: $out"
[[ "$out" != *"notarize="* ]] || fail "partial API key should not select a method: $out"

# A partial Apple ID next to a complete API key is still inconsistent.
run "${cert[@]}" "${api[@]}" APPLE_ID="$sentinel"
[[ "$st" -eq 1 ]] || fail "partial Apple ID exited $st: $out"
[[ "$out" == *"APPLE_APP_PASSWORD"* ]] || fail "partial Apple ID should name APPLE_APP_PASSWORD: $out"

# One Apple ID secret and nothing else.
run APPLE_ID="$sentinel"
[[ "$st" -eq 1 ]] || fail "lone Apple ID exited $st: $out"
[[ "$out" == *"MACOS_CERT_PASSWORD"* ]] || fail "lone Apple ID should name a missing certificate secret: $out"
[[ "$out" == *"Incomplete macOS signing secrets"* ]] || fail "lone Apple ID missing error: $out"

echo "signing-mode ok"
