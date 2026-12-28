#!/usr/bin/env bash
# Mixed federation: the C++ test federate (third-party client library, or MicroRTI for C++) and the `chat`
# example of this repository (microrti-client) in one federation execution, on a fresh loopback microrti server.
#
#   with_chat.sh [rust-first|cpp-first] [harness options]
#
# rust-first (default): the chat example creates the federation execution, the C++ federate joins it.
# cpp-first: the C++ federate creates it through its client library, the chat example joins.
# Each side must discover the other, read its name and receive one line from it. The exit status is 0
# when the C++ federate passed and the chat example printed what was expected.
#
# Environment: MICRORTI_BIN and MICRORTI_CHAT_BIN (default: target/debug/microrti and target/debug/chat
# of this checkout: cargo build -p microrti -p microrti-examples --bins); MICRORTI_INTEROP_CLIENT, cpp (default:
# the third-party client) or microrti-cpp (MicroRTI for C++, see run-microrti-cpp.sh).
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
BIN="${MICRORTI_BIN:-$ROOT/target/debug/microrti}"
CHAT="${MICRORTI_CHAT_BIN:-$ROOT/target/debug/chat}"
FOM="$ROOT/crates/microrti-examples/fom/Chat.xml"
RUST_SAYS="hello from the Rust federate"
CPP_SAYS="hello from the C++ federate"

order=rust-first
case "${1:-}" in
  rust-first|cpp-first) order="$1"; shift ;;
esac
case "${MICRORTI_INTEROP_CLIENT:-cpp}" in
  cpp) runner="$HERE/../run.sh" ;;
  microrti-cpp) runner="$HERE/../run-microrti-cpp.sh" ;;
  *) echo "error: unknown client '$MICRORTI_INTEROP_CLIENT' (cpp or microrti-cpp)" >&2; exit 2 ;;
esac
[ -x "$BIN" ] || { echo "error: $BIN not found (cargo build -p microrti)" >&2; exit 2; }
[ -x "$CHAT" ] || { echo "error: $CHAT not found (cargo build -p microrti-examples --bin chat)" >&2; exit 2; }

work="$(mktemp -d "${TMPDIR:-/tmp}/microrti-chat.XXXXXX")"
server_pid=""
chat_pid=""
cpp_pid=""
cleanup() {
  exec 3>&- 2>/dev/null || true
  for pid in $cpp_pid $chat_pid $server_pid; do
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  rm -rf "$work"
}
trap cleanup EXIT

# Waits until a line matching $2 is in file $1; fails after about 30 s or when process $3 is gone.
wait_for() {
  for _ in $(seq 1 300); do
    grep -q -- "$2" "$1" 2>/dev/null && return 0
    kill -0 "$3" 2>/dev/null || break
    sleep 0.1
  done
  grep -q -- "$2" "$1" 2>/dev/null
}

"$BIN" --listen tcp://127.0.0.1:0 >"$work/listen" 2>"$work/server.log" &
server_pid=$!
wait_for "$work/listen" '^listening on ' "$server_pid" || { cat "$work/server.log" >&2; exit 2; }
port="$(sed -n 's/^listening on .*:\([0-9][0-9]*\)$/\1/p' "$work/listen" | head -n 1)"
room="MixedChat-$$"

start_chat() {
  mkfifo "$work/chat.in"
  "$CHAT" --rti "tcp://127.0.0.1:$port" --federation "$room" --name rust <"$work/chat.in" >"$work/chat.out" 2>&1 &
  chat_pid=$!
  exec 3>"$work/chat.in"
}
start_cpp() {
  "$runner" "127.0.0.1:$port" "$FOM" chat --federation "$room" --name cpp --peer rust \
    --say "$CPP_SAYS" --expect "$RUST_SAYS" --wait-seconds 30 --step-timeout 60 "$@" >"$work/cpp.out" &
  cpp_pid=$!
}

if [ "$order" = rust-first ]; then
  start_chat
  wait_for "$work/chat.out" '^\* rust joined' "$chat_pid" || { cat "$work/chat.out" >&2; exit 2; }
  start_cpp "$@"
else
  start_cpp "$@"
  wait_for "$work/cpp.out" '^STEP registerObjectInstance ' "$cpp_pid" || true
  start_chat
fi

# The chat example speaks once it has seen the C++ participant, which listens by then.
if wait_for "$work/chat.out" '^\* cpp joined' "$chat_pid"; then
  echo "$RUST_SAYS" >&3
fi
status=0
wait "$cpp_pid" || status=$?
cpp_pid=""
cat "$work/cpp.out"

# The removal of the C++ participant must reach the chat example before it leaves.
wait_for "$work/chat.out" '^\* cpp left' "$chat_pid" || true
exec 3>&-
wait "$chat_pid" || status=1
chat_pid=""
sed 's/^/PEER /' "$work/chat.out"

for expected in '* cpp joined' "<cpp> $CPP_SAYS" '* cpp left'; do
  if grep -q -F -x -- "$expected" "$work/chat.out"; then
    echo "PEERCHECK OK   $expected"
  else
    echo "PEERCHECK FAIL $expected"
    status=1
  fi
done
exit "$status"
