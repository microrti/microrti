#!/usr/bin/env bash
# Runs a third-party HLA 4 Federate Protocol client (Pitch FedProClient, Java) against an RTI.
#
#   run.sh <rti-host:port> <fom-module-path> <single|pair> [federate options]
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
OUT="$CACHE/build-${COMMIT:0:12}"
LIB="$SRC/java/lib"
JARS="$LIB/protobuf-java-4.29.1.jar:$LIB/Java-WebSocket-1.6.0.jar:$LIB/jcip-annotations-1.0.jar"
JARS="$JARS:$LIB/slf4j-api-2.0.17.jar:$LIB/slf4j-nop-2.0.17.jar"

die() { echo "error: $*" >&2; exit 2; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

[ $# -ge 3 ] || die "usage: $0 <rti-host:port> <fom-module-path> <single|pair> [options]"
[ -f "$2" ] || [[ "$2" == *://* ]] || die "FOM module '$2' not found"
for tool in git java javac; do
  command -v "$tool" >/dev/null || die "$tool not found in PATH"
done

# 1. Sources at the pinned commit (git checks the content against the commit id), then the bundled jars.
if [ "$(git -C "$SRC" rev-parse HEAD 2>/dev/null || true)" != "$COMMIT" ]; then
  echo "fetching FedProClient $COMMIT into $SRC" >&2
  rm -rf "$SRC"
  git init --quiet "$SRC"
  git -C "$SRC" fetch --quiet --depth 1 "$REPO" "$COMMIT"
  git -C "$SRC" -c advice.detachedHead=false checkout --quiet FETCH_HEAD
fi
git -C "$SRC" diff --quiet HEAD -- || die "$SRC has local modifications"
(cd "$SRC" && sha256 -c "$HERE/checksums.sha256" >/dev/null) || die "checksum mismatch in $SRC"

# 2. The client library with the standard HLA 4 Java API and the generated protobuf classes it ships.
#    Plain javac is enough: the project's own build wants Gradle 9 on JDK 17, the sources only Java 11.
if [ ! -f "$OUT/fedpro.ok" ]; then
  echo "compiling FedProClient into $OUT/fedpro" >&2
  rm -rf "$OUT/fedpro"
  mkdir -p "$OUT/fedpro"
  (cd "$SRC/java" &&
    find api/HLA1516-2025/src protobuf/src/java session/src client_common/src client/src client/gensrc \
      -name '*.java' | sort > "$OUT/fedpro-sources.txt" &&
    javac --release 11 -nowarn -Xlint:none -proc:none -parameters -encoding UTF-8 \
      -cp "$JARS" -d "$OUT/fedpro" @"$OUT/fedpro-sources.txt")
  cp -R "$SRC/java/client/resources/META-INF" "$OUT/fedpro/"
  touch "$OUT/fedpro.ok"
fi

# 3. Our test federate (small: compiled on every run).
rm -rf "$OUT/federate"
mkdir -p "$OUT/federate"
javac --release 11 -Xlint:all -Werror -encoding UTF-8 -cp "$OUT/fedpro:$JARS" -d "$OUT/federate" \
  "$HERE"/src/microrti/interop/*.java

exec java -cp "$OUT/federate:$OUT/fedpro:$JARS" microrti.interop.Main "$@"
