#!/bin/bash
# Builds the iPhone app.
#
#   tools/build-ios.sh                 unsigned arm64 simulator app,
#                                      target/ios/Swarm.app
#   tools/build-ios.sh --device        unsigned arm64 device binary,
#                                      wrapped the same way
#
# Xcode's build phase (ios/project.yml) runs `tools/build-ios.sh --xcode`
# and this script writes the executable Xcode asked for.
#
# Needs macOS with Xcode, Rust, and (for the bundled Opus library)
# autoconf, automake and libtool. The iOS targets, if missing:
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
#
# The bundle id is SWARM_IOS_BUNDLE_ID (default net.pineview.swarm).
# The app is unsigned unless IOS_CODE_SIGN_IDENTITY is set. When it is,
# the team is APPLE_TEAM_ID, or D4M4UVCKA6 if that is empty. Signed
# builds always embed Keychain entitlements (application-identifier and
# keychain-access-groups for TEAM.net.pineview.swarm) and the App Group
# group.$BUNDLE_ID used by screen sharing. The multicast
# entitlement is added only when SWARM_IOS_MULTICAST_ENTITLEMENT=1 as
# well: a profile that does not carry the entitlement will not install
# an app that claims it.
#
# Minimum iOS is 16. Keep it in step with ios/Info.plist and
# ios/project.yml. Installing on a phone from Xcode is docs/IOS-DEVICE.md.
# See docs/IOS.md for the design.
#
# The short version in the built Info.plist is SWARM_RELEASE_VERSION
# when that is major.minor.patch (a release tag, with or without a
# leading v), and ios/Cargo.toml otherwise. The build number
# (CFBundleVersion) is SWARM_BUILD_NUMBER, or 0. The same pair as the
# Mac bundle. `tools/build-ios.sh --stamp-version` writes both into
# the app Xcode just built. See tools/release-version.sh.
set -euo pipefail

MIN_OS=16.0
BUNDLE_ID=${SWARM_IOS_BUNDLE_ID:-net.pineview.swarm}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"

if [[ $(uname -s) != Darwin ]]; then
  echo "The iPhone app is built on macOS (Xcode has the iOS SDK)." >&2
  exit 1
fi
if ! xcrun --find clang >/dev/null 2>&1; then
  echo "Xcode is needed: xcrun could not find clang." >&2
  exit 1
fi
if [[ ! $BUNDLE_ID =~ ^[A-Za-z0-9][A-Za-z0-9.-]+$ ]]; then
  echo "SWARM_IOS_BUNDLE_ID must be a bundle id: $BUNDLE_ID" >&2
  exit 1
fi

mode=simulator
if [[ ${1:-} == --device ]]; then
  mode=device
elif [[ ${1:-} == --xcode ]]; then
  mode=xcode
elif [[ ${1:-} == --stamp-version ]]; then
  mode=stamp
elif [[ -n ${1:-} ]]; then
  echo "Usage: $0 [--device | --xcode | --stamp-version]" >&2
  exit 2
fi

# A release tag (SWARM_RELEASE_VERSION=v4.0.7) is the short version.
# Anything else is the Cargo version. The build number is separate:
# an integer (SWARM_BUILD_NUMBER, or 0). Apple rejects anything else,
# and this is what the built Info.plist shows.
ios_version() {
  # shellcheck disable=SC1091
  . "$ROOT/tools/release-version.sh"
  local version
  version=$(release_version ios/Cargo.toml)
  if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Refusing an iOS version Apple would reject: ${version:-empty}" >&2
    return 1
  fi
  printf '%s\n' "$version"
}

ios_build_number() {
  # shellcheck disable=SC1091
  . "$ROOT/tools/release-version.sh"
  local build
  build=$(build_number)
  if [[ ! $build =~ ^[0-9]+$ ]]; then
    echo "Refusing an iOS build number Apple would reject: ${build:-empty}" >&2
    return 1
  fi
  printf '%s\n' "$build"
}

