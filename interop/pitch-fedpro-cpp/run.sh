#!/usr/bin/env bash
# Runs a third-party HLA 4 Federate Protocol client (Pitch FedProClient, C++) against an RTI.
#
#   run.sh <rti-host:port> <fom-module-path> <single|pair|chat> [federate options]
#
# The third-party sources are fetched at a pinned commit and built in a cache directory outside the
# repository; nothing is installed system-wide. See README.md for the options and the output format.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE="${MICRORTI_INTEROP_CACHE:-$HOME/.cache/microrti-interop}"

# Pitch-Technologies/FedProClient, tag v2.1.1 (Apache-2.0).
REPO=https://github.com/Pitch-Technologies/FedProClient.git
COMMIT=03e549a9e63db239be1828c58886d59791976bcf
SRC="$CACHE/FedProClient"
OUT="$CACHE/cpp-build-${COMMIT:0:12}"

# Protocol Buffers for C++, the release the library's checked-in generated sources ask for (BSD-3-Clause).
PROTOBUF_VERSION=3.21.12
PROTOBUF_URL=https://github.com/protocolbuffers/protobuf/releases/download/v21.12/protobuf-cpp-$PROTOBUF_VERSION.tar.gz
PROTOBUF_SHA256=4eab9b524aa5913c6fffb20b2a8abf5ef7f95a80bc0701f3a6dbb4c607f73460
PROTOBUF="$CACHE/protobuf-$PROTOBUF_VERSION"

die() { echo "error: $*" >&2; exit 2; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
jobs_count() { getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2; }
# Runs a build command with its output in a log file; the end of the log is shown when it fails.
logged() {
  local log="$1"
  shift
  "$@" >"$log" 2>&1 || { tail -n 40 "$log" >&2; die "'$1' failed, full log in $log"; }
}

[ $# -ge 3 ] || die "usage: $0 <rti-host:port> <fom-module-path> <single|pair|chat> [options]"
[ -f "$2" ] || [[ "$2" == *://* ]] || die "FOM module '$2' not found"
for tool in git cmake curl tar; do
  command -v "$tool" >/dev/null || die "$tool not found in PATH"
done
command -v c++ >/dev/null || [ -n "${CXX:-}" ] || die "no C++ compiler (c++) found in PATH"

# 1. Sources at the pinned commit (git checks the content against the commit id).
if [ "$(git -C "$SRC" rev-parse HEAD 2>/dev/null || true)" != "$COMMIT" ]; then
  echo "fetching FedProClient $COMMIT into $SRC" >&2
  rm -rf "$SRC"
  git init --quiet "$SRC"
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$COMMIT"
  git -C "$SRC" -c advice.detachedHead=false checkout --quiet FETCH_HEAD
fi
git -C "$SRC" diff --quiet HEAD -- || die "$SRC has local modifications"
(cd "$SRC" && sha256 -c "$HERE/checksums.sha256" >/dev/null) || die "checksum mismatch in $SRC"

# 2. The protobuf runtime, as a static library in the cache. The library does not build against a
#    current protobuf: its generated sources check the version of the headers.
if [ ! -f "$PROTOBUF/install.ok" ]; then
  echo "building protobuf $PROTOBUF_VERSION into $PROTOBUF (once, about a minute)" >&2
  rm -rf "$PROTOBUF"
  mkdir -p "$PROTOBUF/src"
  curl --fail --silent --show-error --location --output "$PROTOBUF/src.tar.gz" "$PROTOBUF_URL"
  echo "$PROTOBUF_SHA256  $PROTOBUF/src.tar.gz" | sha256 -c - >/dev/null || die "checksum mismatch for $PROTOBUF_URL"
  tar -xzf "$PROTOBUF/src.tar.gz" -C "$PROTOBUF/src" --strip-components 1
  # CMAKE_POLICY_VERSION_MINIMUM: CMake 4 refuses the minimum version this release declares.
  logged "$PROTOBUF/configure.log" cmake -S "$PROTOBUF/src" -B "$PROTOBUF/build" \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_POSITION_INDEPENDENT_CODE=ON -DCMAKE_POLICY_VERSION_MINIMUM=3.5 \
    -Dprotobuf_BUILD_TESTS=OFF -Dprotobuf_BUILD_PROTOC_BINARIES=OFF -Dprotobuf_WITH_ZLIB=OFF \
    -DCMAKE_INSTALL_PREFIX="$PROTOBUF/install"
  logged "$PROTOBUF/build.log" cmake --build "$PROTOBUF/build" --parallel "$(jobs_count)"
  logged "$PROTOBUF/install.log" cmake --install "$PROTOBUF/build"
  touch "$PROTOBUF/install.ok"
fi

# 3. The client library (HLA 4 variant) and our test federate; make rebuilds only what changed.
mkdir -p "$OUT"
# The build directory lives in the cache and outlives a checkout: configure again when it was made for
# another copy of this harness.
if [ -f "$OUT/harness/CMakeCache.txt" ] \
   && ! grep -qxF "CMAKE_HOME_DIRECTORY:INTERNAL=$HERE" "$OUT/harness/CMakeCache.txt"; then
  rm -rf "$OUT/harness"
fi
if [ ! -f "$OUT/harness/CMakeCache.txt" ]; then
  echo "configuring FedProClient (C++) and the test federate in $OUT/harness" >&2
  logged "$OUT/configure.log" cmake -S "$HERE" -B "$OUT/harness" -DCMAKE_BUILD_TYPE=Release \
    -DFEDPRO_CPP="$SRC/cpp" -DCMAKE_PREFIX_PATH="$PROTOBUF/install"
fi
logged "$OUT/build.log" cmake --build "$OUT/harness" --parallel "$(jobs_count)" --target interop-federate

exec "$OUT/harness/interop-federate" "$@"
