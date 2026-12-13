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

# All absent, including a clean environment with no inherited secrets.
set +e
out=$(env -i PATH="$PATH" HOME="${HOME:-/tmp}" bash "$mode" 2>&1)
st=$?
set -e
[[ "$st" -eq 10 ]] || fail "absent secrets exited $st: $out"
[[ "$out" == *"Unsigned macOS DMG"* ]] || fail "absent secrets missing warning: $out"
[[ "$out" == *"MACOS_CERT_P12_BASE64"* ]] || fail "absent secrets should name MACOS_CERT_P12_BASE64: $out"
[[ "$out" != *"$sentinel"* ]] || fail "absent secrets leaked the sentinel"

# Whitespace-only values count as absent.
set +e
out=$(env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
  MACOS_CERT_P12_BASE64='  ' \
  MACOS_CERT_PASSWORD=$'\n' \
  APPLE_ID='' \
  APPLE_APP_PASSWORD=' ' \
  APPLE_TEAM_ID=$'\t' \
  bash "$mode" 2>&1)
st=$?
set -e
[[ "$st" -eq 10 ]] || fail "blank secrets exited $st: $out"
[[ "$out" == *"unsigned"* || "$out" == *"Unsigned"* ]] || fail "blank secrets missing warning: $out"

# All set. The values must not appear in the output.
set +e
out=$(env -i PATH="$PATH" HOME="${HOME:-/tmp}" \
  MACOS_CERT_P12_BASE64="$sentinel" \
  MACOS_CERT_PASSWORD="$sentinel" \
  APPLE_ID="$sentinel" \
  APPLE_APP_PASSWORD="$sentinel" \
  APPLE_TEAM_ID="$sentinel" \
  bash "$mode" 2>&1)
st=$?
set -e
[[ "$st" -eq 0 ]] || fail "complete secrets exited $st: $out"
[[ "$out" == *"signing=1"* ]] || fail "complete secrets missing signing=1: $out"
[[ "$out" != *"$sentinel"* ]] || fail "complete secrets leaked the sentinel"

# One secret set and the rest empty: fail, and do not echo the value.
set +e
out=$(env -i PATH="$PATH" HOME="${HOME:-/tmp}" APPLE_ID="$sentinel" bash "$mode" 2>&1)
st=$?
set -e
[[ "$st" -eq 1 ]] || fail "partial secrets exited $st: $out"
[[ "$out" == *"MACOS_CERT_PASSWORD"* ]] || fail "partial secrets should name a missing secret: $out"
[[ "$out" == *"Incomplete macOS signing secrets"* ]] || fail "partial secrets missing error: $out"
[[ "$out" != *"$sentinel"* ]] || fail "partial secrets leaked the sentinel"

echo "signing-mode ok"