# The source Info.plist keeps Xcode's $(PRODUCT_...) placeholders. A
# failed build, including Opus's configure, must not leave that file
# rewritten. The built app's plist is a different path.
guard_source_plist() {
  local source="$ROOT/ios/Info.plist"
  local backup
  backup=$(mktemp "${TMPDIR:-/tmp}/swarm-info.XXXXXX")
  cp "$source" "$backup"
  # shellcheck disable=SC2064
  trap 'if ! cmp -s "'"$source"'" "'"$backup"'"; then cp "'"$backup"'" "'"$source"'"; echo "Restored ios/Info.plist (a build step had changed it)." >&2; fi; rm -f "'"$backup"'"; true' EXIT
}

refuse_source_plist() {
  local dest=$1
  local source=$ROOT/ios/Info.plist
  if [[ $dest -ef $source ]]; then
    echo "Refusing to modify the source Info.plist at $source" >&2
    exit 1
  fi
}

# Entitlements for a signed build. $(AppIdentifierPrefix) is an Xcode
# expansion; codesign needs the team prefix written out. Multicast is
# optional, as before.
write_sign_entitlements() {
  local dest=$1 team=$2
  local prefix="${team}."
  local app_id="${prefix}${BUNDLE_ID}"
  {
    echo '<?xml version="1.0" encoding="UTF-8"?>'
    echo '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    echo '<plist version="1.0">'
    echo '<dict>'
    echo '	<key>application-identifier</key>'
    echo "	<string>${app_id}</string>"
    echo '	<key>keychain-access-groups</key>'
    echo '	<array>'
    echo "		<string>${app_id}</string>"
    echo '	</array>'
    echo '	<key>com.apple.security.application-groups</key>'
    echo '	<array>'
    echo "		<string>group.${BUNDLE_ID}</string>"
    echo '	</array>'
    if [[ ${SWARM_IOS_MULTICAST_ENTITLEMENT:-} == 1 ]]; then
      echo '	<key>com.apple.developer.networking.multicast</key>'
      echo '	<true/>'
    fi
    echo '</dict>'
    echo '</plist>'
  } > "$dest"
}

write_broadcast_entitlements() {
  local dest=$1 team=$2
  local prefix="${team}."
  {
    echo '<?xml version="1.0" encoding="UTF-8"?>'
    echo '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">'
    echo '<plist version="1.0">'
    echo '<dict>'
    echo '	<key>application-identifier</key>'
    echo "	<string>${prefix}${BUNDLE_ID}.Broadcast</string>"
    echo '	<key>com.apple.security.application-groups</key>'
    echo '	<array>'
    echo "		<string>group.${BUNDLE_ID}</string>"
    echo '	</array>'
    echo '</dict>'
    echo '</plist>'
  } > "$dest"
}

sign_broadcast() {
  local appex=$1 identity=$2
  local team=${APPLE_TEAM_ID:-${DEVELOPMENT_TEAM:-D4M4UVCKA6}}
  local ents
  ents=$(mktemp "${TMPDIR:-/tmp}/swarm-bcast-ents.XXXXXX")
  write_broadcast_entitlements "$ents" "$team"
  codesign --force --sign "$identity" --identifier "${BUNDLE_ID}.Broadcast" --entitlements "$ents" "$appex"
  rm -f "$ents"
}

sign_target() {
  local target=$1 identity=$2
  local team=${APPLE_TEAM_ID:-${DEVELOPMENT_TEAM:-D4M4UVCKA6}}
  local ents
  ents=$(mktemp "${TMPDIR:-/tmp}/swarm-ents.XXXXXX")
  write_sign_entitlements "$ents" "$team"
  echo "signing for team $team" >&2
  if [[ -d $target/PlugIns/SwarmBroadcast.appex ]]; then
    sign_broadcast "$target/PlugIns/SwarmBroadcast.appex" "$identity"
  fi
  codesign --force --sign "$identity" --identifier "$BUNDLE_ID" --entitlements "$ents" "$target"
  rm -f "$ents"
}

