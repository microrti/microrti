#!/usr/bin/env bash
# Starts a fresh microrti server on a loopback port chosen by the system, runs the harness against it
# and stops the server, whatever the outcome.
#
#   with_server.sh <tcp|ws|tls|wss> <single|pair> [harness options]
#
# Environment: MICRORTI_BIN (default: target/debug/microrti of this checkout), MICRORTI_FOM (default:
# fom/RestaurantFOMmodule-2025.xml), MICRORTI_SERVER_LOG (default: a temporary file, removed at the end),
# MICRORTI_SERVER_ARGS (extra server options), MICRORTI_PROXY_CUT (seconds: route the run through
# tools/flaky_proxy.py, which cuts the TCP connections once after that long; tcp only).
# MICRORTI_INTEROP_CLIENT: the client library, java (default: the third-party client, run.sh) or
# microrti-java (MicroRTI for Java, run-microrti-java.sh, which reads MICRORTI_JAVA_JAR or
# MICRORTI_JAVA_VERSION). MICRORTI_TLS_CERT and MICRORTI_TLS_KEY: PEM files, the certificate chain and the
# private key of the tls or wss listener instead of a self-signed certificate made at start; MicroRTI for
# Java then takes the chain as its trust anchors (TLS_TRUST_ANCHORS) and authenticates the server.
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
client="${MICRORTI_INTEROP_CLIENT:-java}"
case "$client" in
  java) runner="$HERE/../run.sh" ;;
  microrti-java) runner="$HERE/../run-microrti-java.sh" ;;
  *) echo "error: unknown client '$client' (java or microrti-java)" >&2; exit 2 ;;
esac
tls_args=(--tls-self-signed)
if [ -n "${MICRORTI_TLS_CERT:-}${MICRORTI_TLS_KEY:-}" ]; then
  [ -f "${MICRORTI_TLS_CERT:-}" ] && [ -f "${MICRORTI_TLS_KEY:-}" ] ||
    { echo "error: MICRORTI_TLS_CERT and MICRORTI_TLS_KEY must both name a file" >&2; exit 2; }
  tls_args=(--tls-cert "$MICRORTI_TLS_CERT" --tls-key "$MICRORTI_TLS_KEY")
fi

# The third-party client takes the transport from a setting of its own; for TLS it is told to encrypt
# without validating the certificate (12.13.5.1 a). MicroRTI for Java takes the transport from the scheme
# of the address (--address-scheme, added by its runner); without trust anchors it encrypts without
# validating too.
server_args=(--listen "$transport://127.0.0.1:0")
client_args=()
case "$transport" in
  tcp) ;;
  ws) client_args+=(--protocol websocket) ;;
  tls) server_args+=("${tls_args[@]}"); client_args+=(--protocol tls) ;;
  wss) server_args+=("${tls_args[@]}"); client_args+=(--protocol websocketsecure) ;;
  *) echo "error: unknown transport '$transport'" >&2; exit 2 ;;
esac
case "$client/$transport" in
  java/tls | java/wss) client_args+=(--settings FedPro.tls.mode=ENCRYPTED) ;;
  microrti-java/tls | microrti-java/wss)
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
proxy_pid=""
cleanup() {
  for pid in $proxy_pid $server_pid; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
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

if [ -n "${MICRORTI_PROXY_CUT:-}" ]; then
  [ "$transport" = tcp ] || { echo "error: the proxy relays plain TCP only" >&2; exit 2; }
  proxy_port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
  python3 "$HERE/flaky_proxy.py" "$proxy_port" "127.0.0.1:$port" "$MICRORTI_PROXY_CUT" &
  proxy_pid=$!
  sleep 0.3
  port="$proxy_port"
fi

status=0
"$runner" "127.0.0.1:$port" "$FOM" "$mode" ${client_args[@]+"${client_args[@]}"} "$@" || status=$?
exit "$status"
