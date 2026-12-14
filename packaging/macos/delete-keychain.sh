#!/bin/bash
# Remove the temporary signing keychain, the decoded .p12, and the API
# key file, if present. Safe to run when signing was skipped. Never
# prints secret material.

# SHELLOPTS is readonly. set +x disables xtrace.
set +x
set -euo pipefail

tmp="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
keychain="${SWARM_KEYCHAIN_PATH:-$tmp/swarm-signing.keychain-db}"
p12="${SWARM_P12_PATH:-$tmp/swarm-signing.p12}"
api_key="${SWARM_API_KEY_PATH:-$tmp/swarm-api-key.p8}"
status=0

if [[ -e "$keychain" ]]; then
  if ! /usr/bin/security delete-keychain "$keychain"; then
    echo "::error::Could not delete the temporary signing keychain"
    status=1
  fi
fi

if [[ -e "$p12" ]]; then
  if ! rm -f "$p12"; then
    echo "::error::Could not delete the temporary certificate file"
    status=1
  fi
fi

if [[ -e "$api_key" ]]; then
  if ! rm -f "$api_key"; then
    echo "::error::Could not delete the temporary API key file"
    status=1
  fi
fi

login="${HOME:-}/Library/Keychains/login.keychain-db"
if [[ -n "${HOME:-}" && -f "$login" ]]; then
  /usr/bin/security list-keychains -d user -s "$login" || true
  /usr/bin/security default-keychain -s "$login" || true
fi

exit "$status"