# After a stamp, a signed bundle has to be signed again or the phone
# refuses it. Re-signing without entitlements would drop Keychain access.
resign_if_signed() {
  local target=$1
  local identity=${EXPANDED_CODE_SIGN_IDENTITY:-${CODE_SIGN_IDENTITY:-${IOS_CODE_SIGN_IDENTITY:-}}}
  if [[ -z $identity || $identity == - || ${CODE_SIGNING_ALLOWED:-YES} == NO ]]; then
    return
  fi
  if ! codesign -d "$target" >/dev/null 2>&1; then
    return
  fi
  sign_target "$target" "$identity"
}

if [[ $mode == stamp ]]; then
  plist="${TARGET_BUILD_DIR:?--stamp-version needs TARGET_BUILD_DIR}/${INFOPLIST_PATH:?--stamp-version needs INFOPLIST_PATH}"
  refuse_source_plist "$plist"
  if [[ ! -f $plist ]]; then
    echo "No built Info.plist at $plist" >&2
    exit 1
  fi
  version=$(ios_version)
  build=$(ios_build_number)
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$plist"
  /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build" "$plist"
  appex_plist="${TARGET_BUILD_DIR}/${WRAPPER_NAME:-Swarm.app}/PlugIns/SwarmBroadcast.appex/Info.plist"
  if [[ -f $appex_plist ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$appex_plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build" "$appex_plist"
  fi
  app="${CODESIGNING_FOLDER_PATH:-${TARGET_BUILD_DIR}/${WRAPPER_NAME:-}}"
  if [[ -n $app && -d $app ]]; then
    resign_if_signed "$app"
  fi
  exit 0
fi

guard_source_plist

# Opus's own build (inside audiopus_sys) links whatever pkg-config finds.
# On a Mac that is the Homebrew library, which is the wrong platform, so
# Opus is built here for the iOS SDK and the crate is pointed at it.
#
# Xcode's Run Script exports SDKROOT (and CC, CFLAGS, CPP, ...) for the
# app target. Opus's configure then runs its C preprocessor check without
# -arch. On an Intel Mac that is x86_64 against the iPhoneOS SDK, which
# fails: configure: error: C preprocessor "/lib/cpp" fails sanity check.
# Drop that environment inside the build and pass the iOS SDK only
# through the flags below. Unsetting SDKROOT before configure is what
# makes a one-step Xcode build work.
build_opus() {
  local cargo_target=$1 sdk=$2 arch=$3 min_flag=$4
  local deps=$ROOT/target/ios-deps/$cargo_target
  if [[ -f $deps/lib/libopus.a ]]; then
    return
  fi
  local cargo_home=${CARGO_HOME:-$HOME/.cargo}
  local crate
  crate=$(find "$cargo_home/registry/cache" -name 'audiopus_sys-*.crate' -print 2>/dev/null | head -1)
  if [[ -z $crate ]]; then
    echo "audiopus_sys was not downloaded. cargo fetch should have fetched it." >&2
    exit 1
  fi
  local stage sdk_path clang
  stage=$(mktemp -d "${TMPDIR:-/tmp}/swarm-opus.XXXXXX")
  tar -xzf "$crate" -C "$stage"
  local src
  src=$(echo "$stage"/audiopus_sys-*/opus)
  if [[ ! -d $src ]]; then
    echo "Opus sources were not in $crate" >&2
    exit 1
  fi
  rm -rf "$deps/opus-build"
  mkdir -p "$deps"
  cp -R "$src" "$deps/opus-build"
  rm -rf "$stage"
  sdk_path=$(xcrun --sdk "$sdk" --show-sdk-path)
  clang=$(xcrun --sdk "$sdk" --find clang)
  local host_triple build_triple
  case $arch in
    arm64) host_triple=aarch64-apple-darwin ;;
    x86_64) host_triple=x86_64-apple-darwin ;;
    *) echo "Opus: unsupported architecture $arch" >&2; exit 1 ;;
  esac
  # A host triple that is not this Mac's puts configure in cross mode,
  # so it does not try to run a simulator binary.
  if [[ $host_triple == aarch64-apple-darwin ]]; then
    build_triple=x86_64-apple-darwin
  else
    build_triple=aarch64-apple-darwin
  fi
  (
    cd "$deps/opus-build"
    if command -v brew >/dev/null 2>&1; then
      # A subshell, so this does not leak. macOS /bin/bash is 3.2, which
      # rejects `local` here.
      libtool_bin=$(brew --prefix libtool 2>/dev/null || true)/bin
      if [[ -d $libtool_bin ]]; then
        export PATH="$libtool_bin:$PATH"
      fi
    fi
    # See build_opus. Xcode's compiler environment must not reach configure.
    unset SDKROOT CC CXX CPP CFLAGS CXXFLAGS CPPFLAGS LDFLAGS LD || true
    unset CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH OBJC_INCLUDE_PATH LIBRARY_PATH || true
    unset MACOSX_DEPLOYMENT_TARGET || true
    sh autogen.sh >/dev/null
    export IPHONEOS_DEPLOYMENT_TARGET=$MIN_OS
    export CC="$clang"
    export CFLAGS="-arch $arch -isysroot $sdk_path $min_flag -O2 -fPIC"
    export CPPFLAGS="-arch $arch -isysroot $sdk_path $min_flag"
    # configure's preprocessor check uses CPP and CPPFLAGS, not CFLAGS.
    # Without -arch here it falls through to /lib/cpp and fails on an
    # Intel Mac whose SDKROOT was the iPhoneOS SDK.
    export CPP="$clang -E"
    export LDFLAGS="-arch $arch -isysroot $sdk_path $min_flag"
    export AR
    AR=$(xcrun --find ar)
    export RANLIB
    RANLIB=$(xcrun --find ranlib)
    ./configure --host="$host_triple" --build="$build_triple" --prefix="$deps" \
      --enable-static --disable-shared --disable-doc --disable-extra-programs >/dev/null
    make -j"$(sysctl -n hw.ncpu)" >/dev/null
    make install >/dev/null
  )
  if [[ ! -f $deps/lib/libopus.a ]]; then
    echo "Opus did not install libopus.a into $deps/lib" >&2
    exit 1
  fi
  echo "built Opus for $cargo_target into $deps" >&2
}

