#!/usr/bin/env bash
# One run of the interoperability workflow (.github/workflows/interop.yml), the same on a workstation:
# a fresh loopback microrti server, one of the two third-party clients, the scenario with every option
# group that client has, stopping at the first failed step.
#
#   interop/ci.sh <java|cpp> <tcp|ws|tls|wss> <single|pair> [more harness options]
#
# The server must be built first (cargo build -p microrti); the environment of the harness's
# tools/with_server.sh applies (MICRORTI_BIN, MICRORTI_SERVER_ARGS, MICRORTI_INTEROP_CACHE, ...).
# The output of the harness (standard output and error) and the server log are kept in the directory
# $MICRORTI_INTEROP_LOGS (default: microrti-interop-logs in the temporary directory), as
# <client>-<transport>-<mode>.out and .server.log. Under GitHub Actions the RESULT line goes to the job
# summary and a failure becomes an error annotation. The exit status is the one of the harness.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() { echo "usage: $0 <java|cpp> <tcp|ws|tls|wss> <single|pair> [harness options]" >&2; exit 2; }
[ $# -ge 3 ] || usage
client="$1"
transport="$2"
mode="$3"
shift 3

# The option groups of each harness (see its README); the step counts are those of a passing run.
case "$client/$mode" in
  java/single) harness=pitch-fedpro; groups=(--time --sync --mom --mom-ext --save) ;; # 99 steps
  java/pair)
    harness=pitch-fedpro
    groups=(--time --sync --mom --mom-ext --objects --ownership --ddm --save --burst 100) # 247 steps
    ;;
  cpp/single) harness=pitch-fedpro-cpp; groups=(--time --sync --mom) ;; # 37 steps
  cpp/pair) harness=pitch-fedpro-cpp; groups=(--time --sync --ownership --mom) ;; # 72 steps
  *) usage ;;
esac
case "$transport" in
  tcp | ws | tls | wss) ;;
  *) usage ;;
esac
if [ "$client" = cpp ] && [ "$transport" != tcp ]; then
  echo "error: the C++ client implements plain TCP only" >&2
  exit 2
fi

logs="${MICRORTI_INTEROP_LOGS:-${TMPDIR:-/tmp}/microrti-interop-logs}"
mkdir -p "$logs"
name="$client-$transport-$mode"
out="$logs/$name.out"
echo "interop: $name, output in $out, server log in $logs/$name.server.log" >&2

status=0
MICRORTI_SERVER_LOG="$logs/$name.server.log" \
  "$HERE/$harness/tools/with_server.sh" "$transport" "$mode" --strict "${groups[@]}" "$@" 2>&1 |
  tee "$out" || status=$?

result="$(grep '^RESULT ' "$out" | tail -n 1 || true)"
[ -n "$result" ] || result="no RESULT line"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "- \`$name\`: \`$result\`, exit status $status" >>"$GITHUB_STEP_SUMMARY"
fi
if [ "$status" != 0 ] && [ "${GITHUB_ACTIONS:-}" = true ]; then
  # The first failed step says the most; without one (set-up error), the last line of the output.
  detail="$(grep -m 1 '^STEP .* FAIL' "$out" || tail -n 1 "$out" || true)"
  detail="${detail//'%'/%25}"
  echo "::error title=interop $name::exit status $status: $detail"
fi
exit "$status"
