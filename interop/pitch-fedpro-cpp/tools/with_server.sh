#!/usr/bin/env bash
# Starts a fresh microrti server on a loopback port chosen by the system, runs the harness against it
# and stops the server, whatever the outcome.
#
#   with_server.sh <tcp|ws|tls|wss> <single|pair> [harness options]
#
# Environment: MICRORTI_BIN (default: target/debug/microrti of this checkout), MICRORTI_FOM (default:
# fom/RestaurantFOMmodule-2025.xml), MICRORTI_SERVER_LOG (default: a temporary file, removed at the end),
# MICRORTI_SERVER_ARGS (extra server options).
# MICRORTI_INTEROP_CLIENT: the client library, cpp (default: the third-party client, run.sh) or microrti-cpp
# (MicroRTI for C++, run-microrti-cpp.sh, which reads MICRORTI_CPP_PREFIX or MICRORTI_CPP_SOURCE).
# MICRORTI_TLS_CERT and MICRORTI_TLS_KEY: PEM files, the certificate chain and the private key of the tls or
# wss listener instead of a self-signed certificate made at start; MicroRTI for C++ then takes the chain as its
# trust anchors (TLS_TRUST_ANCHORS) and authenticates the server.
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
client="${MICRORTI_INTEROP_CLIENT:-cpp}"
case "$client" in
  cpp) runner="$HERE/../run.sh" ;;
  microrti-cpp) runner="$HERE/../run-microrti-cpp.sh" ;;
  *) echo "error: unknown client '$client' (cpp or microrti-cpp)" >&2; exit 2 ;;
esac
tls_args=(--tls-self-signed)
if [ -n "${MICRORTI_TLS_CERT:-}${MICRORTI_TLS_KEY:-}" ]; then
  [ -f "${MICRORTI_TLS_CERT:-}" ] && [ -f "${MICRORTI_TLS_KEY:-}" ] ||
    { echo "error: MICRORTI_TLS_CERT and MICRORTI_TLS_KEY must both name a file" >&2; exit 2; }
  tls_args=(--tls-cert "$MICRORTI_TLS_CERT" --tls-key "$MICRORTI_TLS_KEY")
fi

server_args=(--listen "$transport://127.0.0.1:0")
client_args=()
protocol=tcp
case "$transport" in
  tcp) ;;
  ws) protocol=websocket ;;
  tls) server_args+=("${tls_args[@]}"); protocol=tls ;;
  wss) server_args+=("${tls_args[@]}"); protocol=websocketsecure ;;
  *) echo "error: unknown transport '$transport'" >&2; exit 2 ;;
esac
# MicroRTI for C++ takes the transport from the scheme of the address (--address-scheme, added by its runner);
# without trust anchors its TLS encrypts without validating the certificate (12.13.5.1 a).
case "$client/$transport" in
  microrti-cpp/tls | microrti-cpp/wss)
    [ -z "${MICRORTI_TLS_CERT:-}" ] || client_args+=(--settings "TLS_TRUST_ANCHORS=$MICRORTI_TLS_CERT")
    ;;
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
"$runner" "127.0.0.1:$port" "$FOM" "$mode" --protocol "$protocol" ${client_args[@]+"${client_args[@]}"} "$@" ||
  status=$?
exit "$status"