cargo_one() {
  local cargo_target=$1 sdk=$2 arch=$3 min_flag=$4 release_flag=$5
  rustup target add "$cargo_target" >/dev/null
  # A leaked SDKROOT makes host build scripts compile against the iOS SDK,
  # and makes Opus's configure fail its preprocessor check. build_opus
  # drops it again inside its own shell.
  unset SDKROOT || true
  build_opus "$cargo_target" "$sdk" "$arch" "$min_flag"
  # shellcheck disable=SC1091
  . "$ROOT/tools/remap.sh"
  export IPHONEOS_DEPLOYMENT_TARGET=$MIN_OS
  export OPUS_LIB_DIR=$ROOT/target/ios-deps/$cargo_target/lib
  export OPUS_STATIC=1
  export OPUS_NO_PKG=1
  # A leaked SDKROOT from this script would make host build scripts
  # compile against the iOS SDK. Leave it unset.
  unset SDKROOT || true
  cargo build --locked $release_flag --target "$cargo_target" -p swarm-ios "$(remap_paths "$cargo_target")"
}

# CARGO_TARGET_DIR may be set by the caller (Xcode mode sets it). The
# path cargo writes is that directory, or target/.
CARGO_TARGET_DIR_EFFECTIVE=${CARGO_TARGET_DIR:-$ROOT/target}

check_ios_binary() {
  local bin=$1 want=$2
  if ! /usr/bin/otool -hv "$bin" | awk '
    /^MH_MAGIC/ { headers++; if ($5 != "EXECUTE") bad = 1 }
    END { exit !headers || bad }
  '; then
    echo "Expected a Mach-O executable: $bin" >&2
    exit 1
  fi
  local platform minos major
  platform=$(/usr/bin/vtool -show-build "$bin" | awk '$1 == "platform" { print $2; exit }')
  minos=$(/usr/bin/vtool -show-build "$bin" | awk '$1 == "minos" { print $2; exit }')
  if [[ $platform != "$want" ]]; then
    echo "Expected an $want binary, vtool says ${platform:-nothing}: $bin" >&2
    exit 1
  fi
  major=${minos%%.*}
  if [[ ! $major =~ ^[0-9]+$ || $major -lt ${MIN_OS%%.*} ]]; then
    echo "Expected iOS $MIN_OS or newer, vtool says ${minos:-nothing}: $bin" >&2
    exit 1
  fi
}

