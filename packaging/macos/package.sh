#!/bin/bash
# Turn a Swarm.app built by tools/build-macos.sh into the release zip and a
# drag-install DMG.
#
# With the Developer ID certificate and one complete notarization set, the
# app is re-signed with the Developer ID Application identity (Team ID
# D4M4UVCKA6), hardened runtime and a secure timestamp, notarized, and
# stapled. Notarization prefers an App Store Connect API key and otherwise
# uses the Apple ID. The DMG is signed, notarized and stapled too.
# Verification failure fails the build.
#
# With none of the secrets set, this writes an unsigned DMG and a warning.
# Gatekeeper will quarantine that build. A partial set of secrets fails
# instead of quietly skipping the signature.
#
# Never prints secret values. Do not enable xtrace.

# SHELLOPTS is readonly. set +x disables xtrace.
set +x
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)

if [[ $# -ne 2 ]]; then
  echo "Usage: packaging/macos/package.sh /path/to/Swarm.app x86_64|aarch64" >&2
  exit 2
fi

app=$1
arch=$2
if [[ "$app" != /* ]]; then
  app="$PWD/$app"
fi
cd "$root"

fail() {
  echo "::error::$*"
  exit 1
}

if [[ "$(uname -s)" != Darwin ]]; then
  fail "macOS packages must be built on macOS"
fi

case "$arch" in
  x86_64|aarch64) ;;
  *) fail "architecture must be x86_64 or aarch64" ;;
esac

if [[ ! -d "$app/Contents/MacOS" || ! -x "$app/Contents/MacOS/swarm" ]]; then
  fail "Not a Swarm.app bundle: $app"
fi

tmp="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
export SWARM_KEYCHAIN_PATH="$tmp/swarm-signing.keychain-db"
export SWARM_P12_PATH="$tmp/swarm-signing.p12"
export SWARM_API_KEY_PATH="$tmp/swarm-api-key.p8"
keychain=$SWARM_KEYCHAIN_PATH
p12=$SWARM_P12_PATH
api_key=$SWARM_API_KEY_PATH

scratch=()
mounted_device=
mount=
device=
parent_device=

# Detach whatever attach_image mounted. `strict` fails the build if it
# cannot; the exit trap calls this without that so a failed build still
# tries to clean up.
detach_mounted() {
  local strict=${1:-}
  local where=${mount:-${mounted_device:-}}
  if [[ -z "$where" ]]; then
    return 0
  fi
  if /usr/bin/hdiutil detach "$where"; then
    mounted_device=
    mount=
    return 0
  fi
  if [[ -n "${parent_device:-}" ]] && /usr/bin/hdiutil detach "$parent_device"; then
    mounted_device=
    mount=
    return 0
  fi
  if /usr/bin/hdiutil detach -force "$where"; then
    mounted_device=
    mount=
    return 0
  fi
  if [[ "$strict" == strict ]]; then
    fail "Could not detach $where"
  fi
  echo "::warning::Could not detach $where"
  mounted_device=
  mount=
}

best_effort_cleanup() {
  # Certificate material first, then the disk image.
  bash "$here/delete-keychain.sh" || true
  detach_mounted || true
  local d
  for d in "${scratch[@]+"${scratch[@]}"}"; do
    rm -rf "$d"
  done
}
trap best_effort_cleanup EXIT

finish() {
  trap - EXIT
  # Delete the keychain before detaching. detach_mounted's failure exits,
  # and the exit trap is already cleared by then.
  bash "$here/delete-keychain.sh"
  detach_mounted strict
  local d
  for d in "${scratch[@]+"${scratch[@]}"}"; do
    rm -rf "$d"
  done
}

require_usage() {
  local key=$1
  if ! /usr/bin/plutil -extract "$key" raw -o - "$app/Contents/Info.plist" >/dev/null; then
    fail "Info.plist is missing $key"
  fi
}

# cpal / Core Audio and the AVFoundation permission check both use the mic.
# Camera and screen capture are the other privacy prompts the app raises.
require_usage NSMicrophoneUsageDescription
require_usage NSCameraUsageDescription
require_usage NSScreenCaptureUsageDescription

icon_name=$(/usr/bin/plutil -extract CFBundleIconFile raw -o - "$app/Contents/Info.plist" 2>/dev/null || true)
if [[ "$icon_name" != "swarm" ]]; then
  fail "Info.plist CFBundleIconFile is ${icon_name:-missing}, expected swarm"
fi
if [[ ! -f "$app/Contents/Resources/swarm.icns" ]]; then
  fail "Swarm.app is missing Contents/Resources/swarm.icns"
fi

set +e
mode_output=$(bash "$here/signing-mode.sh")
mode_status=$?
set -e
printf '%s\n' "$mode_output"
case "$mode_status" in
  0) signing=1 ;;
  10) signing=0 ;;
  *) exit "$mode_status" ;;
esac
NOTARIZE_WITH=
if [[ "$signing" -eq 1 ]]; then
  NOTARIZE_WITH=$(printf '%s\n' "$mode_output" | sed -n 's/^notarize=//p' | head -1)
  case "$NOTARIZE_WITH" in
    api|apple-id) ;;
    *) fail "signing mode did not choose a notarization method" ;;
  esac
fi

import_identity() {
  umask 077
  if [[ -e "$keychain" ]]; then
    /usr/bin/security delete-keychain "$keychain" || rm -f "$keychain"
  fi
  local keychain_password
  keychain_password=$(openssl rand -base64 24)
  if ! printf '%s' "$MACOS_CERT_P12_BASE64" | /usr/bin/base64 -D > "$p12"; then
    rm -f "$p12"
    fail "MACOS_CERT_P12_BASE64 is not valid base64"
  fi
  if [[ ! -s "$p12" ]]; then
    rm -f "$p12"
    fail "Decoded certificate is empty"
  fi
  /usr/bin/security create-keychain -p "$keychain_password" "$keychain"
  /usr/bin/security set-keychain-settings -lut 21600 "$keychain"
  /usr/bin/security unlock-keychain -p "$keychain_password" "$keychain"
  if ! /usr/bin/security import "$p12" -k "$keychain" -P "$MACOS_CERT_PASSWORD" -A -f pkcs12; then
    fail "Could not import the Developer ID certificate. Check MACOS_CERT_P12_BASE64 and MACOS_CERT_PASSWORD."
  fi
  /usr/bin/security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$keychain_password" "$keychain" >/dev/null
  /usr/bin/security list-keychains -d user -s "$keychain"
  /usr/bin/security default-keychain -s "$keychain"
  rm -f "$p12"
  unset keychain_password MACOS_CERT_PASSWORD MACOS_CERT_P12_BASE64
  umask 022

  local idents identity subject team
  idents=$(/usr/bin/security find-identity -p codesigning -v "$keychain" || true)
  identity=$(printf '%s\n' "$idents" | sed -n 's/.*"\(Developer ID Application:.*\)"/\1/p' | head -1)
  if [[ -z "$identity" ]]; then
    fail "No Developer ID Application identity in the temporary keychain"
  fi
  echo "Signing identity: $identity"
  subject=$(/usr/bin/security find-certificate -c "$identity" -p "$keychain" | openssl x509 -noout -subject)
  team=$(printf '%s\n' "$subject" | sed -n 's/.*OU[[:space:]]*=[[:space:]]*\([A-Za-z0-9][A-Za-z0-9]*\).*/\1/p' | head -1)
  if [[ "$team" != "$APPLE_TEAM_ID" ]]; then
    fail "Developer ID certificate team does not match APPLE_TEAM_ID (certificate team is ${team:-unknown})"
  fi
  if [[ "$team" != "D4M4UVCKA6" ]]; then
    fail "Developer ID certificate team is ${team:-unknown}, expected D4M4UVCKA6"
  fi
  CODESIGN_IDENTITY=$identity
}

assert_developer_id_signature() {
  local bundle=$1
  local sig ents
  if ! sig=$(/usr/bin/codesign -dvv "$bundle" 2>&1); then
    printf '%s\n' "$sig"
    fail "codesign -dvv failed for $bundle"
  fi
  printf '%s\n' "$sig"
  grep -q 'flags=.*runtime' <<< "$sig" || fail "$bundle is missing the hardened runtime"
  grep -q 'Timestamp=' <<< "$sig" || fail "$bundle has no secure timestamp"
  grep -q 'TeamIdentifier=D4M4UVCKA6' <<< "$sig" || fail "$bundle TeamIdentifier is not D4M4UVCKA6"
  grep -q 'Authority=Developer ID Application:' <<< "$sig" || fail "$bundle is not signed with Developer ID Application"
  ents=$(/usr/bin/codesign -d --entitlements :- "$bundle" 2>/dev/null || true)
  grep -q 'com.apple.security.device.audio-input' <<< "$ents" || fail "$bundle is missing the microphone entitlement"
  grep -q 'com.apple.security.device.camera' <<< "$ents" || fail "$bundle is missing the camera entitlement"
  if ! /usr/bin/codesign --verify --deep --strict --verbose=2 "$bundle"; then
    fail "codesign --verify --deep --strict failed for $bundle"
  fi
}

write_api_key() {
  umask 077
  if ! printf '%s' "$APPLE_API_KEY_P8" > "$api_key"; then
    rm -f "$api_key"
    fail "Could not write the App Store Connect API key"
  fi
  chmod 600 "$api_key"
  if [[ ! -s "$api_key" ]]; then
    rm -f "$api_key"
    fail "APPLE_API_KEY_P8 is empty"
  fi
  # Keep a trailing newline for PEM readers. The byte itself is not printed.
  local last
  last=$(tail -c 1 "$api_key" || true)
  if [[ -n "$last" ]]; then
    printf '\n' >> "$api_key"
  fi
  unset last APPLE_API_KEY_P8
  umask 022
}

notarytool_submit() {
  local file=$1
  echo "Submitting $(basename "$file") to the Apple notary service"
  if [[ "$NOTARIZE_WITH" == api ]]; then
    /usr/bin/xcrun notarytool submit "$file" \
      --key "$api_key" \
      --key-id "$APPLE_API_KEY_ID" \
      --issuer "$APPLE_API_ISSUER" \
      --wait \
      --timeout 30m
  else
    /usr/bin/xcrun notarytool submit "$file" \
      --apple-id "$APPLE_ID" \
      --password "@env:APPLE_APP_PASSWORD" \
      --team-id "$APPLE_TEAM_ID" \
      --wait \
      --timeout 30m
  fi
}

notarize() {
  local file=$1
  if ! notarytool_submit "$file"; then
    fail "Notarization failed for $(basename "$file")"
  fi
  if ! /usr/bin/xcrun stapler staple "$file"; then
    fail "stapler could not staple $(basename "$file")"
  fi
  if ! /usr/bin/xcrun stapler validate "$file"; then
    fail "stapler validate failed for $(basename "$file")"
  fi
}

sign_app() {
  /usr/bin/plutil -lint "$here/entitlements.plist" >/dev/null
  # Drop Finder metadata that codesign rejects, then replace the ad-hoc
  # signature from tools/build-macos.sh.
  /usr/bin/xattr -cr "$app"
  if ! /usr/bin/codesign --force --options runtime --timestamp \
    --keychain "$keychain" \
    --entitlements "$here/entitlements.plist" \
    --sign "$CODESIGN_IDENTITY" \
    "$app"; then
    fail "codesign failed for Swarm.app"
  fi
  assert_developer_id_signature "$app"

  local notary_dir notary_zip
  notary_dir=$(mktemp -d "${TMPDIR:-/tmp}/swarm-notary.XXXXXX")
  scratch+=("$notary_dir")
  notary_zip=$notary_dir/Swarm-notarize.zip
  /usr/bin/ditto -c -k --keepParent "$app" "$notary_zip"
  # The ticket covers the app inside the zip. Staple the bundle itself,
  # then throw the upload zip away. The release zip is made afterwards.
  if ! notarytool_submit "$notary_zip"; then
    fail "Notarization failed for Swarm.app"
  fi
  if ! /usr/bin/xcrun stapler staple "$app"; then
    fail "stapler could not staple Swarm.app"
  fi
  if ! /usr/bin/xcrun stapler validate "$app"; then
    fail "stapler validate failed for Swarm.app"
  fi
}

# hdiutil -plist lists every partition. The one with a mount-point is the volume.
attach_image() {
  local image=$1 mode=$2 plist i mp dev
  plist=$(mktemp "${TMPDIR:-/tmp}/swarm-attach.XXXXXX")
  scratch+=("$plist")
  if [[ "$mode" == readwrite ]]; then
    /usr/bin/hdiutil attach -plist -readwrite -nobrowse "$image" > "$plist"
  else
    /usr/bin/hdiutil attach -plist -readonly -nobrowse "$image" > "$plist"
  fi
  mount=
  device=
  parent_device=
  i=0
  while [[ "$i" -lt 16 ]]; do
    mp=$(/usr/libexec/PlistBuddy -c "Print :system-entities:$i:mount-point" "$plist" 2>/dev/null || true)
    dev=$(/usr/libexec/PlistBuddy -c "Print :system-entities:$i:dev-entry" "$plist" 2>/dev/null || true)
    if [[ -z "$mp" && -z "$dev" ]]; then
      break
    fi
    if [[ -z "$parent_device" && -n "$dev" ]]; then
      parent_device=$dev
    fi
    if [[ -n "$mp" ]]; then
      mount=$mp
      device=$dev
    fi
    i=$((i + 1))
  done
  if [[ -z "$device" || -z "$mount" ]]; then
    echo "hdiutil attach plist:"
    cat "$plist"
    fail "Could not mount $image"
  fi
  mounted_device=$device
}

make_dmg() {
  local stage rw app_kb size_kb
  stage=$(mktemp -d "${TMPDIR:-/tmp}/swarm-dmg.XXXXXX")
  scratch+=("$stage")
  rw=$stage/swarm-rw.dmg
  app_kb=$(du -sk "$app" | awk '{ print $1 }')
  size_kb=$((app_kb + app_kb / 2 + 65536))
  /usr/bin/hdiutil create -size "${size_kb}k" -fs HFS+ -volname Swarm "$rw" >/dev/null
  attach_image "$rw" readwrite
  /usr/bin/ditto "$app" "$mount/Swarm.app"
  ln -s /Applications "$mount/Applications"
  # The volume icon is the same icns as the app. The custom-icon bit is
  # what makes Finder use .VolumeIcon.icns. SetFile is in the command
  # line tools; without it, the xattr is the same bit (kHasCustomIcon).
  cp "$app/Contents/Resources/swarm.icns" "$mount/.VolumeIcon.icns"
  if [[ -x /usr/bin/SetFile ]]; then
    /usr/bin/SetFile -a C "$mount"
  elif ! xattr -wx com.apple.FinderInfo \
    "0000000000000000040000000000000000000000000000000000000000000000" \
    "$mount"; then
    echo "::warning::Could not mark the disk image's volume icon. Swarm.app still carries Contents/Resources/swarm.icns."
  fi
  sync
  detach_mounted strict
  rm -f "$dmg_path" "${dmg_path}.dmg"
  /usr/bin/hdiutil convert "$rw" -format UDZO -ov -o "$dmg_path" >/dev/null
  if [[ ! -f "$dmg_path" && -f "${dmg_path}.dmg" ]]; then
    mv "${dmg_path}.dmg" "$dmg_path"
  fi
  if [[ ! -f "$dmg_path" ]]; then
    fail "hdiutil did not create $dmg_path"
  fi
}

# Print the spctl path, or return 1 when this Mac has none.
# GitHub-hosted macos-15 (image 20261207) and macos-15-intel do not ship
# /usr/bin/spctl.
spctl_path() {
  if [[ -x /usr/bin/spctl ]]; then
    printf '%s\n' /usr/bin/spctl
    return 0
  fi
  local found
  found=$(command -v spctl 2>/dev/null || true)
  if [[ -n "$found" && -x "$found" ]]; then
    printf '%s\n' "$found"
    return 0
  fi
  return 1
}

# Execute assessment of a signed app. codesign --verify has already run.
# A missing spctl skips this and warns; it does not fail the build.
assess_signed_app() {
  local bundle=$1 bin
  if bin=$(spctl_path); then
    if ! "$bin" -a -vvv -t execute "$bundle"; then
      fail "spctl rejected Swarm.app"
    fi
  else
    echo "::warning title=spctl missing::spctl is not installed, so the Gatekeeper execute assessment of Swarm.app was skipped. codesign --verify --deep --strict succeeded."
  fi
}

# Install assessment of the notarized DMG.
# With spctl, the assessment must report the image accepted and Notarized.
# Without it, codesign --verify --deep --strict has already run, and
# stapler validate is required. syspolicy_check is optional either way.
assess_signed_dmg() {
  local bin out policy
  if bin=$(spctl_path); then
    out=$("$bin" -a -vvv -t install "$dmg_path" 2>&1) || {
      printf '%s\n' "$out"
      fail "spctl -a -vvv -t install rejected the DMG"
    }
    printf '%s\n' "$out"
    grep -q 'accepted' <<< "$out" || fail "spctl did not accept the DMG"
    grep -q 'Notarized' <<< "$out" || fail "spctl did not report the DMG as notarized"
  else
    echo "::warning title=spctl missing::spctl is not installed (no /usr/bin/spctl), so Gatekeeper assessment of the DMG was skipped. codesign --verify --deep --strict already succeeded. Requiring xcrun stapler validate."
    if ! /usr/bin/xcrun stapler validate "$dmg_path"; then
      fail "stapler validate failed for the DMG"
    fi
  fi
  if [[ -x /usr/bin/syspolicy_check ]]; then
    policy=/usr/bin/syspolicy_check
  elif [[ -x /usr/sbin/syspolicy_check ]]; then
    policy=/usr/sbin/syspolicy_check
  else
    policy=$(command -v syspolicy_check 2>/dev/null || true)
  fi
  if [[ -z "$policy" || ! -x "$policy" ]]; then
    return 0
  fi
  if "$policy" distribution "$dmg_path"; then
    echo "syspolicy_check distribution accepted the DMG (not required)"
  else
    echo "::warning title=syspolicy_check::syspolicy_check distribution did not accept the DMG. This check is optional and does not fail the build."
  fi
}

assert_dmg_layout() {
  local link
  attach_image "$dmg_path" readonly
  if [[ ! -d "$mount/Swarm.app" ]]; then
    fail "DMG is missing Swarm.app"
  fi
  if [[ ! -L "$mount/Applications" ]]; then
    fail "DMG is missing the Applications symlink"
  fi
  link=$(readlink "$mount/Applications")
  if [[ "$link" != "/Applications" ]]; then
    fail "Applications symlink points at ${link:-nothing}, expected /Applications"
  fi
  if [[ "$signing" -eq 1 ]]; then
    assert_developer_id_signature "$mount/Swarm.app"
    assess_signed_app "$mount/Swarm.app"
  elif ! /usr/bin/codesign --verify --deep --strict --verbose=2 "$mount/Swarm.app"; then
    fail "codesign --verify --deep --strict failed for the app inside the unsigned DMG"
  fi
  detach_mounted strict
}

assert_distribution_zip() {
  local extract=$1
  if [[ ! -d "$extract/Swarm.app" ]]; then
    fail "Release zip is missing Swarm.app"
  fi
  # ditto keeps the mode. A 0644 Contents/MacOS/swarm is an app Finder will not open.
  if [[ ! -x "$extract/Swarm.app/Contents/MacOS/swarm" ]]; then
    fail "Release zip lost the executable bit on Contents/MacOS/swarm"
  fi
  local bin
  for bin in "$extract/Swarm.app/Contents/MacOS/"*; do
    if [[ -f "$bin" && ! -x "$bin" ]]; then
      fail "Release zip lost the executable bit on $(basename "$bin")"
    fi
  done
  if [[ "$signing" -eq 1 ]]; then
    assert_developer_id_signature "$extract/Swarm.app"
    if ! /usr/bin/xcrun stapler validate "$extract/Swarm.app"; then
      fail "The app inside the release zip has no stapled notarization ticket"
    fi
  elif ! /usr/bin/codesign --verify --deep --strict --verbose=2 "$extract/Swarm.app"; then
    fail "codesign --verify --deep --strict failed for the app inside the zip"
  fi
}

mkdir -p "$root/dist"
# `.app.zip`, not `.zip`. Releases 4.0.5–4.0.8 install the old name and
# drop the executable bit, then replace Swarm.app with a copy Finder will
# not open. See docs/RELEASING.md.
zip_path=$root/dist/Swarm-${arch}-apple-darwin.app.zip
dmg_path=$root/dist/Swarm-${arch}-apple-darwin.dmg
rm -f "$zip_path" "$dmg_path"

if [[ "$signing" -eq 1 ]]; then
  import_identity
  if [[ "$NOTARIZE_WITH" == api ]]; then
    write_api_key
  fi
  sign_app
fi

# ditto stores each file's mode. Put the executable bit back in case
# codesign replaced the binary. The extract check fails if the zip drops it.
chmod +x "$app/Contents/MacOS/"*
/usr/bin/ditto -c -k --keepParent "$app" "$zip_path"
extract=$(mktemp -d "${TMPDIR:-/tmp}/swarm-zip.XXXXXX")
scratch+=("$extract")
/usr/bin/ditto -x -k "$zip_path" "$extract"
assert_distribution_zip "$extract"

make_dmg

if [[ "$signing" -eq 1 ]]; then
  if ! /usr/bin/codesign --force --timestamp \
    --keychain "$keychain" \
    --sign "$CODESIGN_IDENTITY" \
    "$dmg_path"; then
    fail "codesign failed for the DMG"
  fi
  if ! /usr/bin/codesign --verify --deep --strict --verbose=2 "$dmg_path"; then
    fail "codesign --verify --deep --strict failed for the DMG"
  fi
  # notarize() staples the DMG and validates that ticket. The app was
  # already stapled above. assess_signed_dmg is the Gatekeeper check.
  notarize "$dmg_path"
  assess_signed_dmg
  unset APPLE_APP_PASSWORD APPLE_ID APPLE_API_KEY_ID APPLE_API_ISSUER APPLE_API_KEY_P8
  rm -f "$api_key"
fi

assert_dmg_layout

if [[ "$signing" -eq 1 ]]; then
  echo "Signed, notarized and stapled: $zip_path"
  echo "Signed, notarized and stapled: $dmg_path"
else
  echo "Unsigned zip (signing secrets are not set): $zip_path"
  echo "Unsigned DMG (signing secrets are not set): $dmg_path"
fi

finish
