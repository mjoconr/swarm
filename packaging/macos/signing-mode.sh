#!/bin/bash
# Decide whether a macOS release can be Developer ID signed and notarized.
#
# Signing needs MACOS_CERT_P12_BASE64, MACOS_CERT_PASSWORD and
# APPLE_TEAM_ID, plus one complete notarization set:
#   APPLE_API_KEY_P8, APPLE_API_KEY_ID, APPLE_API_ISSUER  (preferred), or
#   APPLE_ID and APPLE_APP_PASSWORD.
#
# Exit 0 and print notarize=api or notarize=apple-id when that set is complete.
# The API key wins when both notarization sets are complete.
# Exit 10 when every signing secret is empty: build an unsigned DMG.
# Exit 1 when the set is partial or inconsistent. The message names the
# missing secrets and never prints their values.
#
# Do not enable xtrace (it would print secret values).

# SHELLOPTS is readonly. set +x disables xtrace.
set +x
set -euo pipefail
set -f

trim() {
  local v=$1
  v="${v#"${v%%[![:space:]]*}"}"
  v="${v%"${v##*[![:space:]]}"}"
  printf '%s' "$v"
}

classify() {
  local names=$1 name val
  group_missing=""
  group_present=0
  group_count=0
  for name in $names; do
    group_count=$((group_count + 1))
    val=$(trim "${!name-}")
    if [[ -z "$val" ]]; then
      group_missing="${group_missing}${group_missing:+ }$name"
    else
      group_present=$((group_present + 1))
    fi
    val=
  done
}

cert_names="MACOS_CERT_P12_BASE64 MACOS_CERT_PASSWORD APPLE_TEAM_ID"
api_names="APPLE_API_KEY_P8 APPLE_API_KEY_ID APPLE_API_ISSUER"
id_names="APPLE_ID APPLE_APP_PASSWORD"
all_names="$cert_names $api_names $id_names"

classify "$cert_names"
cert_missing=$group_missing
cert_present=$group_present
cert_count=$group_count
classify "$api_names"
api_missing=$group_missing
api_present=$group_present
api_count=$group_count
classify "$id_names"
id_missing=$group_missing
id_present=$group_present
id_count=$group_count

if [[ $((cert_present + api_present + id_present)) -eq 0 ]]; then
  echo "::warning title=Unsigned macOS DMG::Signing secrets are not set (${all_names}). Building an unsigned DMG. Gatekeeper will quarantine this app."
  exit 10
fi

problems=""
add_problem() {
  problems="${problems}${problems:+ }$1"
}

if [[ "$api_present" -gt 0 && "$api_present" -lt "$api_count" ]]; then
  add_problem "API key notarization is incomplete, missing: ${api_missing}."
fi
if [[ "$id_present" -gt 0 && "$id_present" -lt "$id_count" ]]; then
  add_problem "Apple ID notarization is incomplete, missing: ${id_missing}."
fi
if [[ "$cert_present" -gt 0 && "$cert_present" -lt "$cert_count" ]]; then
  add_problem "Code signing is incomplete, missing: ${cert_missing}."
fi
if [[ "$cert_present" -eq 0 ]]; then
  add_problem "Code signing secrets are missing: ${cert_names}."
fi
if [[ -n "$problems" ]]; then
  echo "::error title=Incomplete macOS signing secrets::${problems} Refusing to build an unsigned DMG in place of a signed one."
  exit 1
fi

if [[ "$api_present" -eq "$api_count" ]]; then
  echo "notarize=api"
  exit 0
fi
if [[ "$id_present" -eq "$id_count" ]]; then
  echo "notarize=apple-id"
  exit 0
fi

echo "::error title=Incomplete macOS signing secrets::Notarization secrets are missing: set ${api_names}, or ${id_names}. Refusing to build an unsigned DMG in place of a signed one."
exit 1