write_plist() {
  local dest=$1 executable=$2 version build
  version=$(ios_version)
  build=$(ios_build_number)
  refuse_source_plist "$dest"
  BUNDLE_ID=$BUNDLE_ID EXECUTABLE_NAME=$executable MARKETING_VERSION=$version \
    CURRENT_PROJECT_VERSION=$build PRODUCT_NAME=Swarm OUT=$dest python3 -c '
import os
from pathlib import Path
text = Path("ios/Info.plist").read_text()
repl = {
    "$(PRODUCT_BUNDLE_IDENTIFIER)": os.environ["BUNDLE_ID"],
    "$(EXECUTABLE_NAME)": os.environ["EXECUTABLE_NAME"],
    "$(PRODUCT_NAME)": os.environ["PRODUCT_NAME"],
    "$(MARKETING_VERSION)": os.environ["MARKETING_VERSION"],
    "$(CURRENT_PROJECT_VERSION)": os.environ["CURRENT_PROJECT_VERSION"],
}
for key, value in repl.items():
    text = text.replace(key, value)
Path(os.environ["OUT"]).write_text(text)
'
  plutil -lint "$dest" >/dev/null
}

write_broadcast_plist() {
  local dest=$1 version build
  version=$(ios_version)
  build=$(ios_build_number)
  refuse_source_plist "$dest"
  BUNDLE_ID="${BUNDLE_ID}.Broadcast" EXECUTABLE_NAME=SwarmBroadcast MARKETING_VERSION=$version \
    CURRENT_PROJECT_VERSION=$build PRODUCT_NAME=SwarmBroadcast OUT=$dest python3 -c '
import os
from pathlib import Path
text = Path("ios/Broadcast/Info.plist").read_text()
repl = {
    "$(PRODUCT_BUNDLE_IDENTIFIER)": os.environ["BUNDLE_ID"],
    "$(EXECUTABLE_NAME)": os.environ["EXECUTABLE_NAME"],
    "$(PRODUCT_NAME)": os.environ["PRODUCT_NAME"],
    "$(MARKETING_VERSION)": os.environ["MARKETING_VERSION"],
    "$(CURRENT_PROJECT_VERSION)": os.environ["CURRENT_PROJECT_VERSION"],
}
for key, value in repl.items():
    text = text.replace(key, value)
Path(os.environ["OUT"]).write_text(text)
'
  plutil -lint "$dest" >/dev/null
}

# The Broadcast Upload Extension is a second Mach-O in PlugIns. CI's
# unsigned simulator app includes it so the bundle matches a phone build.
build_broadcast() {
  local sdk=$1 arch=$2 min_flag=$3 app=$4
  local sdk_path clang appex
  sdk_path=$(xcrun --sdk "$sdk" --show-sdk-path)
  clang=$(xcrun --sdk "$sdk" --find clang)
  appex=$app/PlugIns/SwarmBroadcast.appex
  mkdir -p "$appex"
  "$clang" -fobjc-arc -fblocks -fapplication-extension -O2 -arch "$arch" \
    -isysroot "$sdk_path" "$min_flag" -I "$ROOT/ios" \
    -e _NSExtensionMain \
    "$ROOT/ios/Broadcast/SwarmBroadcastHandler.m" \
    "$ROOT/ios/screen_frame.m" \
    "$ROOT/ios/screen_ipc.m" \
    -framework Foundation -framework ReplayKit -framework CoreMedia \
    -framework CoreVideo -framework Accelerate -framework ImageIO \
    -o "$appex/SwarmBroadcast"
  chmod +x "$appex/SwarmBroadcast"
  write_broadcast_plist "$appex/Info.plist"
}

