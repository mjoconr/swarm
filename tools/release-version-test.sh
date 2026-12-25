#!/bin/bash
# The bundle version: a v1.2.3 tag, otherwise the Cargo package version.
# The build number: the Actions run number, otherwise 0.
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

check_build() {
  local expect=$1
  shift
  local got
  got=$(SWARM_BUILD_NUMBER="$1" build_number)
  [[ $got == "$expect" ]] || fail "SWARM_BUILD_NUMBER=${1-<unset>} -> '$got', expected $expect"
}

check_build 152 152
check_build 152 '  152  '
check_build 152 $'152\n'
check_build 152 $'\n152\n'
check_build 152 0152
check_build 152 000152
check_build 1 1
check_build 0 0
check_build 0 00
check_build 0 ''
check_build 0 '   '
check_build 0 4.0.9
check_build 0 v152
check_build 0 -1
check_build 0 152abc
check_build 0 $'15\n2'
check_build 0 +152

unset SWARM_BUILD_NUMBER
got=$(build_number)
[[ $got == 0 ]] || fail "unset build number -> '$got', expected 0"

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
grep -q 'build_number' "$root/tools/build-macos.sh" || fail "build-macos.sh does not stamp the build number"
grep -q 'CFBundleShortVersionString' "$root/tools/build-macos.sh" || fail "Info.plist lost CFBundleShortVersionString"
grep -q 'CFBundleVersion' "$root/tools/build-macos.sh" || fail "Info.plist lost CFBundleVersion"
grep -q '<string>$version</string>' "$root/tools/build-macos.sh" || fail "CFBundleShortVersionString is not the release version"
grep -q '<string>$build</string>' "$root/tools/build-macos.sh" || fail "CFBundleVersion is not the build number"
grep -q 'release_version android/Cargo.toml' "$root/tools/build-android.sh" || fail "build-android.sh does not stamp versionName"
grep -q 'android:versionName=' "$root/tools/build-android.sh" || fail "build-android.sh does not write versionName"
grep -q 'release_version ios/Cargo.toml' "$root/tools/build-ios.sh" || fail "build-ios.sh does not stamp the bundle version"
grep -q 'ios_build_number' "$root/tools/build-ios.sh" || fail "build-ios.sh does not stamp the build number"
grep -q 'Set :CFBundleShortVersionString $version' "$root/tools/build-ios.sh" || fail "the iPhone short version is not the release version"
grep -q 'Set :CFBundleVersion $build' "$root/tools/build-ios.sh" || fail "the iPhone build number is not CFBundleVersion"
grep -q 'CURRENT_PROJECT_VERSION=$build' "$root/tools/build-ios.sh" || fail "the iPhone plist build is not the build number"
grep -q 'CFBundleShortVersionString' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost CFBundleShortVersionString"
grep -q 'CFBundleVersion' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost CFBundleVersion"
grep -q 'CFBundleDisplayName' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost the display name"
grep -q 'UIApplicationSceneManifest' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost the scene manifest"
grep -q 'SlintWindowSceneDelegate' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost SlintWindowSceneDelegate"
grep -q 'NSCameraUsageDescription' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost the camera reason"
grep -q 'NSMicrophoneUsageDescription' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost the microphone reason"
grep -q 'NSLocalNetworkUsageDescription' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost the local network reason"
grep -q 'UIBackgroundModes' "$root/ios/Info.plist" || fail "the iPhone Info.plist lost UIBackgroundModes"
grep -q '<string>audio</string>' "$root/ios/Info.plist" || fail "the iPhone Info.plist does not keep call audio in the background"
grep -q 'keychain-access-groups' "$root/ios/Swarm.entitlements" || fail "signed iPhone builds lost Keychain access groups"
grep -q 'application-identifier' "$root/ios/Swarm.entitlements" || fail "signed iPhone builds lost the application identifier"
grep -q 'group.net.pineview.swarm' "$root/ios/Swarm.entitlements" || fail "signed iPhone builds lost the screen-share App Group"
grep -q 'SwarmBroadcast' "$root/ios/project.yml" || fail "Xcode is not building the screen-share Broadcast extension"
grep -q 'com.apple.broadcast-services-upload' "$root/ios/Broadcast/Info.plist" || fail "the Broadcast extension is not a ReplayKit upload extension"
grep -q 'build_broadcast' "$root/tools/build-ios.sh" || fail "build-ios.sh does not embed the Broadcast extension"
grep -q 'CODE_SIGN_ENTITLEMENTS: Swarm.entitlements' "$root/ios/project.yml" || fail "Xcode is not pointed at the iPhone entitlements"
grep -q 'write_sign_entitlements' "$root/tools/build-ios.sh" || fail "build-ios.sh does not write Keychain entitlements for a signed build"
grep -q -- '--entitlements' "$root/tools/build-ios.sh" || fail "build-ios.sh does not pass --entitlements when signing"
grep -q -- '--stamp-version' "$root/ios/project.yml" || fail "Xcode does not stamp the iPhone version"
grep -q 'CURRENT_PROJECT_VERSION: "0"' "$root/ios/project.yml" || fail "the iPhone project build number is not 0"
grep -q 'INFOPLIST_FILE: Info.plist' "$root/ios/project.yml" || fail "xcodegen is not pointed at the hand-written Info.plist"
grep -q 'GENERATE_INFOPLIST_FILE: NO' "$root/ios/project.yml" || fail "Xcode would generate an Info.plist over the hand-written one"
if grep -Eq '^[[:space:]]+info:' "$root/ios/project.yml"; then
  fail "ios/project.yml info key makes xcodegen overwrite Info.plist"
fi

iss=$root/packaging/windows/swarm.iss
grep -q 'AppVersion={#MyAppVersion}' "$iss" || fail "AppVersion is not MyAppVersion"
grep -q 'VersionInfoVersion={#MyAppVersion}' "$iss" || fail "the installer file version is not MyAppVersion"
grep -q 'VersionInfoProductVersion={#MyAppVersion}' "$iss" || fail "the installer product version is not MyAppVersion"
grep -q '/DMyAppVersion=' "$root/packaging/windows/build-installer.ps1" || fail "the installer script does not pass /DMyAppVersion"
grep -q 'SWARM_RELEASE_VERSION' "$root/.github/workflows/release.yml" || fail "release.yml does not set SWARM_RELEASE_VERSION"
build_lines=$(grep -c 'SWARM_BUILD_NUMBER: ${{ github.run_number }}' "$root/.github/workflows/release.yml" || true)
[[ $build_lines -ge 3 ]] || fail "release.yml passes the build number $build_lines times, expected the Linux, Windows and macOS jobs"
grep -q 'SWARM_BUILD_NUMBER: ${{ github.run_number }}' "$root/.github/workflows/ci.yml" || fail "ci.yml does not pass github.run_number as SWARM_BUILD_NUMBER"

echo "release version ok"
