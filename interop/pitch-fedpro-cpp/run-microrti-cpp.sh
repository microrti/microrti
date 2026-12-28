#!/usr/bin/env bash
# Runs the test federate of this harness with MicroRTI for C++ (the project's own C++ client library) in
# place of the third-party client: the same sources, built against that library alone, with the option
# --address-scheme.
#
#   run-microrti-cpp.sh <rti-host:port|embedded:> <fom-module-path> <single|pair|chat> [federate options]
#
# `embedded:` is the RTI inside the process: no server, both federates of the pair mode reach the same one.
# The library is one of
#   MICRORTI_CPP_PREFIX  an installed package or an unpacked release archive (find_package(MicroRTI));
#   MICRORTI_CPP_SOURCE  a checkout of microrti-cpp, built here: with cargo, or with the core that
#                        MICRORTI_CPP_CORE names (its static library).
# The build lives in the cache directory ($MICRORTI_INTEROP_CACHE, default ~/.cache/microrti-interop);
# MICRORTI_INTEROP_JOBS bounds its parallelism. Nothing is installed system-wide and nothing is written into
# this repository. See README.md for the options and the output format.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE="${MICRORTI_INTEROP_CACHE:-$HOME/.cache/microrti-interop}"
OUT="$CACHE/microrti-cpp"

die() { echo "error: $*" >&2; exit 2; }
jobs_count() { echo "${MICRORTI_INTEROP_JOBS:-$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 2)}"; }
# Runs a build command with its output in a log file; the end of the log is shown when it fails.
logged() {
  local log="$1"
  shift
  "$@" >"$log" 2>&1 || { tail -n 40 "$log" >&2; die "'$1' failed, full log in $log"; }
}

[ $# -ge 3 ] || die "usage: $0 <rti-host:port|embedded:> <fom-module-path> <single|pair|chat> [options]"
[ -f "$2" ] || [[ "$2" == *://* ]] || die "FOM module '$2' not found"
command -v cmake >/dev/null || die "cmake not found in PATH"
command -v c++ >/dev/null || [ -n "${CXX:-}" ] || die "no C++ compiler (c++) found in PATH"

# 1. The library: an installed package, or a checkout built with the federate.
if [ -n "${MICRORTI_CPP_PREFIX:-}" ] && [ -n "${MICRORTI_CPP_SOURCE:-}" ]; then
  die "MICRORTI_CPP_PREFIX and MICRORTI_CPP_SOURCE are both set: which library is meant?"
elif [ -n "${MICRORTI_CPP_PREFIX:-}" ]; then
  library="$(cd "$MICRORTI_CPP_PREFIX" 2>/dev/null && pwd)" ||
    die "MICRORTI_CPP_PREFIX: no directory '$MICRORTI_CPP_PREFIX'"
  arguments=("-DCMAKE_PREFIX_PATH=$library" -DCMAKE_FIND_PACKAGE_NO_PACKAGE_REGISTRY=ON)
  build="$OUT/package"
elif [ -n "${MICRORTI_CPP_SOURCE:-}" ]; then
  library="$(cd "$MICRORTI_CPP_SOURCE" 2>/dev/null && pwd)" ||
    die "MICRORTI_CPP_SOURCE: no directory '$MICRORTI_CPP_SOURCE'"
  [ -f "$library/include/RTI/RTI1516.h" ] || die "MICRORTI_CPP_SOURCE: $library is no checkout of microrti-cpp"
  core="${MICRORTI_CPP_CORE:-}"
  if [ -n "$core" ]; then
    [ -f "$core" ] || die "MICRORTI_CPP_CORE: '$core' not found"
    core="$(cd "$(dirname "$core")" && pwd)/$(basename "$core")"
  fi
  arguments=("-DMICRORTI_CPP_SOURCE=$library" "-DMICRORTI_CORE_LIBRARY=$core")
  build="$OUT/source"
else
  die "no library: set MICRORTI_CPP_PREFIX (an installed package) or MICRORTI_CPP_SOURCE (a checkout)"
fi
echo "client: MicroRTI for C++, $library" >&2

# 2. The test federate, and the library when it is a checkout; what did not change is not built again. A build
#    directory made for something else (another copy of this harness, another library) is not reused.
made_for="$(printf '%s\n' "$HERE" "${CXX:-}" "${arguments[@]}")"
if [ "$(cat "$build/made-for" 2>/dev/null || true)" != "$made_for" ]; then
  rm -rf "$build"
  mkdir -p "$build"
  logged "$build/configure.log" cmake -S "$HERE/microrti-cpp" -B "$build" -DCMAKE_BUILD_TYPE=Release \
    "${arguments[@]}"
  printf '%s\n' "$made_for" >"$build/made-for"
fi
logged "$build/build.log" cmake --build "$build" --parallel "$(jobs_count)" --target interop-federate

exec "$build/interop-federate" "$@" --address-scheme