sign_if_asked() {
  local target=$1
  if [[ -z ${IOS_CODE_SIGN_IDENTITY:-} ]]; then
    echo "unsigned ($target)" >&2
    return
  fi
  sign_target "$target" "$IOS_CODE_SIGN_IDENTITY"
}

cargo fetch --locked

if [[ $mode == xcode ]]; then
  if [[ -z ${ARCHS:-} || -z ${TARGET_BUILD_DIR:-} || -z ${EXECUTABLE_PATH:-} ]]; then
    echo "--xcode needs ARCHS, TARGET_BUILD_DIR and EXECUTABLE_PATH." >&2
    exit 1
  fi
  export CARGO_TARGET_DIR=${DERIVED_FILE_DIR:-$ROOT/target/xcode-cargo}/cargo
  CARGO_TARGET_DIR_EFFECTIVE=$CARGO_TARGET_DIR
  if [[ ${CONFIGURATION:-Release} == Debug ]]; then
    profile=debug
    release_flag=
  else
    profile=release
    release_flag=--release
  fi
  sim=0
  if [[ ${LLVM_TARGET_TRIPLE_SUFFIX-} == -simulator || ${SDK_NAME:-} == *simulator* ]]; then
    sim=1
  fi
  built=()
  for arch in $ARCHS; do
    case $arch in
      arm64)
        if [[ $sim -eq 1 ]]; then
          cargo_target=aarch64-apple-ios-sim
          sdk=iphonesimulator
          min_flag=-mios-simulator-version-min=$MIN_OS
        else
          cargo_target=aarch64-apple-ios
          sdk=iphoneos
          min_flag=-miphoneos-version-min=$MIN_OS
        fi
        ;;
      x86_64)
        cargo_target=x86_64-apple-ios
        sdk=iphonesimulator
        min_flag=-mios-simulator-version-min=$MIN_OS
        ;;
      *)
        echo "unsupported Xcode architecture: $arch" >&2
        exit 1
        ;;
    esac
    cargo_one "$cargo_target" "$sdk" "$arch" "$min_flag" "$release_flag"
    built+=("$CARGO_TARGET_DIR_EFFECTIVE/$cargo_target/$profile/swarm-ios")
  done
  mkdir -p "$(dirname "$TARGET_BUILD_DIR/$EXECUTABLE_PATH")"
  lipo -create -output "$TARGET_BUILD_DIR/$EXECUTABLE_PATH" "${built[@]}"
  if [[ ${CODE_SIGNING_ALLOWED:-NO} != NO && -n ${EXPANDED_CODE_SIGN_IDENTITY:-} && ${EXPANDED_CODE_SIGN_IDENTITY} != - ]]; then
    IOS_CODE_SIGN_IDENTITY=$EXPANDED_CODE_SIGN_IDENTITY sign_if_asked "$TARGET_BUILD_DIR/$EXECUTABLE_PATH"
  fi
  exit 0
fi

if [[ $mode == device ]]; then
  cargo_target=aarch64-apple-ios
  sdk=iphoneos
  min_flag=-miphoneos-version-min=$MIN_OS
  platform=IOS
  out=$ROOT/target/ios-device
else
  cargo_target=aarch64-apple-ios-sim
  sdk=iphonesimulator
  min_flag=-mios-simulator-version-min=$MIN_OS
  platform=IOSSIMULATOR
  out=$ROOT/target/ios
fi

cargo_one "$cargo_target" "$sdk" arm64 "$min_flag" --release
bin=$CARGO_TARGET_DIR_EFFECTIVE/$cargo_target/release/swarm-ios
check_ios_binary "$bin" "$platform"
app=$out/Swarm.app
rm -rf "$app"
mkdir -p "$app"
cp "$bin" "$app/Swarm"
chmod +x "$app/Swarm"
write_plist "$app/Info.plist" Swarm
build_broadcast "$sdk" arm64 "$min_flag" "$app"
sign_if_asked "$app"
echo "$app"
