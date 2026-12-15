#!/bin/bash
# Signs dist/SHA256SUMS with minisign when SWARM_MINISIGN_SECRET is set.
# The secret is the whole secret-key file from `minisign -G -W`.
# The public key in packaging/update/minisign.pub must be that key's.
# With the secret unset, the release is published with the hash list
# only, and this script says so. See docs/RELEASING.md.
set -euo pipefail

cd "$(dirname "$0")/../.."
pub=packaging/update/minisign.pub
sums=dist/SHA256SUMS

if [[ ! -f $sums ]]; then
  echo "::error::dist/SHA256SUMS is missing"
  exit 1
fi

if [[ -z ${SWARM_MINISIGN_SECRET:-} ]]; then
  echo "::warning::SWARM_MINISIGN_SECRET is not set. SHA256SUMS is not signed. Updates check the hash only until the public key is a real one and this secret is set. See docs/RELEASING.md."
  exit 0
fi

if ! grep -q '^[A-Za-z0-9+/=]\{40,\}$' "$pub"; then
  echo "::error::SWARM_MINISIGN_SECRET is set, but packaging/update/minisign.pub is still a placeholder. Generate a key, commit the public key, and run the release again. See docs/RELEASING.md."
  exit 1
fi

key=$(mktemp)
trap 'rm -f "$key"' EXIT
printf '%s\n' "$SWARM_MINISIGN_SECRET" > "$key"
chmod 600 "$key"

if ! command -v minisign >/dev/null 2>&1; then
  archive=$(mktemp)
  curl -fsSL -o "$archive" https://github.com/jedisct1/minisign/releases/download/0.12/minisign-0.12-linux.tar.gz
  tar -xzf "$archive" -C /tmp
  found=$(find /tmp -type f -name minisign -perm -111 | head -n 1)
  if [[ -z $found ]]; then
    echo "::error::could not find the minisign binary in the 0.12 linux archive"
    exit 1
  fi
  install -m 755 "$found" /tmp/minisign-bin
  export PATH="/tmp:${PATH}"
  mv /tmp/minisign-bin /tmp/minisign
fi

minisign -S -s "$key" -m "$sums" -x "${sums}.minisig" -t "swarm update ${GITHUB_REF_NAME:-local}"
minisign -Vm "$sums" -x "${sums}.minisig" -p "$pub"
echo "SHA256SUMS.minisig verifies with packaging/update/minisign.pub"
