#!/bin/bash
# Builds the native desktop client and packages it as target/release/Swarm.app.
# Needs the macOS Command Line Tools, Rust and the build dependencies in README.md.
# Usage: tools/build-macos.sh
#        tools/build-macos.sh --package-only /path/to/swarm
#
# SWARM_CARGO_TARGET selects the Rust target. Unset, the build is native
# (the machine's own host). x86_64-apple-darwin on an Apple Silicon Mac
# cross-compiles: Opus is built from the sources audiopus_sys vendors,
# and C/C++ (OpenH264 via cc, this tree's Objective-C) is compiled for
# x86_64. Diagnostics go to stderr. The only stdout is the Swarm.app path.
set -euo pipefail

binary=
expect_arch=
if [[ $# -eq 2 && $1 == --package-only ]]; then
  binary=$2
  [[ $binary = /* ]] || binary=$PWD/$binary
elif [[ $# -ne 0 ]]; then
  echo "Usage: $0 [--package-only /path/to/swarm]" >&2
  exit 2
fi

if [[ $(uname -s) != Darwin ]]; then
  echo "Swarm.app must be packaged on macOS." >&2
  exit 1
fi

cd "$(dirname "$0")/.."
output=${CARGO_TARGET_DIR:-target}/release
minimum_supported_os=14.0

# True when the static library is one x86_64 Mach-O slice.
opus_lib_is_x86_64() {
  local lib=$1 archs info
  [[ -f $lib ]] || return 1
  archs=$(/usr/bin/lipo -archs "$lib" 2>/dev/null || true)
  if [[ $archs == x86_64 ]]; then
    return 0
  fi
  info=$(/usr/bin/lipo -info "$lib" 2>/dev/null || true)
  # Thin archive: "Non-fat file: … is architecture: x86_64".
  [[ $info == *"architecture: x86_64" ]]
}

# audiopus_sys 0.1.8's own build runs ./configure on the Opus tree it
# vendors, with no --host. On Apple Silicon that detects the host CPU and
# emits arm64 objects, and an arm64 Homebrew libopus cannot be linked into
# an x86_64 binary either. Configure that vendored tree for
# x86_64-apple-darwin first (the same idea as tools/build-windows.sh) and
# point the crate at the static library. cmake, nasm and pkg-config stay
# host tools: nasm assembles OpenH264's x86 for the cargo target, and
# CMAKE_OSX_ARCHITECTURES keeps a cmake build off the host architecture.
# This Opus release has no CMakeLists, so the host cmake does not build it.
prepare_x86_64_apple_cross() {
  local flags deps jobs src registry candidate libtool_prefix
  flags="-arch x86_64 -mmacosx-version-min=${MACOSX_DEPLOYMENT_TARGET}"
  export CMAKE_OSX_ARCHITECTURES="${CMAKE_OSX_ARCHITECTURES:-x86_64}"
  export PKG_CONFIG_ALLOW_CROSS="${PKG_CONFIG_ALLOW_CROSS:-1}"
  export CC="${CC:-clang}"
  export CXX="${CXX:-clang++}"
  export CFLAGS="${CFLAGS:-$flags}"
  export CXXFLAGS="${CXXFLAGS:-$flags}"
  export LDFLAGS="${LDFLAGS:--arch x86_64}"
  # Skip pkg-config so an arm64 libopus on the machine is not linked.
  export OPUS_NO_PKG=1

  deps=$PWD/target/macos-x86_64-deps
  export OPUS_LIB_DIR="$deps/lib"
  if opus_lib_is_x86_64 "$OPUS_LIB_DIR/libopus.a"; then
    echo "Using x86_64 Opus at $OPUS_LIB_DIR" >&2
    return 0
  fi

  echo "Cross-compiling x86_64-apple-darwin on $(uname -m)" >&2
  echo "CC=$CC" >&2
  echo "CFLAGS=$CFLAGS" >&2
  echo "CXX=$CXX" >&2
  echo "CXXFLAGS=$CXXFLAGS" >&2
  echo "LDFLAGS=$LDFLAGS" >&2
  echo "CMAKE_OSX_ARCHITECTURES=$CMAKE_OSX_ARCHITECTURES" >&2
  echo "MACOSX_DEPLOYMENT_TARGET=$MACOSX_DEPLOYMENT_TARGET" >&2
  echo "PKG_CONFIG_ALLOW_CROSS=$PKG_CONFIG_ALLOW_CROSS" >&2

  if ! command -v autoconf >/dev/null || ! command -v automake >/dev/null; then
    echo "autoconf and automake are required to build the vendored Opus (brew install autoconf automake libtool)" >&2
    exit 1
  fi

  cargo fetch --locked >&2
  registry=${CARGO_HOME:-$HOME/.cargo}/registry/src
  src=
  shopt -s nullglob
  for candidate in "$registry"/*/audiopus_sys-*/opus; do
    src=$candidate
    break
  done
  shopt -u nullglob
  if [[ -z $src ]]; then
    echo "audiopus_sys's bundled Opus sources were not found under $registry after cargo fetch --locked" >&2
    exit 1
  fi

  rm -rf "$deps/opus-build"
  mkdir -p "$deps"
  cp -R "$src" "$deps/opus-build"

  # Homebrew installs GNU libtool as glibtoolize so it does not replace
  # Apple's libtool. autoreconf needs libtoolize and libtool's m4 macros.
  if command -v brew >/dev/null 2>&1; then
    libtool_prefix=$(brew --prefix libtool 2>/dev/null || true)
    if [[ -n $libtool_prefix && -d $libtool_prefix/share/aclocal ]]; then
      export ACLOCAL_PATH="$libtool_prefix/share/aclocal${ACLOCAL_PATH:+:$ACLOCAL_PATH}"
    fi
    if [[ -n $libtool_prefix && ! -x $libtool_prefix/bin/libtoolize && -x $libtool_prefix/bin/glibtoolize ]]; then
      mkdir -p "$deps/bin"
      ln -sfn "$libtool_prefix/bin/glibtoolize" "$deps/bin/libtoolize"
      export PATH="$deps/bin:$PATH"
      export LIBTOOLIZE="$libtool_prefix/bin/glibtoolize"
    fi
  fi
  if ! command -v libtoolize >/dev/null; then
    echo "libtoolize is required to build the vendored Opus (brew install libtool)" >&2
    exit 1
  fi

  jobs=$(sysctl -n hw.ncpu)
  # CFLAGS is already set, so configure will not add its usual -O2.
  # Without it Opus warns that the codec will be very slow.
  (
    cd "$deps/opus-build"
    sh autogen.sh
    CFLAGS="-O2 ${CFLAGS}" CXXFLAGS="-O2 ${CXXFLAGS}" \
      sh configure --host=x86_64-apple-darwin --prefix="$deps" \
      --enable-static --disable-shared \
      --disable-doc --disable-extra-programs
    make -j"$jobs"
    make install
  ) >&2

  if ! opus_lib_is_x86_64 "$OPUS_LIB_DIR/libopus.a"; then
    echo "Opus static library is not a single x86_64 slice: $OPUS_LIB_DIR/libopus.a" >&2
    /usr/bin/lipo -info "$OPUS_LIB_DIR/libopus.a" >&2 || true
    /usr/bin/file -b "$OPUS_LIB_DIR/libopus.a" >&2 || true
    exit 1
  fi
  echo "built Opus for x86_64-apple-darwin into $deps" >&2
}

if [[ -z $binary ]]; then
  . tools/remap.sh
  host=$(rustc -vV | sed -n 's/^host: //p')
  target=${SWARM_CARGO_TARGET:-$host}
  if [[ $target == "$host" ]]; then
    MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-$minimum_supported_os} \
      OPUS_STATIC=1 cargo build --locked --release -p swarm-cli "$(remap_paths "$host")"
    binary=$output/swarm
  else
    if [[ $target != x86_64-apple-darwin ]]; then
      echo "Cross-compiling $target is not supported. This script cross-compiles x86_64-apple-darwin only." >&2
      exit 1
    fi
    export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-$minimum_supported_os}"
    prepare_x86_64_apple_cross
    OPUS_STATIC=1 cargo build --locked --release -p swarm-cli --target "$target" "$(remap_paths "$target")"
    binary=${CARGO_TARGET_DIR:-target}/$target/release/swarm
  fi
  if [[ $target == x86_64-apple-darwin ]]; then
    expect_arch=x86_64
  fi
fi

if ! /usr/bin/otool -hv "$binary" | awk '
  /^MH_MAGIC/ { headers++; if ($5 != "EXECUTE") bad = 1 }
  END { exit !headers || bad }
'; then
  echo "Expected a Mach-O executable: $binary" >&2
  exit 1
fi

# A cross build must not ship the host architecture. lipo -archs on the
# executable is a single word (x86_64); file -b omits the path, which
# itself contains the target triple.
if [[ -n $expect_arch ]]; then
  mach_arch=$(/usr/bin/lipo -archs "$binary")
  echo "lipo -archs: $mach_arch" >&2
  /usr/bin/file -b "$binary" >&2
  if [[ $mach_arch != "$expect_arch" ]]; then
    echo "Refusing to package $binary: lipo reports ${mach_arch:-nothing}, expected $expect_arch" >&2
    exit 1
  fi
  if ! /usr/bin/file -b "$binary" | grep -q "$expect_arch"; then
    echo "file(1) does not report $expect_arch for $binary" >&2
    exit 1
  fi
fi

min_os=$(/usr/bin/vtool -show-build "$binary" | awk '
  $1 == "cmd" { legacy = ($2 == "LC_VERSION_MIN_MACOSX"); macos = 0 }
  $1 == "platform" { macos = ($2 == "MACOS") }
  (macos && $1 == "minos") || (legacy && $1 == "version") { print $2 }
' | sort -u)
if [[ ! $min_os =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
  echo "Expected a macOS executable with one minimum system version: $binary" >&2
  exit 1
fi
if [[ ${min_os%%.*} -lt ${minimum_supported_os%%.*} ]]; then
  min_os=$minimum_supported_os
fi
# A release tag (SWARM_RELEASE_VERSION=v4.0.5) is the short version
# (CFBundleShortVersionString). Anything else is the Cargo version.
# CFBundleVersion is the build number (SWARM_BUILD_NUMBER, or 0): one
# integer that only goes up. Apple rejects anything else at
# notarization, and both are written before the bundle is signed.
. tools/release-version.sh
version=$(release_version cli/Cargo.toml)
build=$(build_number)
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "Refusing a bundle version Apple would reject: ${version:-empty}" >&2
  exit 1
fi
if [[ ! "$build" =~ ^[0-9]+$ ]]; then
  echo "Refusing a bundle build number Apple would reject: ${build:-empty}" >&2
  exit 1
fi

mkdir -p "$output"
# Stage outside synced folders, whose Finder metadata can invalidate a
# freshly signed bundle while it is still being assembled.
stage=$(mktemp -d "${TMPDIR:-/tmp}/swarm-app.XXXXXX")
app=$stage/Swarm.app
bundle=$output/Swarm.app
backup=$stage/previous.app
lock=$output/.swarm-app.lock
locked=0
cleanup() {
  if [[ ( -e $backup || -L $backup ) && ! -e $bundle && ! -L $bundle ]]; then
    if ! mv "$backup" "$bundle"; then
      echo "Previous app is still at $backup" >&2
      rmdir "$lock"
      return 1
    fi
  fi
  rm -rf "$stage"
  if [[ $locked -eq 1 ]]; then
    rmdir "$lock"
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
if [[ ! -f assets/icon/macos/swarm.icns ]]; then
  echo "Missing assets/icon/macos/swarm.icns. Run tools/generate-icons.py." >&2
  exit 1
fi
install -m 755 "$binary" "$app/Contents/MacOS/swarm"
install -m 644 LICENCE "$app/Contents/Resources/LICENCE"
install -m 644 assets/icon/macos/swarm.icns "$app/Contents/Resources/swarm.icns"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDisplayName</key>
  <string>Swarm</string>
  <key>CFBundleExecutable</key>
  <string>swarm</string>
  <key>CFBundleIconFile</key>
  <string>swarm</string>
  <key>CFBundleIdentifier</key>
  <string>com.cwne88.swarm</string>
  <key>CFBundleName</key>
  <string>Swarm</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$version</string>
  <key>CFBundleVersion</key>
  <string>$build</string>
  <key>LSMinimumSystemVersion</key>
  <string>$min_os</string>
  <key>NSCameraUsageDescription</key>
  <string>Swarm uses the camera for video calls, previews and scanning Swarm QR codes.</string>
  <key>NSCameraUseContinuityCameraDeviceType</key>
  <true/>
  <key>NSMicrophoneUsageDescription</key>
  <string>Swarm uses the microphone for voice and video calls.</string>
  <key>NSScreenCaptureUsageDescription</key>
  <string>Swarm shares the display you choose with the people in your call.</string>
  <key>NSLocalNetworkUsageDescription</key>
  <string>Swarm uses your local network to find and communicate with nearby peers.</string>
  <key>NSBonjourServices</key>
  <array>
    <string>_swarm._udp</string>
  </array>
</dict>
</plist>
EOF

/usr/bin/plutil -lint "$app/Contents/Info.plist" >/dev/null
# Finder and File Provider can attach metadata to files in Documents.
# This is a freshly generated bundle: remove extended attributes that
# codesign rejects before signing it.
/usr/bin/xattr -cr "$app"
/usr/bin/codesign --force --sign - "$app"
/usr/bin/codesign --verify --strict "$app"

if ! mkdir "$lock"; then
  echo "The app output is locked: $lock" >&2
  exit 1
fi
locked=1
if [[ -e $bundle || -L $bundle ]]; then
  mv "$bundle" "$backup"
fi
mv "$app" "$output"
printf '%s\n' "$bundle"
