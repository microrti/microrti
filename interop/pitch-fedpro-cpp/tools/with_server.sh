#!/usr/bin/env bash
# Starts a fresh microrti server on a loopback port chosen by the system, runs the harness against it
# and stops the server, whatever the outcome.
#
#   with_server.sh <tcp|ws|tls|wss> <single|pair> [harness options]
#
# Environment: MICRORTI_BIN (default: target/debug/microrti of this checkout), MICRORTI_FOM (default:
# fom/RestaurantFOMmodule-2025.xml), MICRORTI_SERVER_LOG (default: a temporary file, removed at the end),
# MICRORTI_SERVER_ARGS (extra server options).
# The exit status is the one of the harness.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
BIN="${MICRORTI_BIN:-$ROOT/target/debug/microrti}"
FOM="${MICRORTI_FOM:-$ROOT/fom/RestaurantFOMmodule-2025.xml}"

[ $# -ge 2 ] || { echo "usage: $0 <tcp|ws|tls|wss> <single|pair> [options]" >&2; exit 2; }
transport="$1"
mode="$2"
shift 2
[ -x "$BIN" ] || { echo "error: $BIN not found (cargo build -p microrti)" >&2; exit 2; }

server_args=(--listen "$transport://127.0.0.1:0")
protocol=tcp
case "$transport" in
  tcp) ;;
  ws) protocol=websocket ;;
  tls) server_args+=(--tls-self-signed); protocol=tls ;;
  wss) server_args+=(--tls-self-signed); protocol=websocketsecure ;;
  *) echo "error: unknown transport '$transport'" >&2; exit 2 ;;
esac

keep_log=1
log="${MICRORTI_SERVER_LOG:-}"
if [ -z "$log" ]; then
  log="$(mktemp "${TMPDIR:-/tmp}/microrti.XXXXXX")"
  keep_log=0
fi
out="$(mktemp "${TMPDIR:-/tmp}/microrti-listen.XXXXXX")"
server_pid=""
cleanup() {
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
  fi
  rm -f "$out"
  [ "$keep_log" = 1 ] || rm -f "$log"
}
trap cleanup EXIT

# shellcheck disable=SC2086
"$BIN" "${server_args[@]}" ${MICRORTI_SERVER_ARGS:-} >"$out" 2>"$log" &
server_pid=$!
port=""
for _ in $(seq 1 100); do
  port="$(sed -n 's/^listening on .*:\([0-9][0-9]*\)$/\1/p' "$out" | head -n 1)"
  [ -n "$port" ] && break
  kill -0 "$server_pid" 2>/dev/null || { cat "$log" >&2; echo "error: the server stopped" >&2; exit 2; }
  sleep 0.1
done
[ -n "$port" ] || { echo "error: the server did not report its port" >&2; exit 2; }

status=0
"$HERE/../run.sh" "127.0.0.1:$port" "$FOM" "$mode" --protocol "$protocol" "$@" || status=$?
exit "$status"
