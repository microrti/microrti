#!/usr/bin/env bash
# One run of the interoperability workflow (.github/workflows/interop.yml), the same on a workstation:
# a fresh loopback microrti server, one client, the scenario with every option group that client has,
# stopping at the first failed step. The clients: java and cpp, the two third-party ones; microrti-java,
# MicroRTI for Java (org.microrti:microrti) running the scenario of the java one.
#
#   interop/ci.sh <java|microrti-java|cpp> <tcp|ws|tls|wss|tls-auth|wss-auth> <single|pair> [more options]
#
# tls-auth and wss-auth (microrti-java only): TLS with a certificate made for the run (openssl), which the
# client gets as its trust anchor; the run fails unless every connect reports that setting applied.
# The server must be built first (cargo build -p microrti); the environment of the harness's
# tools/with_server.sh applies (MICRORTI_BIN, MICRORTI_SERVER_ARGS, MICRORTI_INTEROP_CACHE, ...), and for
# microrti-java that of run-microrti-java.sh (MICRORTI_JAVA_JAR, or MICRORTI_JAVA_VERSION: default latest).
# The output of the harness (standard output and error) and the server log are kept in the directory
# $MICRORTI_INTEROP_LOGS (default: microrti-interop-logs in the temporary directory), as
# <client>-<transport>-<mode>.out and .server.log. Under GitHub Actions the RESULT line goes to the job
# summary and a failure becomes an error annotation. The exit status is the one of the harness.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() {
  echo "usage: $0 <java|microrti-java|cpp> <tcp|ws|tls|wss|tls-auth|wss-auth> <single|pair> [harness options]" >&2
  exit 2
}
[ $# -ge 3 ] || usage
client="$1"
transport="$2"
mode="$3"
shift 3

# The option groups of each harness (see its README); the step counts are those of a passing run.
case "$client/$mode" in
  java/single | microrti-java/single)
    harness=pitch-fedpro
    groups=(--time --sync --mom --mom-ext --save) # 99 steps
    ;;
  java/pair | microrti-java/pair)
    harness=pitch-fedpro
    groups=(--time --sync --mom --mom-ext --objects --ownership --ddm --save --burst 100) # 247 steps
    ;;
  cpp/single) harness=pitch-fedpro-cpp; groups=(--time --sync --mom) ;; # 37 steps
  cpp/pair) harness=pitch-fedpro-cpp; groups=(--time --sync --ownership --mom) ;; # 72 steps
  *) usage ;;
esac
case "$transport" in
  tcp | ws | tls | wss) listen="$transport" ;;
  tls-auth | wss-auth) listen="${transport%-auth}" ;;
  *) usage ;;
esac
if [ "$client" = cpp ] && [ "$transport" != tcp ]; then
  echo "error: the C++ client implements plain TCP only" >&2
  exit 2
fi
if [ "$listen" != "$transport" ] && [ "$client" != microrti-java ]; then
  echo "error: $transport (a trust anchor given to the client) is made for microrti-java only" >&2
  exit 2
fi
export MICRORTI_INTEROP_CLIENT="$client"

logs="${MICRORTI_INTEROP_LOGS:-${TMPDIR:-/tmp}/microrti-interop-logs}"
mkdir -p "$logs"
name="$client-$transport-$mode"
out="$logs/$name.out"
echo "interop: $name, output in $out, server log in $logs/$name.server.log" >&2

# The certificate of a -auth run: for 127.0.0.1, not a certificate authority, valid for two days.
if [ "$listen" != "$transport" ]; then
  command -v openssl >/dev/null || { echo "error: openssl not found in PATH (needed by $transport)" >&2; exit 2; }
  tls="$(mktemp -d "${TMPDIR:-/tmp}/microrti-interop-tls.XXXXXX")"
  trap 'rm -rf "$tls"' EXIT
  printf '%s\n' '[req]' 'distinguished_name = dn' 'x509_extensions = ext' 'prompt = no' '[dn]' 'CN = 127.0.0.1' \
    '[ext]' 'subjectAltName = IP:127.0.0.1' 'basicConstraints = critical, CA:FALSE' \
    'keyUsage = critical, digitalSignature, keyEncipherment' 'extendedKeyUsage = serverAuth' >"$tls/req.cnf"
  openssl req -x509 -new -newkey rsa:2048 -nodes -days 2 -config "$tls/req.cnf" \
    -keyout "$tls/key.pem" -out "$tls/cert.pem" 2>"$tls/openssl.log" ||
    { cat "$tls/openssl.log" >&2; echo "error: openssl could not make the certificate" >&2; exit 2; }
  export MICRORTI_TLS_CERT="$tls/cert.pem" MICRORTI_TLS_KEY="$tls/key.pem"
fi

status=0
MICRORTI_SERVER_LOG="$logs/$name.server.log" \
  "$HERE/$harness/tools/with_server.sh" "$listen" "$mode" --strict "${groups[@]}" "$@" 2>&1 |
  tee "$out" || status=$?

# A -auth run proves something only if the client used the trust anchor: each connect must say so.
if [ "$listen" != "$transport" ] && [ "$status" = 0 ]; then
  connects="$(grep -c -E '^INFO ([AB]\.)?connect ' "$out" || true)"
  anchored="$(grep -E '^INFO ([AB]\.)?connect ' "$out" |
    grep -c -E 'additionalSettingsResultCode=SETTINGS_APPLIED .*TLS_TRUST_ANCHORS' || true)"
  if [ "$connects" = 0 ] || [ "$anchored" != "$connects" ]; then
    echo "STEP ci.trustAnchor FAIL the trust anchor was applied at $anchored connect(s) of $connects" | tee -a "$out"
    status=1
  fi
fi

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
