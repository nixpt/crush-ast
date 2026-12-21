#!/usr/bin/env bash
# Install the pinned pheobe release to /opt/pheobe/pheobe, root-owned, mode 0555.
#   install-pheobe.sh <version> <sha256-of-the-tarball>
# The tarball is checked against the pin in this repo AND against the release's SHA256SUMS.
# No cache is used: a cache hit would skip verification (and the model, running as pheobe-run,
# cannot write /opt/pheobe).
set -euo pipefail
VER="${1:?version}"; PIN="${2:?sha256}"
[[ "$VER" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$PIN" =~ ^[0-9a-f]{64}$ ]] || { echo "bad version or sha256" >&2; exit 2; }
NAME="pheobe-$VER-x86_64-unknown-linux-gnu"
BASE="${PHEOBE_RELEASE_BASE:-https://github.com/nixpt/pheobe/releases/download/v$VER}"
W="$(mktemp -d)"; trap 'rm -rf "$W"' EXIT
curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o "$W/$NAME.tar.gz" "$BASE/$NAME.tar.gz"
curl --fail --silent --show-error --location --retry 3 --proto '=https' --tlsv1.2 -o "$W/SHA256SUMS" "$BASE/SHA256SUMS"
got="$(sha256sum "$W/$NAME.tar.gz" | cut -d' ' -f1)"
[ "$got" = "$PIN" ] || { echo "::error::tarball sha256 $got does not match the pin $PIN" >&2; exit 1; }
grep -E "^$PIN  (\*)?$NAME.tar.gz\$" "$W/SHA256SUMS" > /dev/null || { echo "::error::pin is not in the release SHA256SUMS" >&2; exit 1; }
tar -xzf "$W/$NAME.tar.gz" -C "$W" "$NAME/pheobe"
sudo install -d -m 0755 -o root -g root /opt/pheobe
sudo install -m 0555 -o root -g root "$W/$NAME/pheobe" /opt/pheobe/pheobe
echo "install-pheobe: pheobe $VER ($PIN) -> /opt/pheobe/pheobe" >&2
