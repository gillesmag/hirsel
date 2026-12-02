#!/bin/bash
# QUIC Interop Runner (qns) server entrypoint for Hirsel Edge Front HTTP/3 (runner.serve_edge_h3,
# 1189b64c) and QUIC HTTP/0.9 (`hq-interop`).
# Per the qns specification, unsupported test cases MUST exit with status 127.
set -e

case_supported() {
  local role="$1"
  local tc="$2"
  case "$tc" in
    handshake|transfer|multiplexing|retry|http3)
      [ "$role" = server ] && return 0
      return 127
      ;;
    # TLS 1.3 session tickets (resumption) and 0-RTT early data await QUIC P2/4234.
    resumption|zerortt)
      return 127
      ;;
    *)
      return 127
      ;;
  esac
}

# Host-side dry-run contract check used by tools/tests/qns_gate.py without /setup.sh.
if [ "${1:-}" = "--check-case" ]; then
  role="${2:-server}"
  tc="${3:-}"
  case_supported "$role" "$tc"
  exit $?
fi

/setup.sh

case_supported "${ROLE:-server}" "${TESTCASE:-}" || exit $?

mkdir -p /hq /logs
# Convert the runner's PEM chain (leaf first) and private key into DER for Hirsel.
awk '/BEGIN CERTIFICATE/ { n++ } { print > ("/hq/c" n ".pem") }' /certs/cert.pem
count=$(ls /hq/c*.pem | wc -l)
for i in $(seq 1 "$count"); do
  openssl x509 -in "/hq/c$i.pem" -outform DER -out "/hq/cert-$((i - 1)).der"
done
openssl pkcs8 -topk8 -nocrypt -in /certs/priv.key -outform DER -out /hq/key.der

status=0
if [ "$TESTCASE" = "http3" ]; then
  /endpoint-h3 server "$count" > /logs/server.log 2>&1 || status=$?
else
  /endpoint-hq server "$TESTCASE" "$count" > /logs/server.log 2>&1 || status=$?
fi
[ "$status" = 0 ] || exit 1
