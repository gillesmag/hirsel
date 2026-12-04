# Hirsel QUIC + HTTP/3 server image for the QUIC Interop Runner (E-qns).
# tools/tests/qns_gate.py stages this file with:
#   - endpoint-h3: live runner.serve_edge_h3 (1189b64c) serving the `http3` case
#   - endpoint-hq: QUIC HTTP/0.9 (`hq-interop`) server for handshake/transfer/multiplexing/retry
#   - run_endpoint.sh: qns contract dispatcher
FROM martenseemann/quic-network-simulator-endpoint@sha256:78d81987a522d543e0781f89c46954a6427588f891b52456f744391ac2b9909b AS http3
RUN apt-get update && apt-get install -y --no-install-recommends openssl && rm -rf /var/lib/apt/lists/*
COPY endpoint-h3 /endpoint-h3
COPY run_endpoint.sh /run_endpoint.sh
RUN chmod +x /run_endpoint.sh /endpoint-h3 && mkdir -p /hq && chmod 1777 /hq
ENTRYPOINT ["/run_endpoint.sh"]

FROM http3 AS full
COPY endpoint-hq /endpoint-hq
RUN chmod +x /endpoint-hq
