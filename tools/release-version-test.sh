#!/bin/bash
# The bundle version: a v1.2.3 tag, otherwise the Cargo package version.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
# shellcheck disable=SC1091
. "$here/release-version.sh"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

cargo=$root/cli/Cargo.toml
android=$root/android/Cargo.toml

check() {
  local expect=$1
  shift
  local got
  got=$(SWARM_RELEASE_VERSION="$1" release_version "$cargo")
  [[ $got == "$expect" ]] || fail "SWARM_RELEASE_VERSION=${1-<unset>} -> '$got', expected $expect"
}

check 4.0.5 v4.0.5
check 4.0.5 4.0.5
check 4.0.5 '  v4.0.5  '
check 4.0.5 $'v4.0.5\n'
check 4.0.0 ''
check 4.0.0 '   '
check 4.0.0 v4.0.5-rc1
check 4.0.0 not-a-version
check 4.0.0 v
check 4.0.0 V4.0.5
check 4.0.0 4a0b5
check 4.0.0 4.0.5extra
check 4.0.0 1.2.3.4

unset SWARM_RELEASE_VERSION
got=$(release_version "$cargo")
[[ $got == 4.0.0 ]] || fail "unset -> '$got', expected the Cargo version 4.0.0"
got=$(release_version "$android")
[[ $got == 4.0.0 ]] || fail "android Cargo.toml -> '$got', expected 4.0.0"

if SWARM_RELEASE_VERSION= release_version "$root/no-such-Cargo.toml" >/dev/null 2>&1; then
  fail "a missing Cargo.toml should fail when there is no tag"
fi
if SWARM_RELEASE_VERSION=v4.0.5 release_version "$root/no-such-Cargo.toml" >/dev/null; then
  :
else
  fail "a tag does not need the Cargo.toml"
fi

# The Mac bundle, the installer, the APK and the iPhone app all ask this
# script (or, on Windows, the same three-number rule) for the version they show.
grep -q 'release_version cli/Cargo.toml' "$root/tools/build-macos.sh" || fail "build-macos.sh does not stamp the bundle version"
grep -q 'CFBundleShortVersionString' "$root/tools/build-macos.sh" || fail "Info.plist lost CFBundleShortVersionString"
grep -q 'CFBundleVersion' "$root/tools/build-macos.sh" || fail "Info.plist lost CFBundleVersion"
grep -q 'release_version android/Cargo.toml' "$root/tools/build-android.sh" || fail "build-android.sh does not stamp versionName"
grep -q 'android:versionName=' "$root/tools/build-android.sh" || fail "build-android.sh does not write versionName"
grep -q 'release_version ios/Cargo.toml' "$root/tools/build-ios.sh" || fail "build-ios.sh does not stamp the bundle version"
grep -q 'CFBundleShortVersionString' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost CFBundleShortVersionString"
grep -q 'CFBundleVersion' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost CFBundleVersion"
grep -q -- '--stamp-version' "$root/ios/project.yml" || fail "Xcode does not stamp the iPhone version"

iss=$root/packaging/windows/swarm.iss
grep -q 'AppVersion={#MyAppVersion}' "$iss" || fail "AppVersion is not MyAppVersion"
grep -q 'VersionInfoVersion={#MyAppVersion}' "$iss" || fail "the installer file version is not MyAppVersion"
grep -q 'VersionInfoProductVersion={#MyAppVersion}' "$iss" || fail "the installer product version is not MyAppVersion"
grep -q '/DMyAppVersion=' "$root/packaging/windows/build-installer.ps1" || fail "the installer script does not pass /DMyAppVersion"
grep -q 'SWARM_RELEASE_VERSION' "$root/.github/workflows/release.yml" || fail "release.yml does not set SWARM_RELEASE_VERSION"

echo "release version ok"
