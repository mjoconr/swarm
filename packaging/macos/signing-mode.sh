#!/bin/bash
# Decide whether a macOS release can be Developer ID signed.
#
# Exit 0 when every signing secret is set.
# Exit 10 when every signing secret is empty: build an unsigned DMG.
# Exit 1 when only some are set: a half-configured release must not
# quietly ship as unsigned.
#
# Never prints secret values. Do not enable xtrace (it would).

unset SHELLOPTS
set +x
set -euo pipefail
set -f

trim() {
  local v=$1
  v="${v#"${v%%[![:space:]]*}"}"
  v="${v%"${v##*[![:space:]]}"}"
  printf '%s' "$v"
}

names="MACOS_CERT_P12_BASE64 MACOS_CERT_PASSWORD APPLE_ID APPLE_APP_PASSWORD APPLE_TEAM_ID"
missing=""
present=0
for name in $names; do
  val=$(trim "${!name-}")
  if [[ -z "$val" ]]; then
    missing="${missing}${missing:+ }$name"
  else
    present=$((present + 1))
  fi
  val=
done

if [[ "$present" -eq 0 ]]; then
  echo "::warning title=Unsigned macOS DMG::Signing secrets are not set (${names}). Building an unsigned DMG. Gatekeeper will quarantine this app."
  exit 10
fi

if [[ -n "$missing" ]]; then
  echo "::error title=Incomplete macOS signing secrets::Some signing secrets are set and some are missing: ${missing}. Set every secret or none of them. Refusing to build an unsigned DMG in place of a signed one."
  exit 1
fi

echo "signing=1"
exit 0
