# The version written into a Mac bundle, the Windows installer, and the
# Android versionName.
#
# SWARM_RELEASE_VERSION is the tag on a release build (with or without a
# leading v). major.minor.patch, three numbers, is used as written, so
# v4.0.5 is 4.0.5. Anything else — unset, a branch name, a pre-release
# suffix — is the version in the Cargo.toml passed as $1. Apple's
# CFBundleShortVersionString and Inno Setup's VersionInfoVersion only
# accept a numeric version, so a tag that is not three numbers stays on
# the Cargo version rather than failing notarization or the installer.
#
# The binary's own stamp (app/version_stamp.rs) is a little wider: the
# updater still compares that, and this script does not change it.
# packaging/windows/build-installer.ps1 applies the same three-number rule.

release_version() {
  local cargo=$1
  if [[ -z ${cargo:-} ]]; then
    echo "release_version needs a Cargo.toml" >&2
    return 1
  fi
  local raw=${SWARM_RELEASE_VERSION-}
  raw=${raw//$'\r'/}
  raw=${raw//$'\n'/}
  raw="${raw#"${raw%%[![:space:]]*}"}"
  raw="${raw%"${raw##*[![:space:]]}"}"
  local stamped=$raw
  while [[ "$stamped" == v* ]]; do
    stamped=${stamped#v}
  done
  if [[ $stamped =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    printf '%s\n' "$stamped"
    return 0
  fi
  if [[ ! -f $cargo ]]; then
    echo "Could not read a version from $cargo" >&2
    return 1
  fi
  local cargo_version
  cargo_version=$(awk -F '"' '/^version[[:space:]]*=/ { print $2; exit }' "$cargo")
  if [[ ! $cargo_version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Could not read a major.minor.patch version from $cargo" >&2
    return 1
  fi
  printf '%s\n' "$cargo_version"
}
