#!/usr/bin/env bash
# Runs the test federate of this harness with MicroRTI for Java (org.microrti:microrti, the project's own
# Java client library) in place of the third-party client: the same sources, compiled against that jar
# alone (the standard HLA 4 Java API is in it), with the option --address-scheme.
#
#   run-microrti-java.sh <rti-host:port> <fom-module-path> <single|pair> [federate options]
#
# The jar is $MICRORTI_JAVA_JAR when set, otherwise org.microrti:microrti from Maven Central at version
# $MICRORTI_JAVA_VERSION (default: latest, the newest release), fetched once into the cache directory
# ($MICRORTI_INTEROP_CACHE, default ~/.cache/microrti-interop) and checked on every run against the SHA-256
# that Maven Central publishes with it. Nothing is installed system-wide and nothing is written into the
# repository. See README.md for the options and the output format.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE="${MICRORTI_INTEROP_CACHE:-$HOME/.cache/microrti-interop}"
CENTRAL=https://repo1.maven.org/maven2/org/microrti/microrti
OUT="$CACHE/microrti-java"

die() { echo "error: $*" >&2; exit 2; }
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1; }
fetch() { curl --proto '=https' --tlsv1.2 --silent --show-error --fail --location --retry 3 "$@"; }

[ $# -ge 3 ] || die "usage: $0 <rti-host:port> <fom-module-path> <single|pair> [options]"
[ -f "$2" ] || [[ "$2" == *://* ]] || die "FOM module '$2' not found"
for tool in java javac; do
  command -v "$tool" >/dev/null || die "$tool not found in PATH"
done

# 1. The jar: the one given, or a release from Maven Central.
if [ -n "${MICRORTI_JAVA_JAR:-}" ]; then
  JAR="$MICRORTI_JAVA_JAR"
  [ -f "$JAR" ] || die "MICRORTI_JAVA_JAR: '$JAR' not found"
else
  command -v curl >/dev/null || die "curl not found in PATH"
  version="${MICRORTI_JAVA_VERSION:-latest}"
  if [ "$version" = latest ]; then
    version="$(fetch "$CENTRAL/maven-metadata.xml" | sed -n 's:.*<release>\(.*\)</release>.*:\1:p' | head -n 1)" ||
      die "cannot read $CENTRAL/maven-metadata.xml"
  fi
  [[ "$version" =~ ^[0-9A-Za-z][0-9A-Za-z.-]*$ ]] || die "'$version' is not a version of org.microrti:microrti"
  JAR="$OUT/microrti-$version.jar"
  if [ ! -f "$JAR" ] || [ ! -f "$JAR.sha256" ]; then
    echo "fetching org.microrti:microrti:$version into $OUT" >&2
    mkdir -p "$OUT"
    rm -f "$JAR" "$JAR.sha256"
    fetch "$CENTRAL/$version/microrti-$version.jar.sha256" | cut -c 1-64 >"$JAR.sha256.part" ||
      { rm -f "$JAR.sha256.part"; die "no SHA-256 for org.microrti:microrti:$version on Maven Central"; }
    fetch --output "$JAR.part" "$CENTRAL/$version/microrti-$version.jar" ||
      { rm -f "$JAR.part" "$JAR.sha256.part"; die "cannot fetch org.microrti:microrti:$version from Maven Central"; }
    mv "$JAR.sha256.part" "$JAR.sha256"
    mv "$JAR.part" "$JAR"
  fi
  expected="$(cat "$JAR.sha256")"
  [[ "$expected" =~ ^[0-9a-f]{64}$ ]] || die "$JAR.sha256 holds no SHA-256"
  [ "$(sha256 "$JAR")" = "$expected" ] || die "checksum mismatch for $JAR (remove it to fetch it again)"
fi
echo "client: MicroRTI for Java, $JAR" >&2

# 2. Our test federate against the jar alone (small: compiled on every run).
rm -rf "$OUT/federate"
mkdir -p "$OUT/federate"
javac --release 11 -Xlint:all -Werror -encoding UTF-8 -cp "$JAR" -d "$OUT/federate" \
  "$HERE"/src/microrti/interop/*.java

exec java -cp "$OUT/federate:$JAR" microrti.interop.Main "$@" --address-scheme
