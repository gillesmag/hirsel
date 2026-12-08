# TLS client, server and secrets

[API overview](../API.md). [TLS and secrets specification](../../../docs/spec/tls.md).

Connect a numeric address with `host.connect`, then pass the owned socket, its
verification name, a trust policy and the ordered ALPN offer to `tls.connect`.
The handshake consumes the socket and returns the read and write halves,
the selected zero-based ALPN index if there is one, and the SHA-256 digest
of the peer's leaf certificate in four big-endian words. Use `System` for
the system roots or `Roots(pem)` for an exact PEM bundle. The Net grant must
cover the verification name, port and trust policy.

To present a client certificate, call `tls.connect_presenting(n, s, name, trust,
chain, key, alpn, until)` with the chain as DER certificates, leaf first, and a
`Secret` granted `mtls_client_id(<patterns>)` whose patterns cover `name`, else
`Denied`. The key takes the kinds `tls.accept` takes and must match the leaf,
else `Tls(Key)`. Only TLS 1.3 is offered, with no session tickets. A server that
asks for no certificate gives `Tls(Unrequested)`. Success means the certificate
was sent; a server that refuses it fails your first receive with
`Tls(Protocol(alert))`.

Use ordinary `host.recv_bounded` and `host.send_pair` on the returned halves.
A receive of zero bytes means the peer closed TLS cleanly. Transport EOF
without a TLS close notification gives `Tls(Truncated)`.

`tls.send_secret(w, wire, secrets, marks, until)` writes one message: the
public `wire` bytes with insertions that `marks` places, in groups of four
words `[at, kind, a, b]`. Kind 0 inserts `secrets[a]`, kind 1 inserts it
form-urlencoded, and kinds 2 and 3 insert the decimal or hexadecimal length of
the message bytes made from `wire[a..b]`, so a `Content-Length` can count a
secret. Kind 4 inserts padded standard base64 of `b` consecutive secrets starting at
index `a` as one run (`b >= 1`). Kind 5 inserts the JSON-escaped contents of
`secrets[a]` between quotes supplied in `wire` (`b = 0`). Lengths include the
encoded bytes. [TLS-5](../../../docs/spec/tls.md#tls-5-secrets).

Malformed marks raise `Bounds`. Every secret must cover the stream's verified name.
A plain TCP half or a name outside any secret's patterns gives `Denied` before sending any bytes.
Failure after a partial commit spends the write half. Later sends on it give
`Reset`.

To serve TLS on a socket from `host.accept`, call `tls.hello(s, until)`. It reads
the ClientHello and returns a `Hello`; `tls.server_name(h)` is the client's SNI,
lowercased without a trailing dot, or empty when the client sent none or sent an
IP literal. `tls.alpn_offers(h)` is the client's ALPN offers as bytes, in its
order, empty when it sent none; reading them changes nothing about the
handshake. Then call `tls.accept(h, chain, key, alpn, until)` with the chain as
DER certificates, leaf first, and a `Secret` granted `tls_serve`. It returns the
halves and the zero-based index into your `alpn` list that the server's
preference chose, if any. Dropping the `Hello` declines the connection with the
`unrecognized_name` alert. Only TLS 1.3 is served, with no session tickets.
The key never leaves the provider: it must be a P-256, Ed25519 or 2048 to 4096
bit RSA PKCS#8 key matching the leaf, else `Tls(Key)`; a chain that is empty,
longer than 8 entries, malformed, or over a 65,535-byte Certificate message
gives `Tls(Chain)`. A server half has no verified name, so `send_secret` and
SCRAM on it give `Denied` ([server handshake](../../../docs/spec/tls.md#tls-9-server-handshake)).
To require a client certificate, call `tls.accept_verified(n, h, chain, key,
roots, identity, alpn, until)` with PEM `roots` and a `Net` granted a `TlsClient`
rule for the listener's port and those roots. Use `SingleSan` for a leaf with
exactly one concrete DNS or IP SAN, or `Expected(name)` to require one matching
SAN on a leaf that may carry multiple names. The same rule must cover that name.
`tls.verified_name(w)` returns the bound name and `send_secret` checks its
patterns against that name. A client that offers no certificate gets
`Tls(Certificate(Absent))`.

The launcher can grant a `Secret` from the environment or a file. Use
`secret.seal` to transfer owned bytes into secret storage. If sealing refuses, its
`Error((reason, bytes))` gives back the original bytes. Use `secret.narrow`
to restrict the permitted names. `secret.render` always returns `[secret]`.
A grant or seal whose `to` text enables cryptographic uses also lets the secret key
HMAC-SHA256, SHA384 and SHA512 (`mac`/`verify`, [HMAC](hmac.md#secret-keys)),
key derivation (`secret.derive_hmac_sha256`, `secret.derive_hkdf_sha256`,
`secret.derive_argon2id`), AEAD wrap/unwrap (`secret.wrap`/`secret.unwrap`),
asymmetric signing (`secret.sign`, with keys from `secret.sign_key`), TLS 1.3 server
CertificateVerify signing (`secret.sign_tls_server_verify`, under `tls_serve`, returning raw
`r ‖ s` for `P256` and raw bytes for `Ed25519`), the public half
of a signing key (`secret.public_key`, which reveals nothing of the private key), and
SCRAM-SHA-256 (`secret.scram_sha256`,
`secret.scram_final_len`, `secret.scram_verify`). For dynamic credential grants (`Cred`),
see [cred.md](cred.md).

For HTTP/1.1 over TLS, use [the HTTP client](http_client.md).

## Profiled handshakes

`tls.connect_profiled`, `connect_presenting_profiled`, `accept_profiled` and
`accept_verified_profiled` take a `tls.TlsProfile` immediately before `until`.
Each route owner supplies the policy on its side. `PublicWeb1` accepts
interoperable public TLS. `BridgeHybrid1` requires X25519MLKEM768 and
`BridgeMlKem1024` requires MLKEM1024. Both bridge profiles require a fresh
TLS 1.3 handshake with TLS_AES_256_GCM_SHA384 and the route's existing
identity checks.

Success returns the halves and a `tls.PeerEvidence`. It includes the selected
ALPN index, the TLS wire identifiers, authentication and the verified leaf
digest when present. PKIX signature algorithms are unobserved. The write
half carries the verified name. Legacy operations and tape rows designate
PublicWeb1 with unobserved negotiation.

A served Net reads `provide.tls_profile(call)`. For a profiled call it stages
the revision 1 receipt with `provide.fill` before its usual handshake reply
and, for verified acceptance, before the client name. See the [tape layout](../../../docs/recording.md).
Missing or inconsistent evidence returns `Tls(UnsupportedProfile)` before
the caller receives either half.
