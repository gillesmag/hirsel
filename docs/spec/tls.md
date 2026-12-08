# TLS and secrets

## Conformance profile

| Operation | Wire specification |
| --- | --- |
| Stream handshake, records and alerts | TLS 1.3, [RFC 8446 §§4–7](https://www.rfc-editor.org/rfc/rfc8446#section-4). The client also accepts TLS 1.2, [RFC 5246 §§5–8](https://www.rfc-editor.org/rfc/rfc5246#section-5). TLS-1 and TLS-9 define the endpoint roles. |
| Name, application protocol and channel binding | SNI [RFC 6066 §3](https://www.rfc-editor.org/rfc/rfc6066#section-3), ALPN [RFC 7301 §3](https://www.rfc-editor.org/rfc/rfc7301#section-3) and `tls-server-end-point` [RFC 5929 §4.1](https://www.rfc-editor.org/rfc/rfc5929#section-4.1). |
| Password authentication | SCRAM exchange, channel binding and grammar [RFC 5802 §§3, 5–7](https://www.rfc-editor.org/rfc/rfc5802#section-3), SHA-256 [RFC 7677 §3](https://www.rfc-editor.org/rfc/rfc7677#section-3) and SASLprep [RFC 4013 §2](https://www.rfc-editor.org/rfc/rfc4013#section-2). TLS-6 specifies the accepted PostgreSQL profile. |
| Secret MAC, derivation and encryption | HMAC (RFC 2104 §2), JWS HMAC (RFC 7518 §3.2), HKDF (RFC 5869 §2), Argon2id (RFC 9106 §3), ChaCha20-Poly1305 (RFC 8439 §2.8) and AES-GCM (NIST SP 800-38D §§5–8, 2007 edition). |
| Keys, signatures and certificates | PKCS#8 (RFC 5958 §2), Ed25519 (RFC 8032 §5.1 and RFC 8410 §§3, 7), ECPrivateKey (RFC 5915 §3), deterministic ECDSA (RFC 6979 §3), JWS ECDSA (RFC 7518 §3.4), RSA (RFC 8017 §8 and Appendix A.1.1) and ML-DSA-65 (FIPS 204 Algorithms 2, 3 and 6 to 8, with the seed-form private key of RFC 9881 §6). X.509 uses RFC 5280 §4.1 and RFC 3279 §2.2.3. WebRTC fingerprints use RFC 8122 §5. |
| Key agreement | X25519 (RFC 7748 §§5, 6.1) and SEC 1, edition 2.0, §§2.3.3, 3.3.1 (uncompressed P-256 point and shared coordinate). |
| Credential request encodings | The form byte encode set in [WHATWG URL §§1.3, 5.2](https://url.spec.whatwg.org/review-drafts/2026-08/#application-x-www-form-urlencoded-percent-encode-set) for secret insertions. STS uses RFC 3986 §§2.1, 2.3 for field values and the STS API version pinned in TLS-7. |
| Packet keys | TLS-8 pins the schedules for TLS, DTLS, QUIC v1, SRTP and SFrame, including the multipath draft and SRTP erratum. |

The provider performs the stream handshake. The program receives Net halves for
plaintext I/O. A `Secret` designates key material and its permitted uses (TLS-5).
A `Cred` designates a source of fresh credentials (TLS-7).

## Profile settings

These are the defaults for the profile. TLS-7 gives the endpoint override syntax.
[SET-5](settings.md#set-5-operator-reference) defines when a setting has an operator-visible name.

| Setting | Default |
| --- | --- |
| [`host.tls.alpn_count`](../operator-settings.md#host-tls-alpn-count) | 16 |
| [`host.tls.ticket_cache`](../operator-settings.md#host-tls-ticket-cache) | 16 MiB |
| [`host.tls.committed_ciphertext`](../operator-settings.md#host-tls-committed-ciphertext) | 262,560 bytes |
| SCRAM iteration floor and ceiling | 4,096 and 1,000,000 |
| Credential reply and web identity token size limit | 64 KiB |
| IMDS address and port | `169.254.169.254:80` |
| STS endpoint and trust | `sts.amazonaws.com:443`, system roots |
| Host P-256 generation candidate limit | 100 |
| Initial credential key ID and token buffer sizes | 128 and 4,096 bytes |
| SFrame import base-key length limit | 64 bytes |
| SFrame KID block bit limit | 16 |
| SFrame ratchet step limit per call | 65,536 |
| Server certificate chain entry limit | 8 entries |

The native host resolves the three `host.tls` settings once at a run's first TLS use, not when the run opens. A run that never uses TLS does not read them. A malformed value refuses that first open as `Tls(Settings(...))` naming the setting, before any TLS bytes are sent.

## Types

```hirsel
pub type Trust = System | Roots(Bytes)
pub type Handshake { protocol: Option[u64], peer: (u64, u64, u64, u64) }
pub type TlsFailure = Certificate(CertFailure) | Name | Alpn | Roots | Protocol(u8) | Closed | Truncated | Chain | Key | Settings(TlsSetting) | Unrequested
pub type TlsSetting = Document | AlpnCount | TicketCache | CommittedCiphertext
pub type CertFailure = UnknownIssuer | NameMismatch | Expired | NotYetValid | Invalid | Absent
```

A TLS failure is the `Tls(TlsFailure)` case of `NetError`. Other Net errors retain their ordinary meanings.

| type | kind | bounds | logical size | cleanup |
|---|---|---|---|---|
| `Secret` | resource, mechanical | `cross` | 8 | releases one holder (TLS-5) |

`Secret` is a capability type ([CAP-2](capabilities.md#cap-2-capabilities-are-opaque)).
It designates bytes that let a program act as an account. It has neither `key` nor
`codec`. So no program can compare two `Secret` values, encode one, or store one in a type that
declares `codec` ([OWN-4](ownership.md#own-4-bounds)). Unlike the other capabilities it is
a resource ([OWN-3](ownership.md#own-3-kinds)) that holds run-owned storage, so `let` moves
it, dropping it releases that storage (TLS-5), and no `Rc` or `Arc` payload holds one. It
crosses to another unit as a handle ([CONC-15](tasks.md#conc-15-units)).

### TLS-1: Client handshake

```hirsel core
pub fn connect(n: Net, take s: Socket, name: String, trust: Trust, alpn: List[String], until: Until) -> Result[(ReadHalf, WriteHalf, Handshake), NetError] waits
```

`tls.connect` consumes `s` and performs a TLS 1.2 or 1.3 client handshake on it.

- **Verification name.** `name` is the verification name and also the SNI name. It is a
  DNS name or an IP address literal. A DNS name has 1 to 253 bytes of ASCII labels and is
  compared case-insensitively. An internationalised name must be given as A-labels. A
  trailing dot is removed. An IP literal is verified against the certificate's IP
  subject alternative names and is not sent as SNI (RFC 6066 §3). The certificate must
  be valid for `name`. A certificate valid only for the socket's address is not enough.
- **Trust.** `System` uses the host's root store. On Linux and macOS the OS provider
  loads it once per run, at the first `System` handshake. `Roots(b)` trusts exactly the
  certificates in the PEM bundle `b`, and the host store is not used. On iOS `System` is
  Apple's platform verifier (SecTrust), evaluated at each handshake against the device's
  current trust settings, after the provider's own leaf checks
  ([EMB-7](embed.md#emb-7-capabilities-on-ios)). Verification uses the provider's own wall
  clock. It cannot be turned off. Hirsel checks no revocation; on iOS the system evaluator
  still applies its own local trust policy (revocation and distrust data it already holds,
  certificate transparency), with network fetch off, and a chain it rejects is a mapped
  certificate failure.
- **ALPN.** `alpn` offers the entries in order of preference under RFC 7301 §3.1.
  Each entry is 1 to 255 bytes (RFC 7301 §3.1), no entry appears twice, and the list
  holds at most [`host.tls.alpn_count`](../operator-settings.md#host-tls-alpn-count)
  entries. The native host resolves that limit at the run's first TLS use. An empty list offers none.
  `Handshake.protocol` is the selected entry's zero-based index, or `None`.
- **Peer.** `Handshake.peer` is the observed leaf certificate digest: SHA-256 over
  the DER, split into four big-endian `u64` words. The chain itself is never returned.
- **Resumption.** The OS provider may resume TLS 1.3 using an in-memory ticket from this
  run for the same verification name, trust configuration and ordered ALPN offer.
  A run shares one [`host.tls.ticket_cache`](../operator-settings.md#host-tls-ticket-cache)
  byte reservation among its units. Retaining a custom trust bundle, client
  configuration or unused ticket charges the reservation before insertion. Taking a
  ticket removes it and refunds its charge. If an insertion would exceed the
  reservation, the provider counts the refusal and discards the new cache entry.
  With `HIRSEL_XSTATS` enabled, the provider reports `tls_cache_refused` when the
  run releases its cache.
  The connection can perform a full handshake using its own configuration. The
  native system trust snapshot is loaded independently of the cache. A resumed server proves possession of
  the resumption secret. The provider uses the originally verified leaf for the leaf certificate
  digest and channel binding. A server that declines the ticket completes a full
  handshake with the usual certificate checks. TLS 1.2 always uses a full handshake.
  Early data is disabled.
- **Replay.** The recording captures the handshake outcome, negotiated ALPN, peer digest,
  channel binding and the results of subsequent plaintext operations. TLS wire records
  and tickets stay outside the recording. Replay delivers the captured results without
  a live handshake or access to the ticket cache ([CONC-15](tasks.md#conc-15-units)).
- **Channel binding.** TLS-6 uses the provider's `tls-server-end-point` value
  (RFC 5929 §4.1). A leaf whose signature algorithm names no single hash, such as
  Ed25519, yields no binding value. No operation returns the value.
- **STARTTLS.** `s` may be a socket that `net.join` rebuilt after a plaintext exchange
  ([NET-7](net.md#net-7-owned-connections)). The handshake treats it as it treats any
  socket from `host.connect`.

The following checks run in order, before issue. Each refuses with no host effect.

1. `s` was not made by `host.connect`: `Denied`. A socket from `accept` cannot be the
   client side of a handshake. A socket that `net.join` rebuilt keeps the origin of the
   socket it was split from.
2. `name` is invalid: `Tls(Name)`.
3. `alpn` breaks its limits: `Tls(Alpn)`.
4. `Roots(b)` holds no certificate, or holds malformed PEM: `Tls(Roots)`.
5. No `Tls` rule of `n` covers the handshake (TLS-3): `Denied`.

When the provider is asked to perform the handshake, these failures are possible:

| case | result |
|---|---|
| chain does not reach a trusted root | `Tls(Certificate(UnknownIssuer))` |
| leaf not valid for `name` | `Tls(Certificate(NameMismatch))` |
| leaf or chain outside its validity at the provider's time | `Tls(Certificate(Expired))` or `Tls(Certificate(NotYetValid))` |
| a malformed or unacceptable certificate, including a bad signature or a disallowed key usage | `Tls(Certificate(Invalid))` |
| the peer sent a fatal alert | `Tls(Protocol(d))` with the peer's description code (RFC 8446 §6) |
| the client detected a protocol violation | `Tls(Protocol(0))`. Zero means no peer alert code was reported. |
| unread transport bytes were present at issue | `Tls(Protocol(0))` before the provider sends any byte ([NET-7](net.md#net-7-owned-connections)) |
| the transport ended before the handshake finished | `Tls(Closed)` |
| a transport error | `Reset`, `Unreachable` or `Other(errno)`, as for a plain receive |
| `until` passed | `TimedOut` |
| the task was cancelled while the handshake was in progress | `Aborted` |

`connect` consumes `s` on every result. Success transfers ownership to the two halves.
Failure, refusal or cancellation closes the socket exactly once and releases its TLS state.

**Client certificates.**

```hirsel core
pub fn connect_presenting(n: Net, take s: Socket, name: String, trust: Trust, chain: List[Bytes], key: Secret, alpn: List[String], until: Until) -> Result[(ReadHalf, WriteHalf, Handshake), NetError] waits
```

`TlsFailure` gains `Unrequested` (Types), and the `Secret` use is
`mtls_client_id(<patterns>)` (the use, below).

`tls.connect_presenting` is `tls.connect` with one more requirement: the server must ask
for a client certificate, and the client answers with `chain` and proves possession of
`key`. Everything `connect` specifies for `s`, `name`, `trust`, `alpn`, the peer digest,
the channel binding, STARTTLS and the consumption of `s` holds unchanged, and the stream's
verified name is `name`. `tls.connect` itself does not change: it holds no credential.
Presenting is a second operation because it takes a `Secret` and a chain that no plain
client has, as `accept_verified` stands beside `accept`
([TLS-9](#tls-9-server-handshake)).

- **Chain.** `chain` holds DER certificates in RFC 8446 §4.4.2 order, leaf first, as
  `tls.accept` takes them. They are public bytes the program holds. Verifying the chain,
  its validity and its name belongs to the server.
- **Key.** `key` is a `Secret` whose policy holds `mtls_client_id(<patterns>)` with a
  pattern that covers `name` (the use, below). Its bytes are a PKCS#8 private key of a kind
  `tls.accept` takes, under the same RSA modulus range, so an ML-DSA-65 key gives
  `Tls(Key)`. Its public half must be the leaf's subject public key. The signature is
  `ed25519`, `ecdsa_secp256r1_sha256` or RSA-PSS-RSAE with SHA-512, SHA-384 or SHA-256,
  selected in provider preference order from the `signature_algorithms` of the server's
  CertificateRequest (RFC 8446 §4.3.2).
- **Version.** Only TLS 1.3 is offered. TLS 1.2 sends the client's certificate in
  cleartext and signs RSA with PKCS#1 v1.5, and TLS 1.3 does neither. Its client
  CertificateVerify is signed over a context string of its own (RFC 8446 §4.4.3), so a
  signature made here is never a server's. A server that answers a TLS 1.3 offer with
  `protocol_version` gives `Tls(Protocol(70))`.
- **Resumption.** The handshake offers no ticket and stores none. Every handshake is full
  and signs with `key`, so the ticket cache never holds a session that stands for a
  credential, and a ticket from `tls.connect` never carries one. Early data is disabled.
- **The server's request.** The client holds one credential and presents it or fails. It
  does not read the request's `certificate_authorities` or `oid_filters` to choose, since
  it has nothing to choose among; the server's verifier judges what it receives.
  - A server that sends no CertificateRequest gives `Tls(Unrequested)`. The client
    verifies the server as `connect` does, then makes one nonblocking attempt to send
    `close_notify` and closes. No application plaintext is sent or delivered. A credential
    is never dropped in silence.
  - A request whose `signature_algorithms` holds no scheme `key` signs gives
    `Tls(Protocol(0))`, with the same closure. No certificate is sent.
- **The server's verdict.** A TLS 1.3 client sends its Finished before the server has read
  its certificate. So success means the credential was presented, not that it was accepted.
  A server that refuses it sends a fatal alert, and the first receive on the stream gives
  `Tls(Protocol(d))` with its code: `certificate_required` (116), `unknown_ca` (48),
  `certificate_expired` (45), `access_denied` (49) or `bad_certificate` (42) from
  `tls.accept_verified`. A send before that receive may commit bytes the server discards
  (TLS-2).
- **A plain client and a server that asks.** `tls.connect` answers a CertificateRequest
  with an empty Certificate message (RFC 8446 §4.4.2, and RFC 5246 §7.4.6 under TLS 1.2),
  and the server decides. `tls.accept_verified` refuses it as `Certificate(Absent)`, which
  the client reads as `Tls(Protocol(116))` at its first receive.

These checks run in order before issue, after `connect`'s five. Each closes `s` and has no
other host effect:

6. No `mtls_client_id` pattern of `key` covers `name`: `Denied`.
7. `chain` breaks the limits of `tls.accept`'s check 2, including the server certificate
   chain entry limit and the 65,535-byte Certificate message that `accept_verified` reads:
   `Tls(Chain)`.

These results join `connect`'s table:

| case | result |
|---|---|
| `key` is not PKCS#8 of a supported kind, its public key is not the leaf's, or the leaf does not parse | `Tls(Key)`, before the provider sends any byte |
| the server sent no CertificateRequest | `Tls(Unrequested)` |
| the server's request names no signature scheme `key` signs | `Tls(Protocol(0))` |

**The use.** `mtls_client_id(<patterns>)` permits `tls.connect_presenting` with the secret
as the client's private key, on a handshake whose verification name one of the
comma-separated TLS-3 patterns covers. The patterns name the servers the identity may be
shown to, as `tls_send` patterns name the servers a secret may be sent to. The name is the
one the handshake verifies under the `Tls` rule that covers it (TLS-3), so the rule's trust
is the authority for it. Without patterns a program could authenticate as the key's owner
to every server its `Net` reaches that trusts the same issuer.

- The use always carries patterns. The bare word `mtls_client_id` is `Invalid`, and so is
  a bare `*` pattern, as for `tls_send` (TLS-5). There is no command-line sugar: a grant
  writes `mtls_client_id(broker.internal)`.
- Wherever TLS-5 reads `tls_send` patterns, it reads these the same way: `seal`'s and
  `narrow`'s `pattern_bytes`, `narrow`'s intersection (the use remains when the
  intersection is not empty), and `unwrap`'s subset check. The canonical text keeps the
  use last.
- It is an ordinary use and may share a policy with `tls_send`, `tls_serve` and
  `sign(<alg>)`. A key that is both `tls_serve` and `mtls_client_id` is one identity on
  both sides of a connection. No derivation gives a child the use, and `sign_key` and
  `sign_key_from_seed` make no key with it.
- The holder obtains signatures only over RFC 8446 §4.4.3's client CertificateVerify
  content, which binds the provider's random and key share and the server's messages. It
  cannot choose a message. For an RSA key the use adds PSS signatures over that content,
  which `sign(rs256)` cannot make.
- The `Tls(Key)` verdict and the CertificateVerify sent to the server join TLS-5's list of
  the values computed from a secret's bytes. `Tls(Key)` can reveal whether the supplied
  leaf's public key matches the secret, as `tls.accept`'s can.

The provider borrows the PKCS#8 document, releases the parsed key and treats a host
randomness failure as `tls.accept` does (TLS-9).

**In userspace.** Issuing the certificate, deciding which identity goes to which server,
and replacing a short-lived credential are the program's. A replacement key reaches a
running program as a `wrap` blob under a KEK it was granted, whose bound policy holds the
use (TLS-5), and an entry grant is read at a start (TLS-10). The proof of a replacement is
a request the server answers, since a handshake succeeds before the server's verdict.

**Recording, provider and scripted provider.** `connect_presenting` is `TLS_CONNECT`
(tag 22). `TlsRequest` gains `chain`, a run of entries as in `TlsAcceptRequest`, and `key`,
the key's designation, which the provider resolves to run-owned bytes and an external
provider never sees. Both are empty for `connect`, and `hirsel_core_host_tls_connect`
gains them. `IoError.code` encodes `Unrequested` as 10 in the low byte. The issue's
canonical arguments gain, after the ALPN entries, the byte 0 for `connect`, or 1 followed
by the chain's entries in order and the key's designation and policy. The delivery is
`connect`'s. The key's bytes and the CertificateVerify stay out of the recording, and
replay delivers the recorded result without a handshake or the key: a granted client key
on replay has no bytes ([recording](../recording.md#credentials)). The issue frame's
layout differs for every `TLS_CONNECT`, so the build takes the next tape format word, and
a tape of another word is `UnsupportedFormat`.

On a socket of `provide.net` the runtime runs the seven checks before issue, then issues
`Present(socket, name, alpn, system, chain)`: `Handshake`'s fields, then the chain's run of
entries. The key is never sent: the server sees neither its bytes nor its designation. The
server answers `Secured(h)` or `Failed(e)`. It does no cryptography and reports a key
mismatch or an absent request itself, with `Failed(Tls(Key))` or
`Failed(Tls(Unrequested))`. No signature is made, so a granted key passes here as a
granted serving key does on a served `accept`.

**Build slices.** The laws are in [Laws](#laws).

1. **The use.** `mtls_client_id(<patterns>)` in the policy grammar, the canonical text,
   `narrow`, `unwrap` and the seal charge, and the bare word deleted from the grammar and
   the grant syntax text in the same landing. Depends on nothing. Law:
   `mtls_client_id_patterns`. Small.
2. **The handshake.** `tls.connect_presenting`, `TlsFailure.Unrequested`, the OS
   provider's client credential and its request check, the evaluator's check 6, the
   `TLS_CONNECT` issue arguments, the tape format word and the `TLS_CONNECT` row of
   [recording](../recording.md). The `text` fence above becomes a core declaration
   fence and "(specified, not built)" goes. Depends on slice 1. Laws: `client_presents_to_verifier`,
   `client_identity_stays_in_pattern`, `client_credential_never_dropped`,
   `client_certificate_is_never_cleartext` and `client_key_stays_off_tape`. Medium.
3. **The scripted provider.** `NetOp.Present` in `provide.net`, with
   [NET](net.md) and [provider operations](provider-operations.md). Depends on slice 2.
   Law: `client_presents_to_verifier`'s served case. Small.
4. **The HTTP client.** `pool_presenting` and its laws and slices are
   [HTTP-18](http.md#http-18-client-fetch-redirects-decoding-and-reuse)'s, under client
   identity. Depends on slice 2.

### TLS-2: Plaintext on a TLS stream

The halves from `tls.connect` are ordinary halves. The rules of
[NET-1](net.md#net-1-socket-operation-declarations) and
[NET-7](net.md#net-7-owned-connections) hold for them, with the following meanings:

- **Receive.** `host.recv_bounded` appends decrypted plaintext only: at most
  `max_receive` bytes, and never more than the caller's spare capacity. If plaintext is
  already decrypted and buffered, the receive completes without socket I/O. Otherwise it
  waits until a whole record has arrived, so a readable socket can still leave it
  pending. A delivery of 0 bytes means the peer sent `close_notify`. If the transport
  ends without `close_notify`, the receive gives `Tls(Truncated)` (RFC 8446 §6.1). After
  a `Tls` failure, every later receive on that half gives the same failure.
- **Send.** `host.send_pair` returns the number of plaintext bytes the TLS stream
  committed. A byte is committed when the session has taken it into a record. The
  session sends the ciphertext of committed bytes before the ciphertext of any later
  send, and before `close_notify`. `Ok(n)` means `n` bytes are committed. If the deadline
  passes or cancellation arrives after some bytes were committed, the send returns
  `Ok(n)`. If it committed zero bytes, it returns `TimedOut` or `Aborted`. The session
  holds committed ciphertext in at most one backed connection slot, bounded by
  [`host.tls.committed_ciphertext`](../operator-settings.md#host-tls-committed-ciphertext).
  The zero-copy path keeps the slot while the kernel can still read it, including
  after socket acceptance. It can seal into the slot's unused suffix after the
  preceding send reaches the socket. If the suffix is too small, it waits for the
  kernel to release the slot before sealing more. A send that commits its entire input waits for its final
  ciphertext to reach the socket, subject to the deadline and cancellation rules
  above. A later send flushes committed ciphertext before processing its own input.
  Drop makes the nonblocking attempt below. The caller advances its plaintext input
  by the returned count.
- **Guarded commit.** A write half lent to a shared receive
  ([NET-20](net.md#net-20-shared-receives)) is sent without waiting. `host.shared_send`
  commits a prefix as `host.send_pair` does and returns its length at once, without
  waiting for the ciphertext to reach the socket. `host.shared_commit` commits all of its
  input or none of it: it seals every byte into the slot's free room, or seals nothing
  and reports that the caller must wait, or refuses an input that an empty slot could
  not hold. A byte either call reported as committed is in exactly one record. A retry
  after a wait starts from the caller's own cursor and reseals nothing, because a wait
  committed nothing.
- **Both directions.** A receive in one task and a send in another can proceed
  concurrently on the same session. The next callback able to write sends any
  required protocol response, including a key update.
- **Drop.** Dropping a TLS write half queues `close_notify` and makes one nonblocking
  attempt to send it with any committed ciphertext, then performs `SHUT_WR`. After a
  send that ended in `Aborted` or `TimedOut`, with no later send, the close resets the
  connection ([NET-7](net.md#net-7-owned-connections)), so committed ciphertext the
  peer has not taken may be dropped. Like the
  plain drop, it ignores the result, cannot wait, and passes no replay point. Dropping
  the read half releases its ownership. The last owner closes the descriptor once and
  frees the session. Hirsel makes no promise that the crypto library wipes key-schedule
  memory.

A committed send does not acknowledge receipt by the peer.

### TLS-3: Authority

Two things are required for a handshake. The socket must exist, which means its
`Connect` rule has already passed. And the `Net` passed to `tls.connect` must hold a
`Tls` rule that covers the handshake. [NET-6](net.md) defines the rule:

`Tls <names> <lo>-<hi> <trust>`

- `<names>` is a comma-separated list of name patterns. A pattern is either an exact
  name (a DNS name or an IP literal, normalised as in TLS-1) or `*.` followed by a DNS
  name. `*.example.com` covers every name with at least one more label that ends in
  `.example.com`. It does not cover `example.com` itself.
  A bare `*` covers every name ([NET-18](net.md#net-18-public-only-connects)). It is
  not a `tls_send` pattern (TLS-5).
- `<lo>-<hi>` is checked against the peer port of the socket.
- `<trust>` is `System`, or `Roots=sha256:<64 hex>`. In the second form, the handshake's
  `Roots(b)` must have exactly that SHA-256 over `b`'s bytes. A rule that pins `System`
  does not cover a `Roots` handshake, and a rule that pins roots does not cover a
  `System` handshake.

Coverage requires a matching name, peer port and trust in the same rule, before issue.

`net.narrow` intersects `Tls` rules as it intersects the other rules. Name patterns
intersect as sets of names: an exact name with a pattern that covers it gives the exact
name, `*` with any pattern gives that pattern, and two wildcards give the narrower one
when one covers the other. Port ranges
intersect. Trusts intersect only when they are equal. An intersection with no names, no
ports or unequal trusts is dropped. Narrowing never widens a rule
([CAP-7](capabilities.md#cap-7-attenuation)).

The halves remain bound to the issuing provider and peer. TLS-5 checks the name
verified on that connection.

A `Tls` rule names servers. The rule that names the clients a server may verify is
`TlsClient` ([TLS-9](#tls-9-server-handshake), client certificates).

### TLS-4: Provider calls

The provider uses the following operation tags and states.

| tag | operation | states |
|---|---|---|
| 22 | `TLS_CONNECT` | C, I, D |
| 23 | `SEND_SECRET` | C, I, D |
| 68 | `SCRAM` (`secret.scram_sha256`) | C, I, D |
| 69 | `SCRAM_VERIFY` (`secret.scram_verify`) | C, D |
| 27 | `RECV_BOUNDED` on a TLS half | C, I, D |
| 26 | `SEND_PAIR` on a TLS half | C, I, D |

**`TLS_CONNECT`.** `Request.handle` is the socket key. `Request.path` points to the
runtime's `TlsRequest` extension. It holds the `NetworkRequest` fields the socket
operations already use, followed by these fields, which an external provider can read:

- `name`, a pointer and a length;
- `trust`, where 0 is System and 1 is Roots;
- `roots`, a borrowed buffer that is empty for System;
- `alpn`, a pointer to a run of length-prefixed entries, and its length;
- `chain`, `connect_presenting`'s run of entries as in `TlsAcceptRequest`, empty for
  `connect`;
- `key`, `connect_presenting`'s key designation, 0 for `connect`;
- `protocol_out`, a caller buffer of capacity 255;
- `peer_out`, 32 bytes;
- `binding_out`, a caller buffer of capacity 64, whose length stays 0 when the leaf gives
  no binding value (TLS-1).

All of these stay pinned until delivery.

The callbacks work like the other socket operations:

- `issue` makes the first nonblocking attempt.
- If the handshake must wait for a socket read or write, the attempt registers interest
  in that readiness and returns `Pending` with the step's deadline.
- Each readiness runs `resume`.
- `abort(Cancel)` gives `Aborted` and `abort(Deadline)` gives `TimedOut`. Both close the
  socket and free the session inside the callback.
- On success, `Outcome.value` is the TLS stream's key. Its two halves get the direction
  bits that `net.split` uses. `protocol_out.len`, `peer_out` and `binding_out` are written.

`hirsel_core_host_tls_connect` is the C entry. It takes the context, the `Net`
designation, the socket key, the extension fields above and the `Until` triple, and
returns a `HirselCoreHostOutcome`.

TLS halves use the ordinary Net receive and send request layouts, pending states
and abort results. TLS-2 defines their plaintext effects.

**Errors.** `NetError` tag 9 is `Tls`. `IoError.code` carries the `TlsFailure`:

- the low byte is the case: Certificate 0, Name 1, Alpn 2, Roots 3, Protocol 4,
  Closed 5, Truncated 6, Chain 7, Key 8, Settings 9, Unrequested 10;
- the second byte is the `CertFailure` case (UnknownIssuer 0, NameMismatch 1, Expired 2,
  NotYetValid 3, Invalid 4, Absent 5), the alert code for `Protocol`, or the `TlsSetting` case
  (Document 0, AlpnCount 1, TicketCache 2, CommittedCiphertext 3) for `Settings`.

**Providers.** A provider without TLS delivers `Tls(Protocol(0))` for
`TLS_CONNECT`, `TLS_HELLO` and `TLS_ACCEPT`. CAP-5 applies to the evaluator.
A scripted peer supplies the handshake failure or the negotiated protocol and peer
digest, the plaintext to receive and the plaintext it expects to be sent.
`tls.connect` holds no client certificate; TLS-1 specifies the client that presents one
(client certificates). TLS-9 defines the server operations.

### TLS-5: Secrets

```hirsel core
pub fn seal(take b: Bytes, uses: String) -> Result[Secret, (SecretError, Bytes)]
pub fn narrow(s: Secret, uses: String) -> Result[Secret, SecretError]
pub fn share(s: Secret) -> Secret
pub fn render(s: Secret) -> View[String] in s
pub fn send_secret(mut w: WriteHalf, wire: Bytes, secrets: List[Secret], marks: List[u64], until: Until) -> Result[(), NetError] waits
pub type SecretError = Invalid | Capacity(Capacity)
pub fn ticket_key(r: Random) -> Result[Secret, KeyError]
pub fn ticket_seal(key: Secret, psk: Secret, scope: Bytes, metadata: Bytes, mut out: Bytes) -> Result[u64, KeyError]
pub fn ticket_open(key: Secret, ticket: Bytes, scope: Bytes, mut metadata: Bytes) -> Result[Secret, KeyError]
pub fn wrap(kek: Secret, s: Secret, mut out: Bytes) -> Result[u64, KeyError]
pub fn unwrap(kek: Secret, blob: Bytes, uses: String) -> Result[Secret, KeyError]
pub fn sign(key: Secret, alg: SignAlg, r: Random, msg: Bytes, mut out: Bytes) -> Result[u64, KeyError]
pub fn sign_key(alg: SignAlg, r: Random, uses: String, mut public: Bytes) -> Result[Secret, KeyError]
pub fn sign_key_from_seed(alg: SignAlg, seed: Secret, uses: String, mut public: Bytes) -> Result[Secret, KeyError]
pub fn public_key(key: Secret, alg: SignAlg, mut out: Bytes) -> Result[u64, KeyError]
pub type KeyError = Denied | Invalid | Tampered | Capacity(Capacity)
pub type SignAlg = Ed25519 | P256 | Rs256 | MlDsa65
```

**Uses.** A secret is opaque host material together with the typed set of uses it
permits, its **policy**. A policy's text is its uses separated by single spaces, each at
most once:

| Use | Permits |
| --- | --- |
| `tls_send(<patterns>)` | `tls.send_secret` and `secret.scram_sha256` on a stream whose verified name one of the comma-separated TLS-3 patterns covers |
| `tls_ticket` | Protects TLS 1.3 tickets with one opaque 32-byte fleet key. This use is exclusive. |
| `tls_psk(sha256)`, `tls_psk(sha384)` | TLS-8 PSK extraction with the named hash, as an exclusive use |
| `tls_serve` | `tls.accept`, `tls.accept_verified`, and `secret.sign_tls_server_verify` with the secret as the server's private key ([TLS-9](#tls-9-server-handshake)) |
| `mac` | the MAC signing and verification sinks below |
| `verify` | the MAC verification sinks below |
| `kdf` | `secret.derive_hmac_sha256`, `secret.derive_hkdf_sha256` and `secret.derive_argon2id` with the secret as parent (the derivation sinks, below) |
| `digest` | `secret.derive_digest` with the secret as parent. It also reads what `kdf` seals from the same bytes under a key over 64 bytes: the digest is that child's HMAC key (the long-key rules, below) |
| `sign(<alg>)` | `secret.sign` and `secret.public_key` with `<alg>`, one of `ed25519`, `p256`, `rs256` and `mldsa65` (key operations, below) |
| `seed(<alg>)` | `secret.sign_key_from_seed` with the secret as the seed of an `<alg>` key, `<alg>` one of `ed25519` and `mldsa65` (signing keys, below) |
| `aead(<alg>)` | `secret.aead_seal` and `secret.aead_open` with `<alg>`, one of `chacha20-poly1305`, `aes128-gcm` and `aes256-gcm` (the AEAD sink, below) |
| `open(<alg>)` | `secret.aead_open` only, with `<alg>` |
| `nonce(<alg>)` | the secret as the `Sealed` nonce of `secret.aead_seal` and `secret.aead_open` with `<alg>`, and nothing else (sealed nonces, below) |
| `wrap` | `secret.wrap` and `secret.unwrap` with the secret as the key-encryption key (KEK) |
| `redact(<max bytes>)` | `secret.redactor` and `secret.redactor_add` with the secret as the bytes to hide (redaction, below). `<max bytes>` is the secret's **length class**, a decimal `u64` without a sign or leading zeros: a secret that holds the use is at most that many bytes long |
| `srtp_import(<dir>)` | `schedule.import_srtp`, with the secret as SRTP master key and salt, making a schedule of direction `<dir>`, `send` or `receive` ([TLS-8](#tls-8-packet-ciphers-and-key-agreement)) |
| `traffic_import(<dir>)` | `schedule.import_traffic`, with the secret as a TLS 1.3 or QUIC traffic secret, making a schedule of direction `<dir>` (TLS-8) |
| `sframe_import(<dir>)` | `schedule.import_sframe`, with the secret as an RFC 9605 base key. `<dir>` is `receive`, or `send,<kid>,<bits>`, which names the KIDs the holder may seal (TLS-8, SFrame schedules) |
| `mtls_client_id(<patterns>)` | `tls.connect_presenting` with the secret as the client's private key, to a server one of the patterns covers ([TLS-1](#tls-1-client-handshake), client certificates) |
| `store_restore` | `hse1.open` and `hse1.recipient` with the secret as the ML-KEM-1024 key of one recipient of a sealed object ([HSE1](core-crypto.md#hse1-sealed-objects)). This use is exclusive. |

A bare `*` is not a `tls_send` or `mtls_client_id` pattern: `hirsel run` refuses a grant
that has it, and a `seal` or `unwrap` policy that has it is `Invalid`.

`mac` includes `verify`, so the two are not written together, and `aead(<alg>)` includes
`open(<alg>)` for the same `<alg>`, so neither are those. A holder's authority over a secret's bytes is every use it holds on
them, in one policy or over several designations. `mac` with `kdf` reads the child of
`derive_hmac_sha256(s, "", data, …)` as the tag `hmac_sha256(s, data)`, and `digest` with
`kdf` reads long-key HMAC children (the long-key rules, below). Each half alone reaches part of
that: `kdf` alone checks a claimed tag of `s`, since `hmac_sha256(c, x)` for that child `c`
equals a local HMAC keyed by the claimed tag exactly when the claim is `hmac_sha256(s, data)`
(it confirms tags, it does not make them), and `mac` alone has that child in plaintext, since
its bytes are `hmac_sha256(s, data)`. A derivation's caller picks
`uses` and may derive the same child again, so over a child it holds the whole child set.
What a grant withholds, it withholds from the granted bytes only. So a `kdf` grant confers
MAC authority over that secret's children: a holder of a SigV4 secret key as `kdf` derives
`kDate` as `mac`, reads `kRegion` as its tag, and can export a signing key for any day it
chooses. An import use stands alone: a
policy holding `srtp_import(<dir>)`, `traffic_import(<dir>)` or `sframe_import(<dir>)` holds no other use (TLS-8).
So does a `seed(<alg>)` use: a seed is a signing key in its shortest form, and bytes that are
one key are never also a MAC key, a KEK or a second algorithm's seed. `store_restore` stands
alone in the same way, and a secret that holds it is exactly 64 bytes, the seed `d ‖ z` of
`ML-KEM.KeyGen_internal` (FIPS 203). The length is checked wherever a secret gets the use: a
grant or a secret right of another length does not start the run (exit 103), and `seal` and
`unwrap` answer `Invalid`. A name is a destination
only inside `tls_send(...)` or `mtls_client_id(...)` and a use word only outside it, so `tls_send(mac)` sends to
the host `mac` and permits no MAC. A policy with no use, a word given twice, an unknown
word or a malformed pattern list is `Invalid`. The canonical text, which recordings and
diagnostics print, writes `tls_send` first, then `tls_serve`, then `mac` or `verify`, `kdf`, `digest`, the `sign` uses in the
order above, the `seed` uses in the order above, the `aead` and `open` uses with their algorithms in the order above, `wrap`, `redact`, `srtp_import(<dir>)`,
`traffic_import(<dir>)`, `sframe_import(<dir>)` and `mtls_client_id(<patterns>)`, with each pattern as TLS-3 prints it. The canonical
text of a policy that holds `store_restore` is that one word.

A length class is part of the policy and public: it is what a redactor's charge, steps and
recording are computed from, so none of them depends on the secret's own length. Two
`redact` uses are the same use only with the same class, as two `sign` uses are only with
the same algorithm: `narrow` keeps `redact(<max>)` when the new policy names the same
class and drops it otherwise, and `unwrap`'s `uses` may hold `redact(<max>)` only when the
bound policy holds exactly it. A bare `redact` is `Invalid`. Every way a secret gets the
use checks the class where the length is known: `seal` and a `Secret` grant against the
bytes, `stdin.read_secret` against the terminal line limit, `derive_base64` against the
parent's class and `cred.fetch` against the fetched key (TLS-7), each below.

**Ingestion.** A secret's bytes enter the run in one of three ways:

- **An entry grant.** `main` takes a `Secret` parameter, which the run configuration
  grants ([CAP-4](capabilities.md#cap-4-entry-grants)):

  ```sh
  hirsel run app --grant 'Secret:api_key=env:OPENAI_API_KEY to api.openai.com'
  hirsel run app --grant 'Secret:db=file:/run/secrets/db to *.db.internal,10.0.0.7'
  hirsel run app --grant 'Secret:client=dotenv:/run/secrets/oauth.env#CLIENT_SECRET to auth.example'
  hirsel run app --grant 'Secret:hook=env:WEBHOOK_KEY verify'
  ```

  `Secret:<parameter>` names the `main` parameter. The launcher reads the environment
  variable or the file once, before the run starts. If the source is missing or empty,
  the run does not start (exit 103). Nor does it when the policy holds `redact(<max>)` and
  the source holds more than `<max>` bytes; that diagnostic names the source and the
  class. The bytes are kept in run-owned host memory. They
  are zeroed when the run ends, or earlier by the import that spends them (TLS-8,
  imports), and are never charged to a limit. Releasing a holder of a granted secret
  never releases them. The program receives a
  designation, never the bytes. The text after the source is the grant's policy.
  `to <patterns>`, with no space in `<patterns>`, is the command line's spelling of
  `tls_send(<patterns>)`, and other uses may follow it, so the first grant above is
  `tls_send(api.openai.com)`. The policy is the longest space-separated suffix of the
  text that parses as a policy, so a file path may hold spaces.

  For a launcher start, `sealed:NAME` takes the named host-sealed value
  as a right through the launcher's pipe. Startup binds the entry's policy before
  the program runs. [Host-sealed sources](launch.md#host-sealed-sources)

  `file:<path>` takes every byte through EOF. `dotenv:<path>#<NAME>` uses the same
  OS file access checks and selects one assignment. The last `#` separates the nonempty
  path from the name. Both the selector and assignment names match `[A-Za-z_][A-Za-z0-9_]*`
  and compare byte for byte.

  The reader accepts LF or CRLF lines and a final line without a terminator. NUL and bare
  CR are invalid anywhere. It skips blank lines and lines whose first byte after any
  spaces or tabs is `#`. Every other line starts with a name immediately followed by `=`.
  If the next byte is a single or double quote, the same quote must close the line and
  may appear nowhere inside the value. The enclosing quotes are removed. Otherwise every
  byte after the first `=` belongs to the value, including spaces, quotes, `#` and `=`.
  Backslashes and dollar signs are literal in all values.

  A malformed designation is a command-line `SecretSource` refusal. An unreadable file,
  a malformed line anywhere, or a missing, empty or repeated selected field refuses startup
  with `SecretSource` (exit 103). The diagnostic quotes only the designation.
  Only the selected bytes enter the Secret. The reader wipes the file buffer on success
  and refusal.

  Startup refuses a grant through which the program could read a Secret's source as
  plain data:

  - An `Env` grant whose patterns cover the variable of an `env:` source refuses startup
    with `EnvSecretOverlap`, naming the variable.
  - A Dir grant (`--dir` or `ReadOnlyDir=`) whose root is the file of a `file:` or
    `dotenv:` source, or a directory above that file, refuses startup with
    `DirSecretOverlap`, naming the Dir and the source file. Native and embedded
    startup both run this check. The check compares the root's file identity
    (device and inode) with the identities of the file and of each directory above it,
    so a symlink or another spelling of the path does not escape it.

  A hardlink to the source file that sits outside the Dir root has no ancestor in the
  root, and the check does not catch it. An `Exec` grant is ambient authority: a process
  it starts can read a Secret's source file, and this rule does not stop it.
- **`secret.seal`.** This takes bytes the program already holds, such as a token a
  server minted during the run, together with a policy in canonical spelling (no `to`
  sugar). It moves them into
  run-owned storage charged to the caller's current limit. Sealing admits
  `round_up_8(pattern_bytes + len(b) + 32)` using the length of `b` before copying.
  `pattern_bytes` is the sum, over the `tls_send` and `mtls_client_id` patterns, of 32 plus the bytes of the name for a
  DNS name or a wildcard's suffix, and 32 for an IP literal or `*`; other uses add nothing.
  A policy that is `Invalid` returns `Error((Invalid, b))`, and so does a policy with
  `redact(<max>)` when `b` is longer than `<max>` bytes. If
  admission refuses, sealing returns `Error((Capacity(c), b))` with the requested
  charge and available space. Either refusal returns the original bytes with their
  original payer and charge. The call admits nothing and retains neither the bytes
  nor the policy. On success, sealing copies the bytes, then zeroes and refunds the
  owned source storage. A sealed secret that crosses to another unit
  ([CONC-15](tasks.md#conc-15-units)) designates the same bytes and keeps its policy. The program can still access any copies it made before sealing.
- **`stdin.read_secret`.** One terminal line enters run-owned storage with echo off.
  The bytes never reach program memory, so the secret is as opaque as a granted one.
  It checks the canonical policy and admits the seal charge for the terminal line
  limit before touching the terminal. A policy with `redact(<max>)` is `Invalid` unless
  `<max>` is at least that limit, 1024 bytes. Neither the charge nor the recording reveals
  the typed length. The recording holds the designation only.
  [Secret input](../../core/std/api/stdin.md#secret-input).

`secret.narrow` keeps the uses of `s` that the new policy also permits and designates the
same bytes. Its `tls_send` patterns are the TLS-3 intersection of the two lists, so
`tls_send` remains when that is not empty. `mac` against `verify` gives `verify`,
`aead(<alg>)` against `open(<alg>)` gives `open(<alg>)`, and every other use remains when
both policies hold it; `redact(<max>)` remains when both hold it with the same class. If no use remains, or `uses` is
`Invalid`, the result is `Invalid`. It admits `round_up_8(pattern_bytes + 32)` for the new designation, and a
refusal returns `Capacity(c)`.

**Holders and release.** Each `Secret` value is one **holder** of a **designation**: the
bytes it designates together with its policy. `seal`, the three derivations, `narrow` and `provide.secret`
([core](core.md#provide)) each make a new designation with one holder.
`secret.share(s)` returns one more holder of the designation of `s`, as `share` adds a
holder of an `Rc` ([MEM-16](memory.md#mem-16-counting)): it is `noalloc`, never fails
and never waits. Dropping a `Secret` removes its holder. When the last holder of a
designation is dropped, the designation is **released**: the charge that `narrow` or
`provide.secret` admitted for it is refunded. The bytes of a sealed secret stay while
any designation of them is held, since `narrow` and `provide.secret` designate the same
bytes. When the last of them is released, the runtime zeroes the bytes and every value
derived from them, and refunds the charge that `seal` or the derivation admitted. The
derived values are the expanded AEAD keys cached for the bytes, and the HMAC, HKDF and
key-wrap keys built from them. A key built for one operation is zeroed when that
operation returns. A child of a derivation is a separate secret with its own release.
RSA and Ed25519 key pairs are not zeroed: `secret.sign` parses them into heap memory that
the cryptography library does not clear.

A release is not a provider operation: it passes no replay point, takes no step and cannot
fail. Its refund is a `refund` take in the stream of the unit that pays the charge, at the
drop when that unit drops the last holder and at a drain of its mailbox otherwise, because
whether a drop is the last depends on drops in every unit
([unit recordings](../recording.md#unit-recordings)). A designation is recorded by its origin (the
grant, seal ordinal or derivation delivery position), never by where the runtime keeps it, so a release
changes no recorded value ([recording](../recording.md#credentials)). Each charge is paid
by the limit that admitted it ([MEM-19](budgets.md#mem-19-limits)). A refund from
another unit reaches that limit as any cross-unit refund does
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)). When a helper unit ends while a
designation it made is still held, in it or in another unit, the designation's charges
stay with the helper's owner, as the charges of its open connections do
([CONC-15](tasks.md#conc-15-units)), until the designation is released.

**No cleartext accessor.** No operation returns a secret's bytes, their length, any unkeyed digest of them, or the result of comparing them, with one exception: `wrap`'s blob is ciphertext as long as the wrapped secret
plus a fixed frame and its policy, and `wrap`'s steps follow that length, so the holder of
a `wrap` KEK learns the length of each secret it wraps under it. The MAC sink's keyed tag and
verdict or JWS key-size refusal, the SCRAM sink's verdict, `wrap`'s blob (ciphertext under the KEK), `sign`'s
signature, the public key that `sign_key`, `sign_key_from_seed`, `public_key` and `hse1.recipient` append, the AEAD sink's sealed and opened bytes, the chunks `hse1.open_chunk` opens, a redactor's output, `tls.accept`'s `Tls(Key)` verdict, and the CertificateVerify that
`tls.accept` sends to its client ([TLS-9](#tls-9-server-handshake)) are the only values
computed from them that reach the program. A redactor's output is the one comparison
among them, and it holds only for a secret that permits `redact`: it shows where a whole
needle of the secret occurred in text the program chose, and nothing about a text that
holds less than a whole needle (redaction, below). A derivation
returns an opaque designation. The SCRAM proof goes only onto an authorized stream (TLS-6). Because `Secret` is not `codec`, no
store or JSON codec encodes one. `secret.render` returns the fixed marker
`[secret]` for every secret. Every std function that renders, logs or describes a value
holding a secret writes this marker in the secret's place. This includes the HTTP
client's request and error renders. Run diagnostics, failure causes and the launcher's
grant summary print the parameter name and `[secret]`, never the source's contents.
Since program code never gets the bytes from a `Secret`, it can log or render copies
it had before sealing. A child process started through `Exec` is outside this guarantee: it
runs with the OS user's authority and may read a granted secret's source
([EXEC-1](exec.md#exec-1-an-exec-grant-confers-what-its-programs-can-do-and-hirsel-does-not-confine-them)),
and may rewrite a recording of the run. What it is denied is the tracing-gated access to
the run's private memory and descriptors, which hold a sealed secret's bytes, and that only
while the run stays non-dumpable; it can still read any file or shared memory that holds
those bytes, and the run's public process metadata
([EXEC-7](exec.md#exec-7-a-run-granted-exec-keeps-its-children-out-of-its-private-state)).
An authorized peer can return any bytes. Its replies enter program memory, and a
recording keeps them exactly. [Credential recordings](../recording.md#credentials).

**The sink.** `tls.send_secret` sends one message built from `wire`, the plain bytes,
by inserting the secrets and the lengths that `marks` names. The runtime builds the message;
the program never sees it. `marks` is a sequence of groups of four words `[at, kind, a, b]`.
`at` is an offset into `wire`, and the message is `wire` with each group's insertion
placed before `wire[at]` (at `at = len(wire)`, after the last byte). Groups are in
nondecreasing `at` order, and insertions at the same offset are placed in list order.

| kind | inserts | `a` | `b` |
| --- | --- | --- | --- |
| 0 | the bytes of `secrets[a]` | index | 0 |
| 1 | `secrets[a]` form-urlencoded (below) | index | 0 |
| 2 | the decimal digits of the length of the range `a..b` | start | end |
| 3 | the lowercase hexadecimal digits of the length of the range `a..b` | start | end |
| 4 | the padded standard base64 of `b` consecutive secrets starting at `secrets[a]`, encoded together | first index | count |
| 5 | the contents of a JSON string for `secrets[a]` | index | 0 |

**Lengths.** The length of the range `a..b` (`a <= b <= len(wire)`) is the number of
message bytes made from `wire[a..b]` together with the secret insertions whose `at` lies
in `a..=b`, including either endpoint. Each insertion contributes its encoded byte length.
A length of zero is `0`. Other lengths have no leading zero. A length range may not
hold the `at` of a length group. So an
HTTP head can carry `Content-Length` for a body that holds secrets: the group sits where
the value goes, and its range is the body. The program never learns the number.

Kind 1 percent-encodes each secret byte with the WHATWG form-urlencoded encode set
and space-as-plus. The encoded bytes stay outside program memory.
[URL Standard §§1.3, 5.2](https://url.spec.whatwg.org/review-drafts/2026-08/#application-x-www-form-urlencoded-percent-encode-set).

Kind 4 uses the standard base64 alphabet and pads only the end of the entire run.
To send an SMTP AUTH PLAIN payload, seal the public prefix and place it immediately
before the password in `secrets`. [RFC 4648 §4](https://www.rfc-editor.org/rfc/rfc4648#section-4).

Kind 5 escapes quote and backslash as `\"` and `\\`. It uses `\b`, `\t`, `\n`, `\f` and
`\r` for their respective control bytes and lowercase `\u00xx` for the other bytes
below 0x20. Every other byte passes through unchanged, including invalid UTF-8.
The caller supplies the surrounding quotes in `wire`. [RFC 8259 §7](https://www.rfc-editor.org/rfc/rfc8259#section-7).

`marks` is well formed when its length is a multiple of four, every `at` and range lies in
`wire`, the offsets are in order, every index names an element of `secrets`, `b` is 0 for
kinds 0, 1 and 5, and no length range holds a length group. Kind 4 requires
`b >= 1` and `a + b <= len(secrets)`. Each kind is checked from the arguments
alone, never from a secret's bytes. A `marks` that is not well formed fails the calling
task with a `Bounds` cause, as an out-of-bounds index does; it is a fault of the program,
not a refusal by the host. A `secrets` element that no group names is still checked below.

These checks run before issue, each with no effect:

1. If `w` is not a half of a TLS stream with a verified name, the result is `Denied`. A
   stream from `tls.connect` has one. A stream from `tls.accept` has none
   ([TLS-9](#tls-9-server-handshake)), so this holds even when `secrets` is empty. A stream
   from `tls.accept_verified` has its client's (TLS-9, client certificates).
2. If, for any element of `secrets`, no `tls_send` pattern covers the verified name of
   `w`'s stream, the result is `Denied`. Every element is checked before any byte is sent,
   so a refusal sends none of the message.

Every byte of the message is sent, or the operation fails. The provider receives the
secrets' bytes from run-owned memory, and the runtime builds the encodings and the length
digits in run-owned memory, which it zeroes after the send and never charges to a limit:
a refusal for capacity would tell the program the length. They never pass through program
memory or a buffer that the program can see.

**Virtual streams.** A TLS half of a `Net` made by `provide.net` ([core](core.md#provide))
was verified by its server, not by a trust rule the run was granted, so it never satisfies
a granted secret: `send_secret` on it gives `Denied` before issue when any element of
`secrets` is opaque (see Key operations below), whatever its patterns, and the server sees nothing. A `Secret` made by
`secret.seal` passes the two checks above as usual. Its server receives the operation as
`SendSecret` with `wire` and `marks` as payload fields 1 and 2 and each element of `secrets`
itself, narrowed to the stream's verified name, and never its bytes
(`provide.secret(c, i)`). A server that forwards the call to a real `tls.send_secret`, with
the same `wire`, the same `marks` and the narrowed secrets in order, passes that real
stream's checks again.

Failure after a partial send is different from `send_pair`. On `TimedOut`, `Aborted` or
a transport error after some bytes were committed, the half is **spent**: every later
send on it gives `Reset`. The reason is that the caller cannot resume in the middle of
bytes it cannot read. A failure before any byte was committed leaves the half usable.

[HTTP-17](http.md#http-17-client-request-bodies) specifies the HTTP client's use of this sink.

**The MAC sink.** `secret.hmac_sha1`, `secret.hmac_sha256`, `secret.hmac_sha384`
and `secret.hmac_sha512` use a secret as an HMAC key without sending it. The runtime computes from run-owned
memory and returns a 20-, 32-, 48- or 64-byte inline tag. The corresponding
`secret.verify_hmac_sha1`, `secret.verify_hmac_sha256`, `secret.verify_hmac_sha384`
and `secret.verify_hmac_sha512` verify full-length tags in constant time. They return `Ok(false)` for a tag of any
other length. Signing requires `mac` and verification requires `mac` or `verify`.
Without the use, the result is `Denied` before issue. A tag over chosen data is a signing
oracle wherever it is sent, which is why the use must be granted.

`secret.jws_hmac_sign` and `secret.jws_hmac_verify` have the same use requirements.
They enforce RFC 7518 §3.2 in the provider. A key shorter than its algorithm's tag
gives `ShortKey` without computing a MAC. The JWS signing sink returns a 64-byte
inline result padded with zeros after the tag.

An authorized call takes one step for the call and the work steps of `data`, its
algorithm's weight and one per quantum or part ([MEM-30](budgets.md#mem-30-step-bounds)), charged before issue. No operation waits, and each is `noalloc`. The tag, verdict or JWS key-size
refusal is a delivery at the replay point. The recording contains the designation,
policy and public arguments, plus that delivery.
[HMAC API](../../core/std/api/hmac.md#secret-keys).
[CAP-8](capabilities.md#cap-8-the-replay-point).

**Key operations.** `wrap` and `unwrap` bind a secret's bytes and policy under a
key-encryption key (KEK). `sign` returns a signature. `sign_key` and `sign_key_from_seed`
make signing keys, and `public_key` returns a signing key's public half (signing keys,
below).

A secret is **opaque** when the program never held its bytes. Entry grants,
terminal input from `stdin.read_secret`, fetched keys (TLS-7) and keys `sign_key`
generates with a host `Random` (TLS-8) are opaque, as is the Secret `agree` makes from a
host share (TLS-8). Sealed secrets, keys `sign_key` generates with a virtual `Random` and
the Secret `agree` makes from a virtual share are non-opaque. A derived secret inherits
its parent's opacity, a key from `sign_key_from_seed` inherits its seed's, and an
unwrapped secret is opaque only when both the authenticated payload and the KEK are opaque.
Wrapping an opaque secret under a non-opaque KEK gives `Denied` because the
program could open the blob itself.

`wrap(kek, s, out)` appends to the spare capacity of `out` the blob

```text
[2 known or 3 opaque] [len(policy) u32 LE] [policy] [salt 32] [ciphertext len(s)] [tag 16]
```

and answers its length, `1 + 4 + len(policy) + 32 + len(s) + 16`. `policy` is the
canonical text of `s`'s policy. The construction is ChaCha20-Poly1305 (RFC 8439) under a
key derived per blob: HKDF-SHA512 (RFC 5869) with the 32 random salt bytes as salt, the KEK
as input keying material and `hirsel secret.wrap 2 chacha20-poly1305` as info. The nonce
is twelve zero bytes. The fresh salt separates the keys for independent wraps.
The associated data is `hirsel secret.wrap 2`, a zero byte, then every header byte
before the ciphertext, including the payload provenance tag, policy length, policy and salt.

`unwrap(kek, blob, uses)` opens a blob under `kek` and answers a new designation with one
holder, policy `uses` and the opened bytes. `uses` must be within the policy the blob
binds: each use of `uses` is permitted by the bound uses, and each of its `tls_send`
patterns is covered by one bound pattern (TLS-3 subset), so an unwrap can narrow but never
widen. The check runs after the tag is verified, on the authenticated policy. Unwrapping
admits `round_up_8(pattern_bytes + len + 32)` before issue, as `seal` does, where `len` is
the plaintext length the blob's header implies (0 for a blob too short for one). A failure
refunds it. On success it is the new secret's seal charge: it is refunded when the last
designation of the unwrapped bytes is released, and the bytes are zeroed then.
The host keeps opened bytes in a bounded per-run cache keyed by the KEK's designation, the
blob's SHA-256 and the canonical `uses` text, so a repeated unwrap of the same blob under the
same designation opens nothing and parses nothing; it still answers a new designation and
admits its own charge. A cache entry, and any compiled `tls.accept` identity built from it
(TLS-9), is released when the KEK's designation is released or the entry is evicted, and the
bytes are zeroed once neither the cache nor any designation holds them.

`sign(key, alg, r, msg, mut out)` appends the signature of `msg` to the spare of `out` and answers its
length. The key's bytes are a PKCS#8 private key (RFC 5958), given by the grant or the
seal, and `sign(<alg>)` in its policy fixes the algorithm:

| `alg` | scheme | key | signature |
| --- | --- | --- | --- |
| `Ed25519` | Ed25519 (RFC 8032 §5.1) | PKCS#8 v1 or v2 with the RFC 8410 OID | 64 bytes |
| `P256` | ECDSA over P-256 with SHA-256 (JWS `ES256`). Host `Random` supplies fresh randomness. Virtual `Random` selects RFC 6979 | PKCS#8 with an RFC 5915 EC key | 64 bytes, `r ‖ s` |
| `Rs256` | RSASSA-PKCS1-v1_5 with SHA-256 (RFC 8017 §8.2, JWS `RS256`) | PKCS#8 RSA key with a modulus of 2,048 through 4,096 bits, the range the signing provider accepts | the modulus length |
| `MlDsa65` | ML-DSA-65 hedged signing: `ML-DSA.Sign` (FIPS 204 Algorithm 2) with the empty context, that is `ML-DSA.Sign_internal(sk, 00 00 ‖ msg, rnd)` with `sk` from `ML-DSA.KeyGen_internal(ξ)`. The 32-byte `rnd` comes from `r` (TLS-8) | the 54-byte seed form, exactly (signing keys, below) | 3309 bytes, as `mldsa65.verify` takes them ([core cryptography](core-crypto.md#ml-dsa-65)) |

The results, decided in this order:

- `Denied` before issue, with no effect: the key lacks `wrap` (for `wrap` and `unwrap`) or
  the `sign(<alg>)` for `alg`, or `wrap` would put an opaque secret under a KEK that is
  not, or `wrap`'s `s` holds an import use (TLS-8: an unwrap would make fresh bytes that a
  second import could use).
- `Invalid` before issue: `uses` is not a policy, or `unwrap`'s `uses` holds an import use
  (TLS-8). A program that holds a KEK's bytes can write a blob binding any policy, so this
  is checked on `uses`, not left to `wrap`'s refusal.
- `Capacity(c)` before issue: `unwrap`'s admission is refused, with the requested charge
  and the space available.
- `Invalid`: a KEK shorter than 32 bytes, or a signing key that is not PKCS#8 for `alg`.
- `Tampered`: the blob is not one this KEK wrapped, unaltered. A bad version, header or
  tag, a different KEK and any changed byte give the same answer, and nothing more.
- `Denied`: `unwrap`'s `uses` is not within the bound policy.
- `Capacity(c)`: the blob or signature does not fit the spare of `out`, with its length
  as `requested` and the spare as `available`; nothing is appended.

The last four are deliveries. Wrapping and unwrapping pass the replay point
([CAP-8](capabilities.md#cap-8-the-replay-point)). Signing follows TLS-8's rule
for the key and `Random`. A recording keeps provider outputs and designation origins.
A replay delivers the recorded blob, signature or designation from the tape
([recording](../recording.md#credentials)). An unwrapped secret is designated by the order
of its unwrap among the run's unwraps; on replay it has no bytes, like a grant, and every
use of it replays from the recording. Its charge follows CONC-15 as a seal's does: it is
paid by the limit current at the unwrap, and when that unit ends while the secret is
held, in it or in another unit, the charge stays with the unit's owner until the release.

**Fleet ticket keys.** `secret.ticket_key` draws 32 bytes with a host Random and
returns an opaque Secret whose sole use is `tls_ticket`. A virtual Random gives
`Denied`. A grant with this use requires exactly 32 bytes. Guest `seal` refuses
the use with `Invalid`. Storing or retrieving a ticket key with `wrap` or
`unwrap` requires a KEK whose original host grant authorizes only `wrap`.
Narrowing a broader grant to `wrap` still gives `Denied`. An unwrap requesting this use requires a 32-byte wrapped payload.

`ticket_seal` and `ticket_open` require an opaque ticket key. Seal requires an opaque PSK
with the exclusive TLS-8 hash use and the corresponding 32 or 48 bytes.
Missing authority gives `Denied` and an incorrect key length gives `Invalid`.
The host encrypts the PSK and the caller's metadata together. Open authenticates
the caller's scope and the whole ticket before appending metadata or issuing a
PSK designation. The designation retains its original hash use. A changed scope,
wrong ticket key or damaged ticket gives `Tampered`. A short output carrier gives
`Capacity` and every refusal leaves the output untouched.

A ticket starts with the first 16 bytes of SHA-256 of the fleet key, a one-byte
kind (32 or 48 for the PSK length, 0 for a TLS-9 server session), and a fresh
32-byte host salt. HKDF-SHA256 uses that salt, the fleet key and the ASCII info string
“hirsel tls ticket v1” to derive a ChaCha20-Poly1305 key. The nonce is all zero.
The associated data is SHA-256 of the fixed-length header followed by the scope.
The tag follows the ciphertext. Replay records the minted key and opened PSK by
designation. Seal delivers only the ciphertext and open delivers only the
authenticated metadata and designation. The server handshake delivers neither key.

**Signing keys.** `sign_key` and `sign_key_from_seed` make a key's PKCS#8 document and
designate it, and `public_key` reads one. Each algorithm has one document form that they make
and one public-key form, the key input of its core verifier:

| `alg` | document made | public key |
| --- | --- | --- |
| `Ed25519` | 48 bytes, RFC 8410 PKCS#8 v1: the prefix `30 2e 02 01 00 30 05 06 03 2b 65 70 04 22 04 20`, then the 32-byte secret key of RFC 8032 §5.1.5 | 32 bytes, the encoding of `A` (RFC 8032 §5.1.5) |
| `P256` | 138 bytes, PKCS#8 v1 holding an RFC 5915 `ECPrivateKey` with the 32-byte scalar and its 65-byte public point (TLS-8) | 65 bytes, `04 ‖ X ‖ Y` |
| `MlDsa65` | 54 bytes, RFC 9881's seed form (below) | 1952 bytes, `pkEncode(ρ, t1)` of `ML-DSA.KeyGen_internal(ξ)` |
| `Rs256` | none | the DER `RSAPublicKey` of the key's modulus and public exponent (RFC 8017 Appendix A.1.1), as an X.509 `subjectPublicKey` holds it |

An ML-DSA-65 key's bytes are exactly the 54 bytes

```text
30 34 02 01 00 30 0b 06 09 60 86 48 01 65 03 04 03 12 04 22 80 20  then ξ, 32 bytes
```

PKCS#8 v1 (RFC 5958 version 0), the algorithm `id-ml-dsa-65` (2.16.840.1.101.3.4.3.18) with no
parameters, and a private key holding RFC 9881's `seed` choice, `[0]` with 32 bytes, with no
attributes and no public key. DER leaves that value no other encoding, so every other document
is `Invalid` for `MlDsa65`, among them the `expandedKey` and `both` choices, a version 1
document, one with attributes or a public key, and any BER variant. The seed is the whole key:
`ML-DSA.KeyGen_internal(ξ)` makes the rest, so no stored expansion can disagree with it, and no
private key outside FIPS 204's coefficient ranges can be given to the signer.

`sign_key(alg, r, uses, mut public)` generates a key for `alg` from `r` (TLS-8's draws),
designates its document with policy `uses`, and appends its public key to the spare of
`public`. The results, in this order:

- `Invalid` before issue: `alg` is `Rs256`, since Hirsel signs with RSA keys it is given and
  makes none; or `uses` is not a policy whose set of uses is `{sign(<alg>)}`, or for `Ed25519`
  and `P256` `{sign(<alg>), tls_serve}`, in any order. The second makes a key that signs its
  own certificate and then serves it ([TLS-9](#tls-9-server-handshake)), which serves no
  ML-DSA-65 key.
- `Capacity(c)` before issue: `public`'s spare is shorter than the public key, with that
  length as `requested`.
- `Capacity(c)` before issue: the current limit refuses the document charge (TLS-8).
- The draws, then the designation and the public key appended to `public`.

`sign_key_from_seed(alg, seed, uses, mut public)` makes the key for `alg` whose secret is the
bytes of `seed`: for `Ed25519` the 32-byte secret key of RFC 8032 §5.1.5, for `MlDsa65` the
`ξ` of `ML-DSA.KeyGen_internal`. Those are the algorithms whose whole key is a function of 32
bytes. It designates the document with policy `uses` and appends the public key to the spare of
`public`. The results, in this order:

- `Invalid` before issue: `alg` is `P256` or `Rs256`, or `uses` is not one of the policies
  `sign_key` takes for `alg`.
- `Denied` before issue: `seed` does not permit `seed(<alg>)` for `alg`.
- `Capacity(c)` before issue: `public`'s spare is shorter than the public key, or the current
  limit refuses the document charge, as for `sign_key`.
- `Invalid` as a delivery: the bytes of `seed` are not exactly 32 bytes long. This tells the
  holder whether the length is 32 and nothing else about it.
- The new designation, with one holder and policy `uses`, and the public key appended to
  `public`.

The key is a child of the seed: its opacity, frames and replay are `derive_hmac_sha256`'s. A
recording holds the seed's designation, `alg`, the child policy and `public`'s spare, and the
delivery holds the public key and the child's origin, never the bytes of either secret; replay
makes the child designation without key material and appends the delivered public key. A
`seed(<alg>)` grant confers the authority of every key its holder makes from it: a holder can
make the key under `sign(<alg>)` and sign with it, as a `kdf` grant confers MAC authority over
its children.

`public_key(key, alg, mut out)` appends the public key of `key`'s document for `alg` to the
spare of `out` and answers its length. The results, in this order:

- `Denied` before issue: `key` does not permit `sign(<alg>)` for `alg`.
- `Invalid`: the bytes of `key` are not a document `sign` takes for `alg`.
- `Capacity(c)`: the public key does not fit the spare of `out`, with its length as
  `requested`; nothing is appended.

The last two are deliveries. `public_key` takes no `Random`, and it passes the replay point
exactly when `key` has no bytes on replay (TLS-8); otherwise it is computed again on replay.

**The HMAC derivation sink.**

```hirsel core
pub fn derive_hmac_sha256(s: Secret, key_prefix: Bytes, data: Bytes, uses: String) -> Result[Secret, SecretError]
```

The HMAC key is `key_prefix` followed by the bytes of `s` and the message is
`data`. The 32-byte HMAC-SHA256 result becomes a sealed child under the
derivation rule below.

The call never waits. A successful result passes the replay point. A recording
holds the parent designation, the child policy, `key_prefix` and `data`, and a
success delivery. Replay makes the child designation without key material.
The runtime zeroes derived bytes when their last designation is released.

**The digest derivation sink** ([TURN-5](turn.md#turn-5-long-term-credentials-and-secrets)).
`derive_digest(s, alg, prefix, inner, suffix, uses)` keeps
`H(prefix ‖ enc(bytes of s) ‖ suffix)` as a new sealed secret, `H` being MD5 or SHA-256 and
`enc` the identity (`Raw`) or padded base64 (`Base64`). It is under the derivation rule
below, with `digest` on the parent, and its charges, frames and replay are
`derive_hmac_sha256`'s.

**The Base64 derivation sink.**

```hirsel core
pub fn derive_base64(s: Secret, prefix: Bytes, suffix: Bytes, uses: String) -> Result[Secret, SecretError]
```

`derive_base64` keeps the padded Base64 ([RFC 4648 §4](https://www.rfc-editor.org/rfc/rfc4648#section-4))
of `prefix ‖ bytes of s ‖ suffix` as a new sealed secret. With `prefix` a user name and a
colon and `suffix` empty, the child is the credentials of HTTP Basic authentication
([RFC 7617 §2](https://www.rfc-editor.org/rfc/rfc7617#section-2)), which `tls.send_secret`
writes after `Authorization: Basic `. The child is the parent in another spelling, which
whoever reads it decodes, so the derivation rule below does not govern it. The child
goes where the parent may and no further. The results, in this order:

- `Invalid` before issue, with no effect: `prefix` and `suffix` together are over 1024
  bytes; `uses` is not a policy, holds a use other than `tls_send` and `redact(<max>)`, or
  its `tls_send` patterns are not within the parent's, as `narrow` requires; `uses` holds
  `redact(m)` and the parent holds no `redact`, or holds `redact(k)` with
  `m < 4 × ⌈(len(prefix) + k + len(suffix)) / 3⌉`. That number is the longest child a
  parent of class `k` can give, so the check uses public numbers only and the child fits
  its class.
- `Capacity(c)` before issue: the caller's current limit refuses the child's storage. Every
  child is charged as the longest one, 4096 bytes, so the charge tells nothing about the
  parent's length.
- `Invalid` as a delivery when the parent's bytes are longer than 2048. This tells the
  holder that the secret is longer than 2048 bytes and nothing else about it.
- The new designation, with one holder and policy `uses`.

The parent needs no use of its own: a holder that may send the parent to a host may send
that host any spelling of it, and one that may redact it may redact any spelling. The call
takes one step and never waits. Its frames, replay and opacity are `derive_hmac_sha256`'s:
a recording holds the parent designation, the child policy, `prefix` and `suffix`, and
never the bytes of either secret.

**The long-key rules.** HMAC-SHA256 ([RFC 2104](https://www.rfc-editor.org/rfc/rfc2104)
§2) replaces a key longer than its 64-byte block with the key's SHA-256, so `SHA-256(P ‖ s)`
is the key `derive_hmac_sha256(s, P, …)` uses when `P ‖ s` is over 64 bytes. Two rules
keep that digest from a holder not granted it: `derive_digest` with `Raw` and `Sha256` and
both `prefix` and `suffix` empty is `Invalid` before issue; and `derive_digest` needs
`digest`, so a secret granted `kdf` alone, of any length, never becomes a MAC key and its
children stay sealed. A digest's child holds neither `digest` nor `kdf`: a digest of a digest
under the two HMAC pads is HMAC-SHA256 with the secret as its message, which is HKDF's PRK,
and `derive_hmac_sha256` on that first digest with the outer pad as `key_prefix` hashes the
same long key.
`derive_hmac_sha256` takes a key of any length, so SigV4 secret keys of any length derive.

**The HKDF and Argon2id derivation sinks.**

```hirsel core
pub fn derive_hkdf_sha256(s: Secret, salt: Bytes, info: Bytes, len: u64, uses: String) -> Result[Secret, SecretError]
pub fn derive_argon2id(s: Secret, salt: Bytes, cost: Argon2Cost, len: u64, uses: String) -> Result[Secret, SecretError]
```

`derive_hkdf_sha256` applies [RFC 5869 §§2.2–2.3](https://www.rfc-editor.org/rfc/rfc5869#section-2.2)
with SHA-256, `salt`, the bytes of `s` as input keying material, `info` and output length `len`.
`derive_argon2id` applies [core Argon2id](core.md#argon2id) with `s` as its password,
`salt`, empty secret value and associated data, `cost` and `len`. Each returns its
output as a new sealed secret.

**The derivation rule.** It governs `derive_hmac_sha256`, `derive_digest`,
`derive_hkdf_sha256` and `derive_argon2id` alike, and not `derive_base64`, whose rule is
its own (above). The results, in this order:

- `Invalid` before issue, with no effect: the parent does not permit `kdf` (`digest` for
  `derive_digest`); `uses` is not a policy, or holds a use outside `mac`, `verify`, `kdf`,
  `digest`, `aead(<alg>)` and `open(<alg>)`;
  `len` is below the 16-byte HKDF security floor or above `255 × 32` bytes, 255
  SHA-256 outputs (RFC 5869 §2.3); or, for
  Argon2id, any of `argon2.id`'s `Params` checks fails, `key` and `data` being empty; or,
  for `derive_digest`, `Raw` with `Sha256` and both `prefix` and `suffix` empty, or `uses`
  holding `digest` or `kdf`.
- For Argon2id only, its steps: one for each block compression, taken at the call before
  issue exactly as `argon2.id` takes them ([MEM-30](budgets.md#mem-30-step-bounds)). If
  the current bound has fewer left, the call raises `OutOfTime` there, having admitted and
  derived nothing.
- `Capacity(c)` before issue: the caller's current limit refuses the child's storage,
  `round_up_8(len + 32)` bytes, or for Argon2id the `1024 × m′` bytes of working memory,
  admitted together. Nothing is derived.
- For Argon2id only, `Invalid` as a delivery when the parent's bytes are longer than
  `2^32 − 1`, the longest password RFC 9106 allows.
- The new designation, with one holder and policy `uses`.

The working memory holds blocks computed from the password; the runtime zeroes it before
it refunds it, at the delivery. A child is opaque exactly when its parent is (key
operations, above). The child set leaves out `tls_send`, `tls_serve`, `sign`, `seed`, `wrap`, the
import uses, `mtls_client_id` and `store_restore`: a derived key is a fresh symmetric key, which no peer knows as a
credential and which is neither a PKCS#8 private key nor a signing seed, and a KEK comes from a grant or a seal so
its custody is decided where it is made; an import key comes only from outside the run
(TLS-8). A derived key's length is the caller's `len`, so
`aead(chacha20-poly1305)` and `aead(aes256-gcm)` children need `len = 32` and
`aead(aes128-gcm)` children `len = 16`; any other length is refused at use (the AEAD sink).

The HKDF floor prevents searching a child's key one output byte at a time through
MAC children or grandchildren. HMAC zero-padding still makes equal tags observable
for children of lengths `n` and `n + 1` through one hash block when the added byte is zero.

Charges are the rule's: one step per call, plus Argon2id's block steps, and the admissions
above. HKDF's work is bounded by `len`, which the rule bounds, and by the lengths of `salt`
and `info`, which a limit bounds, so it takes one step whatever they are, as
`sha256.blocks` does. Neither call waits. A successful result passes the replay point
([CAP-8](capabilities.md#cap-8-the-replay-point)). A recording holds the parent
designation, the child policy, `salt`, `info` or `cost`, `len` and the success delivery,
and never the parent's or the child's bytes. Replay makes the child designation without
key material, and a later use of it replays from the recording, as for
`derive_hmac_sha256`.

HKDF, HMAC and Argon2id over the parent's bytes run with no branch or memory index that
depends on them, except Argon2id's data-dependent addressing after its first half pass,
which RFC 9106 §3.4 designs in.

**The AEAD sink.**

```hirsel core
pub type AeadAlg = ChaCha20Poly1305 | Aes128Gcm | Aes256Gcm
pub type Nonce = Public(Bytes) | Sealed(Secret, u64)
pub fn aead_seal(key: Secret, alg: AeadAlg, nonce: Nonce, aad: Bytes, plain: Bytes, mut out: Bytes) -> Result[u64, KeyError]
pub fn aead_open(key: Secret, alg: AeadAlg, nonce: Nonce, aad: Bytes, sealed: Bytes, mut out: Bytes) -> Result[u64, KeyError]
```

The sealed nonces section below describes both `Nonce` arms.

`aead_seal` encrypts `plain` and authenticates it with `aad` under the secret as key, and
appends to the spare of `out` the ciphertext followed by the 16-byte tag, answering
`len(plain) + 16`. `aead_open` takes `sealed` in that layout, checks the tag over `aad`
and the ciphertext, and only when it holds appends the plaintext, answering
`len(sealed) − 16`.

| `alg` | construction | key | nonce | tag | longest `plain` |
| --- | --- | --- | --- | --- | --- |
| `ChaCha20Poly1305` | [RFC 8439 §2.8](https://www.rfc-editor.org/rfc/rfc8439#section-2.8) | 32 bytes | 12 bytes | 16 bytes | `2^38 − 64` bytes |
| `Aes128Gcm` | GCM ([NIST SP 800-38D](https://csrc.nist.gov/pubs/sp/800/38/d/final)) with AES-128 | 16 bytes | 12 bytes | 16 bytes | `2^36 − 32` bytes |
| `Aes256Gcm` | GCM with AES-256 | 32 bytes | 12 bytes | 16 bytes | `2^36 − 32` bytes |

The table fixes the supported key, nonce and tag lengths. The sink appends only
to capacity supplied by the caller.

**Nonces.** A nonce derived from key material is a sealed nonce (below; specified, not
built). The caller must use a fresh nonce for each seal under the same key.
The sink keeps no reuse state. Use a counter stored with the key or draw the nonce
with `host.random`, using at most `2^32` random nonces per key under
[NIST SP 800-38D §8.3](https://csrc.nist.gov/pubs/sp/800/38/d/final).
Beyond that limit derive a fresh key per message or batch with HKDF and a fresh salt.
A nonce is public to the peers, and AES-GCM and ChaCha20-Poly1305 protect nothing by
keeping it from the program. A nonce that is a function of a secret, such as RFC 8188's
`NONCE` under an `agree` value, is sealed for another reason: no derivation returns a
readable prefix of its output, because that prefix is also a prefix of a key.

The results, decided in this order:

- `Denied` before issue, with no effect: `aead_seal`'s key lacks `aead(<alg>)`, or
  `aead_open`'s key lacks both `aead(<alg>)` and `open(<alg>)`, for `<alg>` the spelling of
  `alg`. The policy fixes the algorithm, as `sign(<alg>)` does, so one key is never used
  with two constructions.
- `Invalid` before issue: `nonce` is not 12 bytes; `plain` is longer than `alg`'s longest,
  or `sealed` is longer than that plus 16.
- `Capacity(c)` before issue: the result does not fit the spare of `out`, with its length
  as `requested` (`len(plain) + 16` for a seal; `len(sealed) − 16` for an open, or 0 when
  `sealed` is shorter than 16) and the spare
  as `available`; nothing is appended.
- `Invalid`: the key's length is not `alg`'s. Like `wrap`'s KEK check, this tells the
  program only whether the length matches, which the grant's author chose.
- `Tampered`, `aead_open` only: `sealed` is shorter than 16 bytes, or the tag does not
  verify. A wrong key, nonce, `aad`, ciphertext byte or tag byte gives the same answer, and
  nothing more. The comparison takes constant time. Nothing is appended and no
  unverified plaintext reaches the program.

The last two are deliveries. Each operation is a provider operation
([CAP-5](capabilities.md#cap-5-provider-operations)), as the MAC sink is: its issue and its
delivery pass the replay point. The issue holds the key's designation, `alg`, `nonce`,
`aad` and `plain` or `sealed`; the delivery holds the appended bytes or the refusal. A
recording never holds the key. A replay, whose key has no bytes behind it, delivers the
recorded result. A recording of `aead_open` holds the plaintext it opened, so it is as
sensitive as that plaintext, as a recording of received TLS plaintext is. To keep opened
bytes sealed, store them with `wrap` and open them with `unwrap`, which give a `Secret`.

**Charge and timing.** An AEAD call never waits and is `noalloc`. After preflight
refusals and before work, it charges the call step and the MEM-30 work steps for
the combined length of `aad` and `plain` or `sealed`. Key state is run-owned.
Timing and memory addresses are independent of key and plaintext values. Time may
depend on public input lengths. Every CPU gives the same result.
[MEM-30](budgets.md#mem-30-step-bounds).

**Sealed nonces.** Some protocols derive the AEAD nonce from the
key material and never transmit it: RFC 8188 content coding
([§2.3](https://www.rfc-editor.org/rfc/rfc8188#section-2.3)) and the web push built on it
([RFC 8291 §3.4](https://www.rfc-editor.org/rfc/rfc8291#section-3.4)), HPKE
([RFC 9180 §5.2](https://www.rfc-editor.org/rfc/rfc9180#section-5.2)) and TLS 1.3
([RFC 8446 §5.3](https://www.rfc-editor.org/rfc/rfc8446#section-5.3)). Such a nonce is 12
HKDF output bytes, which is below the derivation floor, and it cannot be program bytes:
HKDF output is a prefix stream, so 12 bytes derived with a key's `salt` and `info` are that
key's first 12 bytes. A derived nonce is therefore a sealed secret that only the AEAD sink
takes. No `Bytes` nonce parameter remains, and a caller with a public nonce passes
`Public(nonce)`.

- **The two sources.** `Public(b)` is a nonce the program holds: one it drew, counted or
  read from the wire. Its bytes are `b`. `Sealed(s, seq)` is a nonce the program does not
  hold. Its bytes are the bytes of `s` with `seq` XORed, big-endian, into bytes 4..11. A
  `seq` of 0 is the bytes of `s` unchanged, which is the single-record case of RFC 8291.
- **The sequence XOR.** It is the construction of RFC 8188 §2.3 for a record sequence
  number below `2^64`, of RFC 8446 §5.3, of RFC 9001 §5.3 and of RFC 9180 §5.2, and it is
  the counter field of the TLS-8 profile table, at the same bytes. It is part of the sealed
  arm because the program cannot XOR bytes it does not hold, and a derivation per record
  would admit a designation per record. A `Public` nonce has no `seq`: the program XORs
  its own bytes.
- **The use.** `nonce(<alg>)` permits a secret as the `Sealed` nonce of `aead_seal` and
  `aead_open` with `<alg>`, and nothing else. It stands alone, as an import use does: a
  policy holding it holds no other use, a second `nonce` use included, and is otherwise
  `Invalid` wherever a policy is given. So a nonce is never a MAC key, a derivation parent,
  an AEAD key or bytes for `tls.send_secret`. The canonical text writes it after the `open`
  uses and before `wrap`. `narrow` keeps it when both policies hold it for the same `<alg>`.
- **Derivation.** `derive_hkdf_sha256` alone adds `nonce(<alg>)` to its child set. When
  `uses` is `nonce(<alg>)`, `len` must be exactly the algorithm's nonce length, 12 for all
  three; any other `len` is `Invalid` before issue. Every other `uses` keeps the 16-byte
  floor. `derive_hmac_sha256`, `derive_digest`, `derive_argon2id`, `derive_base64`,
  `sign_key_from_seed` and `agree` refuse `uses` holding a `nonce` use as `Invalid`. The child admits `round_up_8(12 + 32)` bytes and is opaque
  exactly when its parent is, by the derivation rule.
- **Other origins.** A grant, `seal` and `unwrap` take the policy as they take any other,
  and `wrap` wraps such a secret under its usual rules. A nonce the program sealed is not
  opaque and gives what `Public` gives.
- **Results.** The sink's order above gains three cases. `Denied` before issue: the
  `Sealed` secret lacks `nonce(<alg>)` for the call's `alg`. `Denied` before issue: the
  `Sealed` secret is opaque and the key is not (below). `Invalid` as a delivery, with the
  key's length check: the `Sealed` secret's length is not `alg`'s nonce length, which a
  derived nonce's always is. A `Public` nonce that is not 12 bytes stays `Invalid` before
  issue.

**Nobody reads a sealed nonce.** No operation returns its bytes, and its use permits no
sink but the AEAD nonce position. Three rules close the routes through that position:

- **An opaque nonce needs an opaque key.** Under a key the program knows, the nonce is
  computable from the output: AES-GCM's first keystream block is the cipher applied to
  `nonce ‖ 0x00000002`, which the key inverts. So `Sealed(s, _)` with `s` opaque and a key
  that is not opaque is `Denied`, as `wrap` denies an opaque secret under a KEK that is
  not. Without this rule the call would be a 12-byte HKDF-to-`Bytes` operation, and a
  nonce derived with a content key's `salt` and `info` would release 12 of that key's bytes.
- **No keyed digest of it.** The use stands alone and joins no other derivation's child
  set, so no tag over a 12-byte child exists to search offline.
- **What remains is one comparison per call.** Under an opaque key, a seal with a
  `Sealed` nonce and a seal with a guessed `Public` nonce give equal output exactly when
  the guess is right. Each guess is one charged AEAD call against 96 unknown bits, and
  nothing checks a guess offline. This is the bound a sealed nonce has, and it is below
  the 128 bits the floor gives every other child.

**Reuse.** The sink keeps no reuse state for either source. Sealing twice with one key,
one sealed nonce and one `seq` repeats the nonce, as sealing twice with one `Public` nonce
does. The caller counts `seq`, and derives the key and the nonce again, with a fresh salt,
for each message ([RFC 8188 §4.3](https://www.rfc-editor.org/rfc/rfc8188#section-4.3)). A protocol whose labels a TLS-8 schedule holds uses that
schedule instead: its sealers are move-only and refuse a repeated or lower counter. The
schedules are not the route for other protocols because each fixes its protocol's labels
and stages, so RFC 8188 and every later protocol would need a profile of its own in core.
The sink is the layer for protocols core does not name, and it takes the schedules'
nonce construction without their ledgers, as it takes no reuse state for `Public` nonces.

**Recording and timing.** The issue holds `Public`'s bytes, or the `Sealed` secret's
designation and `seq`, never a sealed nonce's bytes. A replay delivers the recorded
result. Timing and memory addresses are independent of a sealed nonce's bytes.

**RFC 8291, end to end.** With `ecdh` the `kdf` secret that `secret.agree` makes of the
application server's share and `ua_public` (TLS-8), the sender of
[Appendix A](https://www.rfc-editor.org/rfc/rfc8291#appendix-A) makes three derivations
and one seal. `derive_hkdf_sha256` performs HKDF-Extract and HKDF-Expand in one call, so
the RFC's `PRK_key` and `PRK` never exist as values.

| RFC 8291 value | operation |
| --- | --- |
| `IKM` | `derive_hkdf_sha256(ecdh, auth_secret, "WebPush: info" ‖ 0x00 ‖ ua_public ‖ as_public, 32, "kdf")` |
| `CEK` | `derive_hkdf_sha256(ikm, salt, "Content-Encoding: aes128gcm" ‖ 0x00, 16, "aead(aes128-gcm)")` |
| `NONCE` | `derive_hkdf_sha256(ikm, salt, "Content-Encoding: nonce" ‖ 0x00, 12, "nonce(aes128-gcm)")` |
| the record | `aead_seal(cek, Aes128Gcm, Sealed(nonce, 0), "", plaintext ‖ 0x02, mut out)` |

The header, `salt ‖ rs ‖ idlen ‖ as_public`, is public bytes the program writes. These
four calls were checked against Appendix A's values with an independent HKDF and AES-GCM:
they give its `IKM`, `CEK`, `NONCE` and 58-byte ciphertext, and `Sealed(nonce, 1)` opens
the second record of [RFC 8188 §3.2](https://www.rfc-editor.org/rfc/rfc8188#section-3.2).
From a host share the whole chain is opaque: the agreed value, `IKM`, `CEK` and `NONCE`
are never program bytes, and the opaque nonce meets an opaque key.

**Build slices.**

1. **The use and the HKDF length rule.** The policy grammar, canonical text, `narrow` and
   the stand-alone rule gain `nonce(<alg>)`, and `derive_hkdf_sha256` takes `len = 12`
   under it alone. Law, as cases in `kd2_length_floor` of
   [HKDF vectors](../../core/core/tests/hkdf_vectors.hirsel): only a stand-alone `nonce`
   use lifts the floor, and only to 12. A 12-byte `nonce(aes128-gcm)` child issues; 12
   bytes under `mac`, 11 and 16 bytes under `nonce(aes128-gcm)`, and
   `nonce(aes128-gcm) mac` at either length are `Invalid`, as is a `nonce` child of
   `derive_hmac_sha256`. The oracle is this section. The bug it catches is a short child
   that a MAC can read, review 2452's byte search.
2. **`Nonce` and the sealed arm.** `aead_seal` and `aead_open` take `Nonce`, every caller
   passes `Public`, the `Bytes` form is deleted, and the recording's canonical arguments
   carry the designation and `seq`, all in one landing. Laws:
   - In `agree_matches_rfc8291` of
     [the agreement laws](../../core/std/tests/secret_agree.hirsel), the literal `NONCE`
     becomes the derivation above, sealed with `Sealed(nonce, 0)`, to the RFC's ciphertext.
     In HKDF vectors, RFC 8188 §3.2's two records open with `seq` 0 and 1 to the RFC's
     plaintext. The oracle is the RFCs' bytes. They catch a wrong nonce length, a wrong
     extract or expand input and a `seq` that is not XORed.
   - In [the AEAD laws](../../core/core/tests/secret_aead.hirsel), AE1's RFC 8439 seal
     through `Sealed(n, 0x0102030405060708)`, with `n` the RFC's nonce XORed by hand with
     that `seq` at bytes 4..11, giving the RFC's ciphertext. It catches a wrong byte order
     or field position, which `seq = 1` cannot. In `ae5_policy`, a `Sealed` secret without
     `nonce(<alg>)`, or with another algorithm's, is `Denied`.
   - In [the AEAD replay laws](../../crates/hirsel-core-rt/src/tape/aead_tests.rs), a
     granted nonce under a program-sealed key is `Denied` with no frame, and under a
     granted key it seals, with an issue frame that holds the designation and `seq` and
     none of the nonce's bytes.

**Redaction.**

```hirsel core
pub opaque resource type Redactor
pub fn redactor(s: Secret) -> Result[Redactor, KeyError]
pub fn redactor_add(mut r: Redactor, s: Secret) -> Result[u64, KeyError]
pub fn redact(mut r: Redactor, chunk: Bytes, mut out: Bytes) -> Result[u64, KeyError]
pub fn redact_finish(mut r: Redactor, mut out: Bytes) -> Result[u64, KeyError]
```

A `Redactor` copies a stream of bytes and writes `***` in place of every occurrence of a
**needle** of the secrets it holds. The runtime builds the needles and the matcher from the
sealed bytes; the program never gets a needle, a needle's length or the count of needles.
A program scrubs with it what it relays from a process that was given the secret, such as
the output of a build step.

*Needles.* A secret's bytes are split into lines at each `\n` and `\r`. A line shorter
than 6 bytes is dropped, since it would match ordinary text. A line longer than 4096 bytes
is cut into **pieces** of 4096 bytes, each starting 4090 bytes after the one before, the
last ending at the end of the line; neighbouring pieces share 6 bytes. A shorter line is
one piece. Each piece gives these needles, and any of them shorter than 6 bytes is dropped
too:

| Needle | Bytes |
| --- | --- |
| raw | the piece |
| quote-trimmed | the pieces of the line without its first and last byte, when both are `"` or both are `'` |
| Base64 | for each of the three positions a piece can take in a three-byte group, the standard Base64 characters that the piece alone decides, without padding |
| JSON | the piece with `"` and `\` behind a `\`, bytes 8, 9 and 12 as `\b`, `\t` and `\f`, and every other byte below 32 as `\u00xx` in lower-case hex. `\n` and `\r` end a line, so they have no spelling here |
| URI | the piece with every byte outside `A-Z a-z 0-9 - . _ ~` as `%XX` in upper-case hex |
| XML | the piece with `&`, `<`, `>`, `"` and `'` as `&amp;`, `&lt;`, `&gt;`, `&quot;` and `&apos;` |
| shell | the piece with each `'` as `'\''`, as inside a single-quoted word |

A redactor takes a secret of any length class with at least one line of 6 bytes. The longest
needle is 6 × 4096 = 24576 bytes: JSON writes a control byte and XML a quote as six bytes,
and no encoder writes more for one byte. The spellings of a whole line's neighbouring
pieces overlap wherever the line occurs in one spelling, so a whole occurrence of a long
line becomes one `***`.

*Output.* Every byte of the stream that lies inside an occurrence of a needle is hidden.
Occurrences that overlap become one `***`; occurrences that only touch become one `***`
each. Every other byte is copied unchanged and in order. The output of a stream is
therefore the same however the stream is cut into `redact` calls.

*The release schedule.* A needle that ends at a later byte starts at most 24575 bytes
before the last byte read, so a byte is settled once 24575 bytes have been read after it.
The redactor holds back exactly the last 24575 bytes read, matched or not. A `redact` that
reads bytes `fed..end` of a stream settles bytes `max(0, fed − 24575)..max(0, end − 24575)`
and appends them to `out`, three bytes shorter or more for each occurrence among them.
`redact_finish` appends the held `min(end, 24575)` bytes likewise and ends the stream; the
next `redact` starts a new one with the same secrets. So the count a call returns differs
from the count for a stream with no secret in it only when a whole needle has occurred,
and the room a call needs is known from byte counts alone. The hold-back is the same for
every secret and every class, and it never releases early while no match is in progress,
so it tells the caller neither a needle's length nor a prefix of the secret.

*The oracle.* A holder of a `redact` secret can test a guess of a whole needle: it feeds the
guess and sees whether `***` comes back. That is the stated limit of redaction, and it is
why `redact` is a use that a grant or a seal must name. It confirms a whole piece of a line
of the secret in one of the spellings above and nothing shorter, so a secret made of several
short lines is confirmed line by line, and a secret with one line of high entropy is not
found this way. Redaction is not constant-time: a call's duration can depend on how far
the stream matches a needle. Its steps and its bytes do not.

*Results.* For `redactor` and `redactor_add`, in this order:

- `Denied` before issue, with no effect: the secret does not permit `redact`.
- `Invalid` before issue, for `redactor_add`: the redactor is inside a stream, having read
  bytes since its last finish. The held bytes were scanned without the new secret.
- The call's work steps ([MEM-30](budgets.md#mem-30-step-bounds)) for the class's needle
  bound `25 × (max + 6 × ⌊max / 4090⌋)` bytes, where `max` is the length class in the
  secret's policy: the pieces of a secret of that length hold at most `max` bytes and 6
  more for each piece boundary, and a piece byte spells at most 25 needle bytes over the
  needles above.
- `Capacity(c)` before issue, with no effect: the caller's current limit refuses the
  charge, 25 bytes for each byte of the class's needle bound (a matcher node and its
  linking slot), and for `redactor` 1024 bytes of the matcher's root and the 24576 bytes
  of the hold-back as well. The steps, the charge and `c` come from the class alone, so
  two secrets of one class cost the same whatever their lengths. Below 4090 the charge is
  therefore 625 bytes per class byte: `redactor` on `redact(2048)` is charged 1,305,600 bytes,
  and every secret a redactor holds pays its own class, so a `derive_base64` child added
  beside its parent costs its own, larger class again. A class too large for
  the host to reserve its matcher stops the run with `HostMemory`.
- `Invalid` as a delivery, with the charge refunded: the secret has no line of 6 bytes.
  This tells the holder that much about the secret; a redactor that took such a secret
  would pass it unredacted.
- The new `Redactor`, or for `redactor_add` the count of secrets the redactor now holds.

For `redact` and `redact_finish`:

- `Capacity(c)` before issue, with no effect: the spare capacity of `out` is below the
  bytes the call settles, counted as if no needle occurred.
- The call's work steps for the longer of `chunk` and the bytes it settles.
- The count of bytes appended to `out`.

No call waits. Each is a provider operation ([CAP-5](capabilities.md#cap-5-provider-operations)),
as the MAC sink is. A recording holds each secret's designation and policy,
`chunk` and the appended bytes, and never a secret's bytes; a replay, whose secrets have no bytes
behind them, builds no matcher and delivers the recorded output. A recording of a
redacted stream holds the stream before redaction, so it is as sensitive as that stream.
The redactor's charges are paid by the limit current at each call and are refunded when
the `Redactor` is dropped, which zeroes the matcher and the held bytes.

### TLS-6: SCRAM-SHA-256

```hirsel core
pub opaque resource type Scram
pub type ScramError = Denied | Transcript | Iterations | Binding | Net(NetError)
pub fn scram_sha256(mut w: WriteHalf, s: Secret, client_first: Bytes, server_first: Bytes, before: Bytes, after: Bytes, until: Until) -> Result[Scram, ScramError] waits
pub fn scram_final_len(w: WriteHalf, client_first: Bytes, server_first: Bytes) -> Result[u64, ScramError]
pub fn scram_verify(take c: Scram, server_final: Bytes) -> bool
```

The three `secret` operations implement SCRAM-SHA-256 with a `Secret` password.
RFC 5802 §3 and RFC 7677 §3 define the proof and server signature over the exact
transcript. The password, salted password, client key, stored key and server key
stay outside program memory. The proof goes only to the authorized stream.
The `Scram` retains the expected server signature and exposes only a verdict.
There is no general SCRAM-key or PBKDF2 accessor over a `Secret`.

The caller draws its nonce from `host.random`, sends its client-first message and
reads the server-first message. `scram_sha256` sends `before ‖ client-final-message ‖ after`.
This lets the caller supply protocol framing without obtaining the proof.
`scram_final_len` returns the exact client-final byte length after the same checks,
apart from the checks on the secret. The caller passes the received server-final
message to `scram_verify`.

**Checks.** These run in order before issue. Each refuses with no host effect and no step
beyond the call's own:

1. `w` must be a half of a TLS stream with a verified name (TLS-5, the sink's check 1), or
   the result is `Denied`.
2. A `tls_send` pattern of `s` must cover the stream's verified name, or the result
   is `Denied`. A granted secret on a `provide.net` half also gives `Denied` under
   TLS-5. `tls_send` is the only use needed.
3. The transcript is malformed: `Transcript`. `client_first` must be a GS2 header followed
   by `client-first-message-bare` (RFC 5802 §7):
   - The GS2 header is exactly `n,,`, `y,,` or `p=<cb-name>,,`. An authorization identity
     (`a=`) is refused.
   - The bare part is `n=<saslname>,r=<c-nonce>` and nothing after it. The `saslname` may be
     empty, as PostgreSQL sends it.
   - The nonce is one or more printable ASCII bytes other than `,` (0x21–0x7E without 0x2C).

   `server_first` must be `r=<nonce>,s=<salt>,i=<count>`, optionally followed by `,` and
   extensions:
   - It must not start with `m=`.
   - `<nonce>` must start with the exact `c-nonce` bytes and be strictly longer, with the
     same byte rule.
   - `<salt>` is padded standard base64 that decodes to at least one byte.
   - `<count>` is 1 to 10 decimal digits with no leading zero.
4. A count outside the SCRAM iteration floor and ceiling gives `Iterations`.
   Hirsel enforces a lower bound where RFC 7677 §3 gives a recommendation, and
   an upper bound on work requested by the peer.
5. The GS2 header is `p=` with a `cb-name` other than `tls-server-end-point`, or `w`'s
   stream has no binding value (TLS-1; an accepted stream never has one, TLS-9): `Binding`. `tls-unique` is undefined for TLS 1.3,
   and PostgreSQL offers only `tls-server-end-point`.

**Charge.** When the checks pass, the call takes one more step for each admitted
iteration, `<count>` steps in all, at the call and before issue
([MEM-30](budgets.md#mem-30-step-bounds)). If the current bound has fewer left, it raises
`OutOfTime` there, having derived and sent nothing. With no bound current, the steps use
nothing, as every step does. Slice ends among them fall at the call, before the
derivation. The call then admits 32 bytes of run-owned storage for the `Scram` from the
current limit, and a refusal raises `Capacity` with nothing sent. The storage is refunded
when the `Scram` is consumed or dropped, or at once when the operation fails, since no
`Scram` then exists. Nothing else is admitted.

**Issue.** Prepare the SCRAM password with SASLprep. For UTF-8 input
in the Unicode 3.2 repertoire, map the characters, normalize with NFKC, then
apply the prohibited-output and bidirectional checks to the normalized text.
For PostgreSQL interoperability, use the original bytes if the input is invalid
UTF-8 or contains an unassigned code point, or if preparation fails or yields
an empty password. [RFC 5802 §3](https://www.rfc-editor.org/rfc/rfc5802#section-3),
[RFC 4013 §2](https://www.rfc-editor.org/rfc/rfc4013#section-2),
[PostgreSQL SCRAM authentication](https://www.postgresql.org/docs/current/sasl-authentication.html).
Use the exact GS2 header and server-first bytes. For `p=`, channel-binding data
is the stream's binding value. For `n` and `y` it is empty. Compute and encode
the client-final message under RFC 5802 §§3, 5–7 with RFC 7677 §3's hash.
Only the expected server signature survives in the `Scram`. Hirsel gives no
wiping guarantee for discarded SCRAM crypto state.

Derivation at issue precedes the first send and cannot be cancelled partway.
A failed send gives `Net(e)` and spends the half if it committed any bytes (TLS-5).

**Verdict.** `scram_verify` consumes `c` and returns `true` exactly when `server_final` is
`v=` followed by 44 base64 characters that decode to the kept `ServerSignature`, then either
the end or `,` and extensions. The comparison runs in constant time. `e=<error>`, a wrong
signature, a wrong length or anything else gives `false`. It never waits or fails, and it
refunds the `Scram`'s storage. A client accepts the server, as RFC 5802 §5 requires, only
after `true`. Dropping a `Scram` unverified refunds it and reveals nothing.

**Virtual streams.** A SCRAM exchange on a TLS half of `provide.net` with a sealed `Secret`
runs the checks and the derivation above in the runtime, which holds the sealed bytes. The
bytes go to the server as ordinary `Send` calls on the half: the first one offers the whole
message as `prefix` with an empty `tail`, and each later one offers the bytes after the
committed count, until all are committed or a reply fails ([core](core.md#provide)). A
virtual stream has no binding value, so `p=` gives `Binding`. The program already held
the sealed bytes, so the server's view of the proof adds nothing. The scripted provider
plays the client-final message as plaintext the peer expects, and its handshake result may
state a binding value.

**Replay.** On a host TLS half, `scram_sha256` and `scram_verify` are provider operations
([CAP-5](capabilities.md#cap-5-provider-operations)) under the run-owned secret sink, and
they pass the replay point at issue and at delivery
([CAP-8](capabilities.md#cap-8-the-replay-point)):

- The issue of `scram_sha256` holds the half's ordinal, the secret's designation, the
  canonical bytes of `client_first`, `server_first`, `before` and `after`, and `until`. Its
  delivery holds the outcome, and the committed count on failure.
- The issue of `scram_verify` holds the `Scram`'s ordinal and the canonical bytes of
  `server_final`. Its delivery holds the verdict.
- `scram_final_len` is computed from its arguments and the stream's record, and adds no
  frame.

On a TLS half of `provide.net`, both are computed by the run, as every virtual provider's
results are ([core](core.md#provide)). They pass no replay point. A replay recomputes the
proof from the sealed bytes, which it recomputes from the deliveries they came from
([recording](../recording.md#credentials)), and sends the same `Send` calls to the server.
It recomputes the verdict of a `Scram` made there too.

A recording never holds the password, its normalized bytes, `SaltedPassword`, `ClientKey`,
`StoredKey`, `ServerKey`, the proof or the expected signature. A replay delivers the
recorded outcome and verdict from a `Scram` with no bytes behind it
([recording](../recording.md#credentials)).

Received plaintext includes the server's verifier. Together with the public
transcript it permits offline password guesses. The [credential recording rules](../recording.md#credentials) govern storage and export.

### TLS-7: Credential grants

```hirsel core
pub type CredError = Room(key_id: u64, token: u64) | Net(NetError) | Token(IoError) | Status(u16) | Malformed | Invalid
pub fn fetch(c: Cred, mut key_id: String, mut token: String, until: Until) -> Result[(Secret, u64), CredError] waits
```

A `Cred` is a plain capability designating one host source of short-lived
AWS-style credentials. Only the host needs endpoint access. A `Cred` grant
confers no `Net` access and requires no such grant. `cred.fetch` returns the secret
access key as a host-sealed `Secret`. Its bytes never enter program memory.
The access key ID, session token and expiration are public. A static key uses a
TLS-5 `Secret` grant and a public ID.

**Grants.** `main` takes a `Cred` parameter, which the run configuration grants:

```sh
hirsel run app --grant 'Cred:aws=imds mac'
hirsel run app --grant 'Cred:aws=imds:127.0.0.1:8123 mac'
hirsel run app --grant 'Cred:aws=sts:arn:aws:iam::123456789012:role/app file:/var/run/secrets/token mac'
```

`Cred:<parameter>` names the `main` parameter. The text after `=` is the source, then the
policy of every secret key fetched from it, in TLS-5's command-line spelling. The policy is
the longest space-separated suffix that parses as one, as for a `Secret` grant. A policy
may hold `redact(<max>)`: each fetch checks its key against the class (`Invalid`, below),
and every redactor charge comes from the class. The sources are:

- `sealed:NAME` binds a host-sealed credential document at startup. Each fetch
  reads the bound `AccessKeyId`, `SecretAccessKey`, `Token` and `Expiration` fields
  using the same formats as IMDS. Rotation takes effect on the next launch.
- `imds` uses IMDSv2 at the IMDS address and port. `imds:<ipv4>:<port>` selects
  the address explicitly.
- `sts:<role-arn> [at:<name>:<port>] [roots:<pem-path>] file:<token-path>` uses
  `AssumeRoleWithWebIdentity`. `at:` and `roots:` override the STS endpoint and
  trust. The token path comes last and may contain spaces.

Any other source, `static` included, is a misspelt grant: like a misspelt `Secret` or `Net`
grant, the command reports the grant syntax and exits 2 before it reads the program. The provider contacts IMDS and STS only on fetch.
The token file is read by the provider at each fetch, since the identity provider rotates
it, and its bytes never enter program memory either.

**The fetch.** `cred.fetch` waits, and is a cancellation point at its issue
([CONC-7](tasks.md#conc-7-cancellation-points)). The provider performs the following exchange.

- For `imds`, sends three HTTP/1.1 requests, each on its own connection with
  `Connection: close`. The first is `PUT /latest/api/token` with
  `X-aws-ec2-metadata-token-ttl-seconds` set to
  [`host.credentials.imds_ttl_s`](../operator-settings.md#host-credentials-imds-ttl-s),
  bound from the host's [network settings document](net.md#net-17-udp-datapaths).
  Its body is the session token for the next
  two. The second is `GET /latest/meta-data/iam/security-credentials/` with
  `X-aws-ec2-metadata-token`, whose first line is the role name. The third is the same
  path followed by that role name, whose body is a JSON object.
- For `sts`, sends one `POST /` with an `application/x-www-form-urlencoded` body that holds
  these form fields:

  ```text
  Action=AssumeRoleWithWebIdentity
  Version=2011-06-15
  RoleArn
  RoleSessionName=hirsel
  WebIdentityToken
  ```

  The request uses TLS 1.3 and verifies the endpoint's name. A TLS-1.2-only
  endpoint gives `Net(Tls(Protocol(_)))`.
  Each value is sent with every byte outside RFC 3986's unreserved set as `%XX`. The reply
  is XML, and its fields are read inside its `Credentials` element.

Each reply must fit the credential reply size limit. The provider zeroes every
host buffer containing key bytes before freeing it. It reads these fields from
the final reply.

| meaning | IMDS JSON member | STS XML element |
|---|---|---|
| access key id | `AccessKeyId` | `AccessKeyId` |
| secret access key | `SecretAccessKey` | `SecretAccessKey` |
| session token | `Token` | `SessionToken` |
| expiry | `Expiration` | `Expiration` |

An IMDS reply must also have `"Code": "Success"`. Each value is a string with no escape
sequence, and the expiry has the form `YYYY-MM-DDTHH:MM:SSZ`. These are the forms both
services send.

On success, the access key id is appended to `key_id` and the session token to `token`,
and the result is the secret key together with the expiry, in nanoseconds since the Unix
epoch. Given a `Clock` named `clock`, the caller compares the expiry with
`host.wall_ms(clock) * 1000000`. The failures are:

- `Room(key_id, token)`: the spare capacity of `key_id` or `token` is less than the byte
  length of that value. It holds both lengths, and the call writes neither string and makes
  no designation. Like every core operation it never grows a buffer.
- `Net(e)`: a connection, TLS or transport failure. A `roots:` file that cannot be read or
  holds no certificate gives `Net(Tls(Roots))`. A deadline gives `Net(TimedOut)` and a cancel gives `Net(Aborted)`. Each
  ends the exchange; a reply that comes later is zeroed and discarded.
- `Token(e)`: the `sts` token file could not be read (`NotFound` for a missing file,
  `Denied` for a permissions failure), or is empty (`Token(NotFound)`).
- `Status(code)`: a reply whose HTTP status is not 200.
- `Malformed`: a reply or web identity token exceeds its size limit, a required
  member or element is missing, a value has an escape, the expiry is malformed,
  or the IMDS `Code` differs from `Success`.
- `Invalid`: the grant's policy holds `redact(<max>)` and the secret key is longer than
  `<max>` bytes, as an over-class `seal` is. The key is zeroed, never designated, and
  the call writes neither string.

The provider only reads regular files for `file:` and `roots:`. A named pipe gives
`Token(Other(EINVAL))` or `Net(Tls(Roots))` respectively. File refusals include no file
contents in the error or logs.

Each call makes a fresh exchange. The provider caches nothing, and when to refresh is the
program's choice (std credentials, below).

**The secret key.** A successful fetch makes a new designation with one holder, with the
grant's policy. It admits `round_up_8(pattern_bytes + 32)` from the current limit, as
`narrow` does (TLS-5), and a refused admission raises
([MEM-21](budgets.md#mem-21-admission)), so the result type does not mention it. The key bytes are run-owned host memory and are never charged, as a
granted secret's are, so the key's length never reaches the program, even through a
refusal. Holders and release follow TLS-5. When the last designation of the key is
released, the runtime zeroes the bytes. A fetched secret is treated as a granted one wherever
this chapter tells the two apart: it never satisfies a TLS half of `provide.net`
(`send_secret` and `scram_sha256` give `Denied`).

There is no `provide.cred`, and the model world grants no `Cred`.

**Replay.** `cred.fetch` is a provider operation
([CAP-5](capabilities.md#cap-5-provider-operations)) and passes the replay point at issue
and at delivery ([CAP-8](capabilities.md#cap-8-the-replay-point)):

- The issue holds the `Cred`'s grant ordinal, the spare capacities of `key_id` and `token`,
  and `until`.
- The delivery holds the outcome. On success it also holds the expiry and the bytes of the
  access key id and the session token, which are received plaintext. It never holds the
  secret key.

A recording's grant record for a `Cred` holds the parameter name, the source text and the
canonical policy, as a `Secret` grant record does. A replay contacts no endpoint and
reads no token file. It delivers the recorded outcome, and a recorded success makes a
designation with no bytes behind it, as a replayed grant has
([recording](../recording.md#credentials)).

**Std credentials.** Std's `cred` module wraps the fetch in a record:

```hirsel core
pub type Credentials: send { access_key_id: String, secret: Secret, session_token: String, expires_ns: u64 }
pub fn credentials(c: Cred, until: Until) -> Result[Credentials, CredError] waits
pub fn from_secret(take access_key_id: String, take secret: Secret, take session_token: String) -> Credentials
```

`credentials` reserves the initial credential key ID and token buffer sizes.
On `Room` it reserves both reported lengths and fetches once more. `from_secret`
sets `expires_ns` to `u64` max for a static key. The object client fetches
within [`host.credentials.refresh_lead_s`](../operator-settings.md#host-credentials-refresh-lead-s)
of the credential's actual expiry. It follows the rotation lifecycle
([TLS-10](#tls-10-rotation)): it installs a replacement only after a successful
signed bucket `HEAD` and while the replacement is still unexpired. On failure it keeps
the old set until replacement or expiry. It doubles the retry delay from
[`host.credentials.retry_initial_ms`](../operator-settings.md#host-credentials-retry-initial-ms)
up to the refresh lead and bounds each fetch and validation deadline by the current
credential's expiry. The object client binds both settings in its checked refresh source.
Decode a `host_credentials.RefreshSettings` document using
`std.cred.read_refresh_settings` before binding it. The registry's dynamic-credential
entry reads `credentials.hcfg` from its configuration directory. The SigV4 `Signer`
uses wall time to rotate the date-derived signing key.

### TLS-8: Packet ciphers and key agreement

The packet APIs issue opaque key shares, schedules, sealers, openers and header
masks. The schedule fixes the protocol labels, output boundaries and permitted
purpose of each key. Agreement results and derived protocol keys never enter
program memory. Libraries own handshake transcripts, authentication, retransmission,
replay windows and key-update timing.

| Schedule | Normative construction |
| --- | --- |
| `Tls13` | [RFC 8446 §§4.4.4, 5.3, 7.1–7.3](https://www.rfc-editor.org/rfc/rfc8446#section-7.1) |
| QUIC v1 and `QuicMultipath` | [RFC 9001 §§5, 6](https://www.rfc-editor.org/rfc/rfc9001#section-5) and [draft-ietf-quic-multipath-15 §§2.4, 2.5](https://www.ietf.org/archive/id/draft-ietf-quic-multipath-15.html#section-2.4) |
| `Dtls13` | TLS 1.3 schedule with [RFC 9147 §§4.2.3, 4.5, 5.9, 8](https://www.rfc-editor.org/rfc/rfc9147#section-5.9) |
| `dtls12` | [RFC 5246 §§5, 6.3, 7.4.9, 8.1](https://www.rfc-editor.org/rfc/rfc5246#section-5), [RFC 7627 §§3–4](https://www.rfc-editor.org/rfc/rfc7627#section-4), [RFC 6347 §4.1](https://www.rfc-editor.org/rfc/rfc6347#section-4.1), [RFC 5288 §3](https://www.rfc-editor.org/rfc/rfc5288#section-3) and [RFC 7905 §2](https://www.rfc-editor.org/rfc/rfc7905#section-2) |
| DTLS-SRTP and imported SRTP | [RFC 5705 §4](https://www.rfc-editor.org/rfc/rfc5705#section-4), [RFC 5764 §§4.1.2, 4.2](https://www.rfc-editor.org/rfc/rfc5764#section-4.2), [RFC 3711 §§3.3–3.4, 4](https://www.rfc-editor.org/rfc/rfc3711#section-4), [RFC 6188 §§3, 7](https://www.rfc-editor.org/rfc/rfc6188#section-3) and [RFC 7714 §§8–12](https://www.rfc-editor.org/rfc/rfc7714#section-11) with [verified erratum 4938](https://www.rfc-editor.org/errata/eid4938) |
| SFrame | [RFC 9605 §§4.4–4.5, 5.1](https://www.rfc-editor.org/rfc/rfc9605#section-4.4), suite `0x0004` |

```hirsel core
pub opaque resource type ClientOffer
pub opaque resource type HandshakeIkm
pub type PqGroup = X25519MlKem768 | MlKem1024
pub opaque resource type KeyShare
pub opaque resource type Schedule
pub opaque resource type Sealer
pub opaque resource type Opener
pub opaque resource type HeaderMask
pub type Group = X25519 | P256
pub type Side = Client | Server
pub type Suite13 = Aes128GcmSha256 | Aes256GcmSha384 | ChaCha20Poly1305Sha256
pub type Suite12 = Aes128GcmSha256 | Aes256GcmSha384 | ChaCha20Poly1305Sha256
pub type Profile13 = Quic(Suite13) | Dtls13(Suite13) | Tls13(Suite13) | QuicMultipath(Suite13)
pub type SrtpProfile = Aes128CmHmacSha1_80 | AeadAes128Gcm | AeadAes256Gcm
pub type SframeSuite = Aes128GcmSha256_128()
pub type Space = Initial | Handshake | Application | Rtp | Rtcp
pub type ScheduleError = Denied | Invalid | Issued | Spent | Capacity(Capacity)
pub type PacketError = Reused | Range | TooLong | Tampered | Capacity(Capacity)
pub type PacketCipher: key = Aes128CmHmacSha1_80 | Aes128Gcm | Aes256Gcm | ChaCha20Poly1305
pub type SpaceInfo { cipher: PacketCipher, send: bool, receive: bool }

// module secret
pub fn offer_client(group: PqGroup, r: Random, mut share: Bytes) -> Result[ClientOffer, KeyError]
pub fn answer_server(group: PqGroup, peer: Bytes, r: Random, mut reply: Bytes) -> Result[HandshakeIkm, KeyError]
pub fn finish_client(take state: ClientOffer, peer: Bytes) -> Result[HandshakeIkm, KeyError]
pub fn key_share(r: Random, g: Group, mut public: Bytes) -> Result[KeyShare, KeyError]
pub fn agree(take k: KeyShare, peer: Bytes, uses: String) -> Result[Secret, KeyError]
pub fn sign_key(alg: SignAlg, r: Random, uses: String, mut public: Bytes) -> Result[Secret, KeyError]
pub fn sign(key: Secret, alg: SignAlg, r: Random, msg: Bytes, mut out: Bytes) -> Result[u64, KeyError]

// module schedule
pub fn tls13_pq(p: Profile13, side: Side, take ikm: secret.HandshakeIkm, hello_hash: Bytes) -> Result[Schedule, ScheduleError]
pub fn tls13(p: Profile13, side: Side, take k: KeyShare, peer: Bytes, hello_hash: Bytes) -> Result[Schedule, (ScheduleError, Option[KeyShare])]
pub fn quic_initial(side: Side, dcid: Bytes) -> Result[Schedule, ScheduleError]
pub fn dtls12(suite: Suite12, side: Side, epoch: u16, take k: KeyShare, peer: Bytes, client_random: Bytes, server_random: Bytes, session_hash: Option[Bytes]) -> Result[Schedule, (ScheduleError, Option[KeyShare])]
pub fn import_traffic(p: Profile13, take s: Secret) -> Result[Schedule, (ScheduleError, Option[Secret])]
pub fn import_srtp(p: SrtpProfile, take s: Secret) -> Result[Schedule, (ScheduleError, Option[Secret])]
pub fn import_sframe(suite: SframeSuite, take s: Secret) -> Result[Schedule, (ScheduleError, Option[Secret])]
pub fn application(mut s: Schedule, finished_hash: Bytes) -> Result[(), ScheduleError]
pub fn key_update(mut s: Schedule, local: bool) -> Result[(), ScheduleError]
pub fn retire(mut s: Schedule, space: Space) -> Result[(), ScheduleError]
pub fn srtp(mut s: Schedule, p: SrtpProfile) -> Result[Schedule, ScheduleError]
pub fn finished(s: Schedule, of: Side, transcript_hash: Bytes, mut out: Bytes) -> Result[u64, ScheduleError]
pub fn verify_finished(s: Schedule, of: Side, transcript_hash: Bytes, received: Bytes) -> Result[bool, ScheduleError]
pub fn sealer(mut s: Schedule, space: Space, domain: u64, floor: u64) -> Result[Sealer, ScheduleError]
pub fn sealer_pair(mut s: Schedule, first: Space, second: Space, domain: u64, first_floor: u64, second_floor: u64) -> Result[(Sealer, Sealer), ScheduleError]
pub fn inspect(s: Schedule, space: Space) -> Result[SpaceInfo, ScheduleError]
pub fn opener(s: Schedule, space: Space) -> Result[Opener, ScheduleError]
pub fn next_opener(s: Schedule) -> Result[Opener, ScheduleError]
pub fn header_mask(s: Schedule, space: Space, local: bool) -> Result[HeaderMask, ScheduleError]
pub fn sframe_sealer(mut s: Schedule, steps: u64, kid: u64, floor: u64) -> Result[Sealer, ScheduleError]
pub fn sframe_opener(s: Schedule, ahead: u64, kid: u64) -> Result[Opener, ScheduleError]
pub fn sframe_send_overlaps(s: Schedule, first_kid: u64, count: u64) -> Result[bool, ScheduleError]
pub fn sframe_ratchet(mut s: Schedule, steps: u64) -> Result[(), ScheduleError]

// module packet
pub fn seal(mut c: Sealer, seq: u64, mut buf: Bytes, aad_at: u64, at: u64, extra: Bytes) -> Result[u64, PacketError]
pub fn seal_into(mut c: Sealer, seq: u64, src: Bytes, from: u64, mut dst: Bytes, aad_at: u64, extra: Bytes) -> Result[u64, PacketError]
pub fn open(c: Opener, domain: u64, seq: u64, mut buf: Bytes, aad_at: u64, at: u64, extra: Bytes) -> Result[u64, PacketError]
pub fn open_into(c: Opener, domain: u64, seq: u64, src: Bytes, aad_at: u64, at: u64, extra: Bytes, mut dst: Bytes) -> Result[u64, PacketError]
pub fn mask(m: HeaderMask, sample: Bytes, at: u64) -> Inline[u8, 5]
```


`inspect` reads a space's packet cipher and permitted directions without issuing a key.
It answers `Invalid` for an absent space and `Spent` for a retired space.
`sealer_pair` issues two distinct spaces for the same domain, with a floor per space.
It validates both spaces and admits both cipher and ledger charges together. On refusal
neither domain is marked issued. A recorded pair binds each sealer to its position in the issue.

| type | kind | bounds | logical size | cleanup |
|---|---|---|---|---|
| `ClientOffer`, `HandshakeIkm` | resource, mechanical | `cross` | 8 | erase the exchange state and refund its charge |
| `KeyShare` | resource, mechanical | `cross` | 8 | erase owned state and refund the share |
| `Schedule` | resource, mechanical | `cross` | 8 | erase secrets, retire sender ledgers and refund schedule charges |
| `Sealer`, `Opener`, `HeaderMask` | resource, mechanical | `cross` | 8 | erase owned state and refund the object |

Each type is a capability type in the sense of `Secret`
([CAP-2](capabilities.md#cap-2-capabilities-are-opaque)). It has neither `key` nor `codec`, so
a program cannot compare, encode or store one. Each is move-only: `let` moves it, no `Rc` or
`Arc` payload holds one, and no operation shares one. Each crosses to another unit as a
handle ([CONC-15](tasks.md#conc-15-units)). Its state stays where the runtime put it, and
its charges stay with the limits that admitted them.

**Key agreement.** `secret.key_share(r, g, mut public)` generates an ephemeral private key
for `g` and appends its public key to the spare of `public`. For X25519 that is 32 bytes
([RFC 7748 §6.1](https://www.rfc-editor.org/rfc/rfc7748#section-6.1)). For P-256 it is the
65-byte uncompressed SEC 1 point. The private key stays in run-owned memory. A share is used
by exactly one of `tls13`, `dtls12` and `secret.agree`, which consumes it. No operation
returns the agreed value as bytes: `agree` (below) holds it as a `Secret`. The results, in
this order:

- `Capacity(c)` before issue when `public`'s spare is shorter than the public key, with its
  length as `requested`.
- `Capacity(c)` before issue when the current limit refuses the share's 64 bytes.
- The share.

Agreement uses RFC 7748 §6.1 for X25519 and the 32-byte product X coordinate of
SEC 1 v2 §3.3.1 for P-256. A bad peer key delivers `Invalid` and consumes the share.
X25519 requires a 32-byte peer key and a nonzero result. P-256 requires an
uncompressed point on the curve other than infinity. The caller chooses the peer
key. Authentication requires the library's signature and Finished checks.

**Post-quantum key exchange.** The client passes the public bytes from `offer_client` to
the server and retains the offer for one call to `finish_client`. The server passes the
public bytes from `answer_server` back to the client. Each call appends its share only
on success. Virtual Random, recording and replay return `KeyError.Denied` before drawing
entropy or writing output.

| Group | Client share (bytes) | Server share (bytes) | Client offer charge (bytes) |
| --- | ---: | ---: | ---: |
| `X25519MlKem768` (`0x11ec`) | 1216 | 1120 | 3648 |
| `MlKem1024` (`0x0202`) | 1568 | 1568 | 4736 |

The hybrid provider uses ML-KEM first for both wire shares and the combined secret.
Each role holds its contribution in a 64-byte logical charge. `tls13_pq` consumes it
on success or refusal. It requires the producing side and the 48-byte SHA-384 transcript
hash through ServerHello, with AES-256-GCM in TLS 1.3, QUIC or QUIC multipath. The
provider derives the no-PSK handshake schedule. A modified, correctly sized KEM ciphertext
can complete decapsulation. The peers authenticate the exchange with Finished.
[RFC 10024 §4](https://www.rfc-editor.org/rfc/rfc10024#section-4)

**Agreed secrets.** `secret.agree(take k, peer, uses)` agrees the share `k` with `peer`, as a
schedule constructor does, and designates the 32-byte agreed value as a `Secret` under
`uses`. It is for protocols that key their own records from an ECDH value, such as Web Push
([RFC 8291](https://www.rfc-editor.org/rfc/rfc8291)), which derives its content key with
`derive_hkdf_sha256` and seals with `aead_seal`. Both groups agree, by the rules above.
`uses` holds what a derived secret may ([TLS-5](#tls-5-secrets), the derivation child set:
`mac`, `kdf`, `digest`, `aead` and `open` uses, and no `tls_send`), parsed as every issuing
call parses it. The share is consumed whatever the result: a refusal before issue drops it
and refunds its 64. The results, in this order:

- `Invalid` before issue when `uses` does not parse or holds a use outside that set.
- The work steps of the share's group (charge and steps, below), before issue.
- `Capacity(c)` before issue when the current limit refuses the Secret's 64 bytes and the
  registry entry's 48, with their sum, 112, as `requested`.
- `Invalid` as a delivery for a bad peer key.
- `Denied` as a delivery when the agreements registry (below) holds the agreed value for
  either side.
- The Secret. It is opaque exactly when the share was a host share or arrived from another
  unit, so the program could not compute the value. From a virtual share it is not opaque.

`agree` reserves the agreed value in the agreements registry for both sides, so no schedule
can hold the value while its entry lives, and it is refused while any schedule's entry
holds that value. Without that, a host share agreed against a schedule's peer key would give
the program that schedule's handshake secret, under whose keys it could seal with the
schedule's own nonces.

**Signing key and certificate.** `secret.sign_key(alg, r, uses, mut public)` generates an
Ed25519, P-256 or ML-DSA-65 key and designates its document ([TLS-5](#tls-5-secrets), signing
keys), with the draws below and the document charge below. A key whose policy is
`{sign(<alg>), tls_serve}` signs its own certificate and then serves it
([TLS-9](#tls-9-server-handshake)). `sign` with the key signs the certificate. The self-signed certificate whose DER WebRTC
fingerprints ([RFC 8122 §5](https://www.rfc-editor.org/rfc/rfc8122#section-5)) is library
code, in [`std.x509_build`](../../core/std/api/x509_build.md) over `secret.sign`.
`sign(P256)` answers the fixed-width 64-byte
`r ‖ s`. An X.509 signature value is the DER `ECDSA-Sig-Value` SEQUENCE of two INTEGERs
([RFC 3279 §2.2.3](https://www.rfc-editor.org/rfc/rfc3279#section-2.2.3)), so the builder
re-encodes `r ‖ s` into that form before writing the certificate, and the fingerprint hashes
that DER, signature included.

**Randomness.** `key_share`, `sign_key` and `sign` take a `Random`. Every draw happens
inside the operation, and only its results leave it. No draw returns a failure to the
program. A host draw comes from `host.random`'s source, and a virtual stream never fails.

| operation | host `Random` | virtual `Random` ([provide](core.md#provide)) |
| --- | --- | --- |
| `key_share(X25519)` | fresh host private key | one 32-byte draw interpreted under RFC 7748 §5 |
| `key_share(P256)`, `sign_key(P256)` | fresh host private key | successive 32-byte big-endian candidates until `1 <= k < n` (group order), without a retry limit |
| `sign_key(Ed25519)`, `sign_key(MlDsa65)` | 32 fresh host bytes, the RFC 8032 secret key or `ξ` | one 32-byte draw, used as the secret key or `ξ` as it is |
| `sign(Ed25519)`, `sign(Rs256)` | no draw | no draw |
| `sign(P256)` | fresh host randomness | no draw, deterministic ECDSA ([RFC 6979 §3](https://www.rfc-editor.org/rfc/rfc6979#section-3)) with the same fixed-width signature |
| `sign(MlDsa65)` | a fresh 32-byte `rnd` | one 32-byte draw as `rnd`. A tape of 32 zero bytes gives FIPS 204's deterministic variant |

**Host random failure.** A host random operation fills the requested positive
capacity or ends the run. Terminal failures include a source read error,
including after a partial read, exhausting the host P-256 generation candidate
limit, a randomness failure initializing the nonce key after validating a
P-256 document, and a randomness failure signing with that key.
A terminal provider failure stops the run with a diagnostic naming the operation
and source error. No task obtains a result and a recording ends at its last frame.
`Invalid` remains the verdict for an invalid signing document. A virtual random
tape that runs out raises `Bounds` in the drawing task.

A draw of `n` bytes takes `n / 8` steps of the cell's SplitMix64 stream, eight
little-endian bytes per step, in the order the table gives. So the stream after a TLS-8
operation is exactly where `host.random` calls of those lengths would have left it.

- **Host draws are opaque.** A key share or signing key drawn from a host `Random` is
  **opaque** (TLS-5's key operations), and so is every schedule made from such a share. The
  drawn bytes never pass the replay point.
- **Virtual draws are not opaque.** A key drawn from a virtual stream is computable from
  the seed, as a sealed key is from its bytes. A simulation exists to be reproduced, and this
  keeps a bit-identical simulated trace reachable through a DTLS or QUIC handshake. Such a
  key never meets the host backend for a draw.
- **No mixing.** `sign(P256)` and `sign(MlDsa65)` with an opaque key and a virtual `Random`
  are `Denied` before issue. An opaque key is signed only with host randomness, so a program
  never chooses the nonce or `rnd` of a key it never held. A key drawn virtually may be
  signed with a host `Random`.

**Simulation.** Host and virtual P-256 signing accept the same PKCS#8 v1 inputs,
including documents beyond the fixed template from `sign_key`. The algorithm is
`id-ecPublicKey` with the P-256 curve OID. The inner RFC 5915 `ECPrivateKey`
has version 1, a 32-byte scalar and an embedded public point equal to that
scalar's point. Other documents give `Invalid`. Both providers apply the peer-key
checks above and compute interoperable agreement values.

**Schedules.** A schedule holds a protocol's secrets in its run-owned storage and derives
everything the protocol needs from them, with the protocol's exact labels. The program
supplies public values: the peer's key, randoms, connection ids and transcript hashes. Each
hash is exactly HashLen bytes (32 for the SHA-256 suites, 48 for SHA-384), each random is
exactly 32 bytes, and a QUIC connection id is 0 to 20 bytes. Every constructor and
transition decides its result in this order, each refusal before issue and with no effect
(a constructor's share is returned): `Invalid` for a hash, random or connection id of the
wrong length, a profile or suite the operation does not take, or a schedule of a kind or at
a stage the operation does not take (the kind table, below); `Spent` for a retired space;
`Issued` for a repeated issue; `Capacity(c)` for a refused admission. The imports check
their designation first and keep their own order (imports, below). Once these checks pass,
`tls13` and `dtls12` **consume the share**: every later result is a delivery, the share is
gone, and its 64 bytes are refunded. The peer key is checked next. A peer key that is not
valid, whatever its length, is `Invalid` as a delivery (key agreement, above); a peer key's
length is never a refusal before issue. Then the agreement registry (sender ownership,
below) can give `Issued` as a delivery. Each delivered refusal refunds the schedule's and
the registry entry's admissions.

| operation | takes | anything else |
| --- | --- | --- |
| `application` | a `tls13` schedule at `Handshake` | `Invalid` |
| `key_update` | a `tls13` schedule at `Application`; a `traffic_import` schedule whose direction is `local`'s (`send` for `true`) | `Invalid`, for `dtls12`, SRTP and `quic_initial` schedules too: they have no TLS 1.3 secret to update |
| `next_opener` | a `Quic` or `QuicMultipath` schedule with application receive keys | `Invalid` |
| `retire` | the `Handshake` space of a `tls13` schedule | `Invalid`; dropping a schedule ends its other spaces |
| `srtp` | a `dtls12` schedule | `Invalid` |
| `finished`, `verify_finished` | `tls13` and `dtls12` schedules | `Invalid` |
| `sealer`, `opener`, `header_mask` | a space the schedule holds, in a direction it holds | `Invalid` |
| `sframe_sealer`, `sframe_opener`, `sframe_send_overlaps`, `sframe_ratchet` | an `import_sframe` schedule | `Invalid`. An SFrame schedule holds no `Space`, so `sealer`, `opener`, `header_mask` and `inspect` are `Invalid` on it, as is every row above |

The constructors and transitions:

- `tls13` uses RFC 8446 §7.1 without a PSK and produces `Handshake` keys. Pass the
  transcript hash through ServerHello as `hello_hash`. This argument is already
  the label context. Hashing it again produces different keys.
- `application` takes the transcript hash through the server's Finished as
  `finished_hash`, also prehashed. It derives the application secrets and keeps
  both handshake directions and Finished operations available until `retire`.
- `key_update` advances only the selected application secret, sending for `local`
  and receiving otherwise. TLS and DTLS use RFC 8446 §7.2. Both QUIC profiles use
  RFC 9001 §6.1 and retain their first application header-protection keys. DTLS 1.3
  changes its record-number key with the epoch. A transition erases superseded
  schedule keys and retires their sender ledger. Issued sealers and openers retain
  their own generation's keys.
- **`retire(mut s, space)`** erases the secrets and keys of `space`, both directions, and
  retires its ledgers. Sealers, openers and masks already issued keep working until dropped.
  Afterwards `sealer`, `opener`, `header_mask`, `finished` and `verify_finished` for that space
  are `Spent`. A QUIC endpoint retires `Handshake` when the handshake is confirmed
  ([RFC 9001 §4.9.2](https://www.rfc-editor.org/rfc/rfc9001#section-4.9.2)). Only that
  space is retired this way (the kind table); dropping the schedule ends the others. It
  refunds the retired ledgers' entries at the call, live and on replay alike.
- `quic_initial` gives only the QUIC v1 `Initial` space for `side` and `dcid`,
  using RFC 9001 §5.2 (SHA-256 and AES-128-GCM). Anyone with the DCID can compute
  the keys. The schedule is never opaque. Separate schedules for the same DCID
  use the same keys and have independent ledgers.
- `dtls12` uses the suite's TLS 1.2 PRF and AEAD key block (RFC 5246 §§5, 6.3,
  8.1). `Some(session_hash)` selects the extended master secret of RFC 7627 §4.
  `None` selects the ordinary master secret. The resulting `Application` space
  sends with `side`'s write key and IV and protects the caller's `epoch`.
- `srtp` exports one new SRTP schedule from `dtls12` using the RFC 5764 §4.2
  exporter with RFC 5705 §4's absent-context encoding. The child inherits the
  parent's opacity. Its sending key and salt belong to `side` and its receiving
  pair to the peer. A second export gives `Issued`.
- The import operations take external material with the authority specified below.

**TLS 1.3 PSKs and resumption.** The `tls` module takes a PSK as a `Secret`
with the exclusive use `tls_psk(sha256)` or `tls_psk(sha384)`. The use fixes
the hash for the lifetime of the PSK, including after wrapping or unwrapping
a ticket. A serving key's `tls_serve` use grants no PSK operation. The
following operations require no network, clock or random source.

| Operation | Inputs and result |
| --- | --- |
| `tls.early_secret(suite, psk)` | Extracts the Early Secret with a zero salt. An empty PSK, a different hash or a missing PSK use gives `SecretError.Invalid`. |
| `tls.binder_key(early, kind)` | Derives `"ext binder"` for `External` or `"res binder"` for `Resumption`, with the digest of the empty string as context. |
| `tls.binder_finished_key(binder)` | Expands the binder key with `"finished"` and a zero-length context. |
| `tls.binder(key, transcript, mut out)`, `tls.verify_binder(key, transcript, received)` | `transcript` is the HashLen-byte digest of RFC 8446 §4.2.11.2's truncated ClientHello transcript, including the prior messages after HelloRetryRequest. The first call appends the Finished MAC to spare capacity. The second compares the full tag in constant time for equal lengths. A wrong or short tag gives `Ok(false)`. A wrong transcript length gives `Invalid`. |
| `tls.handshake_psk(profile, early, side, take share, peer, hello_hash)` | Combines the Early Secret with the ECDHE result for `psk_dhe_ke`. It accepts TLS 1.3 and both QUIC profiles with the PSK's hash and follows the `tls13` constructor's share-return and registry rules. |
| `tls.resumption_master_secret(mut s, client_finished_hash)` | After `schedule.application`, derives `"res master"` from the master secret and the digest **through client Finished**. It erases the retained master. The first successful export consumes this right, including across unit boundaries. A repeated export gives `Issued`. |
| `tls.ticket_psk(master, ticket_nonce)` | Expands the resumption master with `"resumption"` and the ticket's 0–255 nonce bytes as the context. Each ticket receives its hash-bound PSK as a `Secret`. The issuer chooses distinct nonces for tickets on one connection. |
| `tls.client_early_traffic_secret(early, side, client_hello_hash)` | Derives `"c e traffic"` with the digest of the **complete ClientHello**, including its binders. `Client` selects send authority and `Server` selects receive authority. |
| `tls.quic_early_keys(take traffic)` | Issues a single-direction QUIC v1 schedule for `Application`, the packet-number space that 0-RTT shares with 1-RTT. It applies the suite's `"quic key"`, `"quic iv"` and `"quic hp"` labels. Early keys use domain zero. The opposite direction, key update and next opener give `Invalid`. |

Every transcript digest is supplied prehashed and must match the suite's
HashLen. The early, binder, Finished, resumption master and early traffic
holders expose no key bytes. A host or arrived key share, an opaque PSK,
or a schedule received from another recorded unit makes the exported
resumption master and its ticket PSKs opaque. TLS-5 then requires an
opaque KEK to wrap the ticket PSK for storage. The two early traffic import uses
(`quic_early_import(send)` and `quic_early_import(receive)`) spend their
holder as in TLS-8. A send import also reserves its traffic-secret fingerprint
in the run's send-key registry. Deriving it again for the same ClientHello
cannot restart a sender at packet number zero. The caller retains the
application-data packet number across the change to 1-RTT keys.

The packet endpoint binds the ticket to the peer, original cipher suite,
ALPN, QUIC transport parameters, lifetime and early-data limits. It verifies
the binder and applies its replay policy before accepting 0-RTT. The
key schedule alone makes no early-data acceptance decision. [RFC 8446 §§4.2.11, 4.6.1, 7.1 and 8](https://www.rfc-editor.org/rfc/rfc8446) and [RFC 9001 §§4.6 and 5](https://www.rfc-editor.org/rfc/rfc9001).

**Space keys.** Labels, lengths and output purposes are fixed by each schedule.
DTLS 1.3 uses RFC 9147 §5.9's label prefix including its exact spacing. Keys
remain available through the lifetime of their space or generation.

| profile | payload key | IV or salt | authentication key | header key |
| --- | --- | --- | --- | --- |
| `Quic(s)`, `QuicMultipath(s)` | `"quic key"`, the suite's key length | `"quic iv"`, 12 | — | `"quic hp"`, the key length ([RFC 9001 §5.1](https://www.rfc-editor.org/rfc/rfc9001#section-5.1)) |
| `Dtls13(s)` | `"key"` | `"iv"`, 12 | — | `"sn"`, the key length ([RFC 9147 §4.2.3](https://www.rfc-editor.org/rfc/rfc9147#section-4.2.3)) |
| `Tls13(s)` | `"key"` | `"iv"`, 12 | — | — |
| DTLS 1.2 | key block | key block, 4 or 12 | — | — |
| SRTP `Rtp` / `Rtcp` | KDF label 0 / 3 | label 2 / 5: 14 bytes for CM, 12 for AEAD | label 1 / 4, 20 bytes, CM only | — |

The SRTP KDF uses AES-CM with key derivation rate zero (RFC 5764 §4.1.2).
`Aes128CmHmacSha1_80` takes its 14-byte master salt unchanged. The AEAD profiles
take a 12-byte master salt and apply RFC 7714 §11 with verified erratum 4938.
A 12-byte CM salt is `Invalid`. [SRTP vectors](../../core/std/tests/secret_agree.hirsel).

**Imports.** For SRTP the input is the master key followed by the master salt.
For traffic it is one traffic secret, and for SFrame it is one base key.

`import_traffic` accepts `Tls13`, `Dtls13`, `Quic` and `QuicMultipath` with their
suite's hash length and labels. A `Dtls13` import holds the `Application` space
and uses the full 64-bit protected-record sequence number.

TLS-5 defines the exclusive import uses, canonical text and the `wrap`, `unwrap`
and derivation restrictions. The issuer fixes the direction. A policy naming
both directions, two imports, or an import use and any other use is `Invalid`
wherever a policy is given. Narrowing a send import by a receive
use leaves no use and gives `Invalid`. SFrame uses the KID policy below.

An import **spends the bytes**. It consumes the designation it is given. On success, on
an `Invalid` length and on a registry `Spent` (below), it marks the run-owned bytes behind
that designation as spent, and in the same transition it takes them for the import, which
zeroes them before it returns: no later operation can read spent bytes, so nothing keeps
them. That holds for a grant, a seal and an unwrap, and for every import kind. The
mark covers every designation of those bytes, the ones `share` and `narrow` made included,
in every unit. A later import of spent bytes is `Spent`. The mark is run-wide state that
another unit can change, so an import issues before it reads the mark, and `Spent` is a
delivery ([unit recordings](../recording.md#unit-recordings)). When recording
is enabled, the delivery identifies the result and whether the caller retains
the secret. Standalone replay uses that delivery without consulting the shared
mark or the send-key registry. Live, checking and setting the mark are atomic across units and across every
designation of the bytes, so two imports racing in two units through two aliases give one
schedule and one `Spent`. The import results, in this order, which is the imports' own and
takes precedence over the general order above:

- `Denied` before issue: the secret lacks this import's use (`srtp_import(..)` for
  `import_srtp`, `traffic_import(..)` for `import_traffic`, `sframe_import(..)` for
  `import_sframe`). A spent SRTP designation given
  to `import_traffic` is therefore `Denied`. Then the import issues.
- As a delivery, in order: `Spent` if the bytes are spent, `Invalid` if the
  profile does not fit the import kind, then `Capacity(c)` if the schedule
  charge is refused. For an SFrame send import, admission includes the
  send-key registry charge. The sole `SframeSuite` fits `import_sframe`.
  Each refusal returns the secret with its holder intact and marks nothing.
  A spent designation takes precedence over an unsupported profile. Only
  import admission occurs after issue. Its position depends on the shared mark,
  which another unit can change.
- `Invalid` as a delivery, with the bytes spent and the secret consumed. For `import_srtp`
  the length is not the profile's master key length (16, 16 or 32) plus 14, or plus 12 for
  the AEAD profiles. For `import_traffic` it is not the suite's HashLen. For `import_sframe`
  it is shorter than 16 bytes, the HKDF key-material floor, or exceeds the
  SFrame import base-key length limit. RFC 9605 §4.4.2 leaves this length to
  the application.
- For an `sframe_import(send,..)` import only, `Spent` as a delivery, with the bytes spent
  and the secret consumed: the run's **send-key registry** already holds the bytes'
  fingerprint (sender ownership, below). Refund both charges. Invalid-length
  bytes are never registered, so the length refusal comes first.
- The schedule, which holds the one direction the policy names. A `send` import is the
  sending secret, of the `Rtp` and `Rtcp` spaces or of `Application`, and issues sealers and
  sending masks only. A `receive` import issues openers and receiving masks only. The other
  direction's issue is `Invalid`. An `import_sframe` schedule holds the KID
  directions its use names (SFrame schedules, below).

The mark covers the bytes of one grant, seal or unwrap within one run. It cannot see equal
bytes that came in by another route: two grants of one source, the same source in a later
run, a peer that imported the same master, or a program that sealed bytes it also uses
otherwise. For SFrame send keys the send-key registry closes the in-run case (below). For
every other key, keeping such bytes to one purpose and one sender is the job of whoever
issues them, and for every key the job across runs is. A program that resumes sending under an imported key must pass a `floor` above every
counter it sent before (sender ownership, below), or obtain a fresh key. For SFrame the mark
also cannot see bytes one ratchet step apart: `base_key[i]` and `base_key[i + 1]` are
different bytes, so granting both to one run as send keys is the issuer's error (SFrame
schedules, below).

**Sender ownership.** A nonce must never repeat under one key, across the whole key and not
only within one cipher. A schedule enforces this for every key it holds:

- **Send epochs.** Each sending secret is a **send epoch**: an `Initial`, `Handshake` or
  `Application` traffic secret, one key-update generation of an `Application` secret, the
  `Rtp` or `Rtcp` session keys of an SRTP schedule, or one ratchet step of an SFrame
  schedule's base key. The epoch keeps a **ledger** of the
  domains it has issued a sealer for.
- **Issuing.** `sealer(mut s, space, domain, floor)` issues a sealer for the current send
  epoch of `space` and the given domain. It is `Issued` before issue when the ledger already
  holds that domain, whether or not that sealer has since been dropped. A domain is never
  issued twice: the multipath draft forbids reusing a path id for the same reason
  ([§2.4](https://www.ietf.org/archive/id/draft-ietf-quic-multipath-15.html#section-2.4)), and
  RFC 3711 §4.1.1 makes the SSRC part of the counter block for it.
- **Domains.** A domain is a field of the nonce with a fixed width and position (the profile
  table, below). It is the SSRC for SRTP and SRTCP, or the path ID for the `QuicMultipath`
  `Application` space. `Quic`, `quic_initial` and QUIC `Handshake` always use domain 0. A domain wider than its field, or nonzero where there is none, is
  `Invalid` before issue. Domain and counter fields never overlap, so distinct domains give
  distinct nonces under one key. An SFrame schedule has no domain field: its ledgers hold
  KIDs, and each KID selects its own key (SFrame schedules, below).
- **Sealing.** A sealer moves to another unit by moving its handle. It refuses any counter
  that is below `floor` or not above every counter it has sealed. It may skip counters, as
  QUIC skips packet numbers. Past its profile's widest counter it is spent.
- **Retiring.** A ledger retires when its epoch can issue no more: at the `key_update` that
  supersedes it, and when the schedule is dropped. Sealers already issued keep working.
- **Agreements.** For a valid `tls13` or `dtls12` agreement, the run atomically
  reserves the pair (agreed value, `side`) across all units. A live reservation
  of that pair gives a delivered `Issued`, consumes the share and refunds all
  admissions. Opposite sides may each succeed. This applies even when different
  peer public keys produce the same agreed value. A valid `secret.agree` reserves
  the agreed value for both sides: a live reservation of the value for either side
  gives it a delivered `Denied`, and its own reservation gives either side's
  constructor `Issued`.
- **Reservation lifetime.** Only a fingerprint is retained. When every share
  issued by the time of reservation has been dropped or its consuming constructor
  has decided its verdict, erase the fingerprint and refund the registry charge
  to its original limit. In-flight constructors count through validation and
  reservation. The registry itself never crosses the replay point.
- **SFrame send keys.** For valid-length send imports the run atomically reserves
  the base-key value across units. Equal bytes from separate sources give one
  success and a delivered `Spent`, even if the first schedule has been dropped.
  Only a fingerprint is retained. The original limit pays the registry charge
  until run end. Receive imports reserve nothing. The registry itself never
  crosses the replay point. Related ratchet steps and other runs remain the
  issuer's responsibility.
- **Keys the program can compute.** An agreed value the program can compute is outside
  this guarantee. That covers one made from a virtual share, from `provide.random` or
  `provide.random_tape`. It also covers a host share against a peer key whose scalar the
  program knows: a virtual share's public key, or any `d·G` it made. Its schedules enter the
  registry like any other and are refused while their entries live. After the entries
  retire, two things can reach the same value again. A new cell with the same seed draws the
  same share. A later virtual share can be aimed at it: host `a` against `d·G`, then a tape
  share `y` against `(d / y)·A`. Such a key protects nothing from the program, as
  `quic_initial`'s protects nothing from anyone with the `dcid`, and a repeated nonce under
  it shows nothing the program could not already compute.
- **Openers.** `opener(s, space)` is open-only authority for the peer's current receive
  secret of `space`. After a receiving `key_update`, an opener issued before it keeps the
  old generation's keys, which a receiver needs for packets reordered across the update. It holds no counter and no per-domain state, and any number may be
  issued.
- **Next-phase openers.** `next_opener(s)` derives the next application receive payload key
  and IV using `"quic ku"` and issues an ordinary `Opener` at the opener charge.
  The schedule keeps its current receive secret, header-protection key and ledgers. Use
  `packet.open` or `packet.open_into` on the candidate. QUIC commits with
  `key_update(s, false)` only after successful authentication. An opener already issued
  for the previous phase still holds its keys after the commit.

Across runs, agreement requires fresh shares. Imported keys have the issuer and
counter-floor obligations above. Libraries enforce the protocol lifetime limits:
- QUIC counts the packets sealed under each key, and failed authentications across the
  connection ([RFC 9001 §6.6](https://www.rfc-editor.org/rfc/rfc9001#section-6.6));
- SRTP and SRTCP rekey before `2^48` and `2^31` packets
  ([RFC 7714 §§8.4, 9.4](https://www.rfc-editor.org/rfc/rfc7714#section-8.4));
- SRTP's replay window is at least 64 packets and advances only after authentication
  ([RFC 3711 §3.3.2](https://www.rfc-editor.org/rfc/rfc3711#section-3.3.2)).

A protocol that resends a packet under a number it already used resends the bytes it
already protected. It never seals them again.

**SFrame schedules.** An `import_sframe` schedule holds one
[RFC 9605](https://www.rfc-editor.org/rfc/rfc9605) base key and derives the per-KID key and salt
of suite 0x0004, `AES_128_GCM_SHA256_128`, inside the run. So a base key, its `sframe_secret`,
its salts and its ratchet outputs never become program bytes. Within one import a schedule
issues one sealer per step and KID, and within one run the send-key registry refuses a
second `send` import of equal bytes (sender ownership, above). So within a run no two
sealers share a base key, step and KID, except through the routes listed under "what core
does not see", below. The replay window, the policy for following a sender's ratchet, CTR
reservations and the framing are the `sframe` library's
([SFRAME-14](sframe.md#sframe-14-keys-from-a-tls-8-schedule)), as SRTP's window is `srtp`'s.

- **Derivation.** A KID's key and salt follow RFC 9605 §4.4.2 for suite `0x0004`.
  The schedule retains the current base key. Each derivation erases its keyed
  HMAC state and intermediate secrets before returning.
  [SFrame schedule vectors](../../core/std/tests/sframe_schedule.hirsel).
- **Directions.** RFC 9605 §4.4.1 stores one base key per KID and marks each "usable for
  encryption or decryption, never both". A schedule therefore fixes the direction per KID,
  and the use names it:
  - `sframe_import(receive)` opens every KID and seals none.
  - `sframe_import(send,<kid>,<bits>)` seals exactly the KIDs of its **block**,
    `kid ≤ KID < kid + 2^bits`, and opens exactly the KIDs outside it. `bits` runs
    from zero to the KID block bit limit. `kid` is a multiple of `2^bits` below `2^64` and both are minimal decimal. `hirsel run`
    refuses a grant with any other spelling, and a `seal` or `unwrap` policy with one is
    `Invalid`.
  - A sender-keys sender (RFC 9605 §5.1) holds its own key as `send,<g·2^R>,<R>`, the block
    of every KID of generation `g`, and each receiver holds that key as `receive`. A fixed-KID
    sender key is `send,<kid>,0`. A group key shared by members with one KID each is one
    grant per member, `send,<own kid>,0`, which seals that member's KID and opens the others.
    One use carries both directions because two grants of one source, one to send and one to
    receive, would be two designations the spent mark cannot connect (imports, above).
  - `narrow` of an `sframe_import` use by a different `sframe_import` use is `Invalid`: a
    smaller block seals fewer KIDs but opens more, and `receive` opens the block's own KIDs,
    so no two distinct uses intersect in a use. A policy with two `sframe_import` uses is
    `Invalid`.
- **Steps.** The schedule is at a ratchet **step** of its base key, step 0 at import. Each step
  is a send epoch whose ledger holds KIDs. A step is never reached twice, because the ratchet
  only moves forward and HKDF is one-way. So a ledger retires when its step is left, and
  `(base_key, KID, CTR)` stays unique across steps as RFC 9605 §9.1 requires: the same KID at
  a later step is a new key. The schedule does not count steps or know a KID scheme; which
  KID a step sends under is the library's (SFRAME-8).
- **Step counts.** `steps` and `ahead` are `u64`. A count above the SFrame
  ratchet step limit per call is `Invalid`. A key further behind must be issued
  at its current step.
- **`sframe_ratchet(mut s, steps)`** advances by RFC 9605 §5.1, erases every
  superseded base key and refunds the retired ledger. Zero steps or a count
  over the limit gives `Invalid` before issue. It admits nothing and has no
  other refusal.
- **`sframe_sealer(mut s, steps, kid, floor)`** advances zero or more steps and
  issues a sealer for `kid` in one transition. It checks in order before issue.
  Each refusal leaves the schedule and ledger untouched.
  - `Invalid`: the count exceeds the step limit, the import is receive-only, or `kid` is outside the block.
  - `Issued`: `steps` is 0 and the current ledger holds `kid`, whether or not that sealer has
    since been dropped;
  - `Capacity(c)`: admission for the sealer and ledger entry fails.
  - On success, advance the requested steps, add `kid` to that step's ledger and
    issue the sealer with `floor` as its first permitted CTR.
- **`sframe_opener(s, ahead, kid)`** issues an opener for `kid` under the base key `ahead`
  steps past the current one. It erases the candidate base and leaves the
  schedule in place. `Invalid` for `ahead` over the step limit or a KID inside
  the send block. `Capacity(c)` for a refused opener charge. Any number may be
  issued. A receiver commits the candidate with `sframe_ratchet(s, ahead)` only
  after authenticating the frame (SFRAME-8).
- **`sframe_send_overlaps(s, first_kid, count)`** borrows an SFrame schedule and
  reports whether its send block intersects the `count` KIDs starting at
  `first_kid`. A receive-only schedule returns false for a valid range.
  An empty range, a range containing a KID above `2^64 − 1`, or a non-SFrame
  schedule gives `Invalid`. The query issues no key and leaves the schedule
  unchanged.
- **Packets.** The profile table, below, has SFrame's row. A sealer's `seq` is the CTR, and
  its `floor` is the first CTR it may seal: 0 for a fresh key, the stored reservation ceiling
  for a resumed one (SFRAME-5). An opener's `domain` is 0, and `Range` otherwise. Lifetime
  limits are the library's, as for the other protocols (above): the volume limit of
  SFRAME-5, the CTR's last value and the replay window.
- **What core does not see.** Within one run, the spent mark and the send-key registry give
  a base key one sealer per step and KID, whether the bytes arrive as one grant, two grants
  or a `seal`. Bytes one ratchet step apart are two keys to the registry: grants of
  `base_key[i]` and `base_key[i + 1]` as send keys to one run make two schedules whose steps
  overlap, and two runs never see each other's registry. Issuing a sender its current
  step's key once, to one run, is the issuer's duty, as for SRTP masters (imports, above). A key that reaches the run as program bytes, from a key
  distribution opened with `aead_open`, becomes a schedule only through `seal`. Its bytes
  stay where the program held them, and a recording of the `aead_open` holds them; `unwrap`
  cannot make an import use (replay, below).

**Header masks.** `header_mask(s, space, local)` gives the mask key of the sending (`local`)
or receiving side of `space`, for `Quic`, `QuicMultipath` and `Dtls13` schedules (`Invalid` otherwise).
The algorithm is the suite's: AES-128-ECB, AES-256-ECB or ChaCha20. `packet.mask(m, sample,
at)` returns 5 bytes computed from the 16 bytes `sample[at..at + 16]`. When those bytes are
not there, the call faults with `Bounds`, as an out-of-range index does.

The mask uses RFC 9001 §§5.4.3–5.4.4. QUIC applies all five bytes under §5.4.1.
DTLS 1.3 uses only the record-number bytes specified by RFC 9147 §4.2.3.

**Finished.** `finished(s, of, transcript_hash, mut out)` appends the Finished value of side
`of` and returns its length. Use RFC 8446 §4.4.4 (HashLen bytes) for `tls13` and
RFC 5246 §7.4.9 (12 bytes) for `dtls12`. `verify_finished` compares the expected
value with `received` in constant time. Other schedules give `Invalid` before
issue. Short output space gives `Capacity(c)` before issue. Both operations may
be called repeatedly.

**The profile table.** A sealer or opener holds the payload key, the base, and for CM the
authentication key. The base is the IV or salt placed at the start of `N` zero bytes. `N` is
12 for the AEAD algorithms and 16 for CM. The nonce is the base XORed with the domain and the
counter, each written big-endian into its field. `seq` is the counter. Its width bounds the
sealer and the opener (`Range` when exceeded).

| profile / space | algorithm | domain field | counter field and width | AAD in `buf[aad_at..at]`, then `extra` | tag |
| --- | --- | --- | --- | --- | --- |
| `Quic`, QUIC `Initial` and `Handshake` | the suite's AEAD | none | bytes 4..11, `pn < 2^62` | the header from its first byte; `extra` empty | 16 |
| `QuicMultipath`, `Application` | the suite's AEAD | path ID at bytes 0..3 (32 bits) | bytes 4..11, `pn < 2^62` | the header from its first byte; `extra` empty | 16 |
| DTLS 1.3 | the suite's AEAD | none | bytes 4..11, the full 64-bit sequence number of the epoch's protected records, any `u64`. The 48-bit limit belongs to the `DTLSPlaintext` wire field and does not apply here; the suite's usage limits are the library's ([RFC 9147 §4.5.3](https://www.rfc-editor.org/rfc/rfc9147#section-4.5.3)) | the unified header before record-number encryption ([RFC 9147 §4](https://www.rfc-editor.org/rfc/rfc9147#section-4)); `extra` empty | 16 |
| TLS 1.3 | the suite's AEAD | none | bytes 4..11, 64 bits | the 5-byte record header; `extra` empty | 16 |
| DTLS 1.2 AES-GCM | AES-GCM | none | bytes 4..11: the explicit nonce. A sealer's `seq` is the 48-bit sequence number (`< 2^48`), and the sealer writes the schedule's `epoch` at bytes 4..5 and `seq` at 6..11; an opener's `seq` is the 8 transmitted bytes read big-endian, any `u64` | none (`aad_at = at`); `extra` the 13 bytes `epoch ‖ seq ‖ type ‖ version ‖ length` from the record ([RFC 6347 §4.1.2.1](https://www.rfc-editor.org/rfc/rfc6347#section-4.1.2.1)) | 16 |
| DTLS 1.2 ChaCha20 | ChaCha20-Poly1305 | none | bytes 4..11: `epoch ‖ seq`. A sealer's `seq` is the 48-bit sequence number, with the schedule's `epoch` prepended as for AES-GCM; an opener's `seq` is the 8 bytes `epoch ‖ seq` from the record header | as AES-GCM | 16 |
| SRTP AEAD `Rtp` | AES-GCM | SSRC at bytes 2..5 | bytes 6..11, `ROC ‖ SEQ < 2^48` ([RFC 7714 §8.1](https://www.rfc-editor.org/rfc/rfc7714#section-8.1)) | the RTP header; `extra` empty | 16 |
| SRTCP AEAD `Rtcp` | AES-GCM | SSRC at bytes 2..5 | bytes 8..11, the 31-bit index (`< 2^31`) (§9.1) | `E = 1`: the first 8 bytes; `E = 0`: the whole compound packet, with an empty plaintext. `extra` the 4 bytes `E ‖ index` (§9.2, §9.3) | 16 |
| SRTP CM `Rtp` | AES-128-CM, then HMAC-SHA1-80 | SSRC at bytes 4..7 | bytes 8..13, index `< 2^48` ([RFC 3711 §4.1.1](https://www.rfc-editor.org/rfc/rfc3711#section-4.1.1)) | the RTP header; `extra` the 4-byte ROC (§4.2) | 10 |
| SRTCP CM `Rtcp` | as SRTP CM | SSRC at bytes 4..7 | bytes 10..13, index `< 2^31` | the RTCP header; `extra` `E ‖ index` (§3.4) | 10 |
| SFrame, suite 0x0004 | AES-128-GCM | none: each KID has its own key and salt | bytes 4..11, the full 64-bit CTR, so the nonce is `sframe_salt XOR` the CTR as 12 bytes big-endian ([RFC 9605 §4.4.3](https://www.rfc-editor.org/rfc/rfc9605#section-4.4.3)) | RFC framing: the SFrame header, with `extra` the metadata. Ranged framing: the whole AAD of [SFRAME-9](sframe.md#sframe-9-the-ranged-framing), with `extra` empty | 16 |

A `Quic` opener refuses a nonzero domain as `Range` before issue.

The DTLS 1.2 GCM sealer's counter is the record number, which the caller also writes as the
8-byte explicit nonce. A peer may choose any explicit nonce, and it is independent of the
record number in the AAD, so an opener takes the transmitted bytes. The four-byte IV belongs
to the DTLS 1.2 AES-GCM rows alone.

SRTCP's byte order differs by algorithm. Under AEAD the tag comes before `E ‖ index`: the
caller seals, then appends the 4 bytes. On receipt it reads the 4 bytes, truncates them, and
passes them as `extra` to `open`. Under CM `E ‖ index` comes before the tag: the sealer puts
the tag after the ciphertext, and the caller moves it 4 bytes on. On receipt it moves the tag
back before calling `open`. That is a 14-byte copy each way on a low-rate stream.

With `E = 0` under CM, nothing is encrypted and the whole RTCP compound packet is
authenticated and stays clear (RFC 3711 §3.4). The caller passes `at = len(buf)`, so the
plaintext is empty and `buf[aad_at..]` is all authenticated data.

**Sealing.** `packet.seal(mut c, seq, mut buf, aad_at, at, extra)` seals in place. The bytes
`buf[aad_at..at]` and then `extra` are authenticated as one byte string, with no padding at
the boundary. The bytes `buf[at..]` are encrypted where they lie. The tag is appended after
them, and the result is the tag's length. For CM the tag is the HMAC-SHA1 of
`buf[aad_at..at] ‖ ciphertext ‖ extra`, truncated to 10 bytes (RFC 3711 §4.2). Bytes before
`aad_at` are not read or changed, so a datagram that coalesces packets seals each one at its
own offset. `packet.seal_into(mut c, seq, src, from, mut dst, aad_at, extra)` authenticates
`dst[aad_at..] ‖ extra` and appends the ciphertext of `src[from..]` and the tag to `dst`. It
answers the number of bytes appended. A forwarding server writes each subscriber's header
into that subscriber's buffer and seals the one shared payload behind it, without copying the
plaintext first.

Each seal checks, in order, before issue and with no effect. A refusal consumes no counter.

- `Bounds`, a fault of the program: `aad_at <= at <= len(buf)` fails, or
  `aad_at <= len(dst)` or `from <= len(src)` fails.
- `Range`: `seq` exceeds the profile's counter width.
- `Reused`: `seq` is below the sealer's `floor`, or not above a counter it has sealed.
- `TooLong`: the plaintext `p` or the authenticated length `a` exceeds the algorithm's
  per-message bound, computed with checked arithmetic. AES-GCM allows `p <= 2^36 − 32` and
  `a <= 2^61 − 1` bytes ([SP 800-38D §5.2.1.1](https://nvlpubs.nist.gov/nistpubs/Legacy/SP/nistspecialpublication800-38d.pdf)).
  ChaCha20-Poly1305 allows `p <= 2^38 − 64` and `a <= 2^64 − 1`
  ([RFC 8439 §2.8](https://www.rfc-editor.org/rfc/rfc8439#section-2.8)). AES-CM allows
  `p <= 2^20` bytes, 65,536 blocks: RFC 3711 §4.1.1 reserves exactly the counter block's low
  16 bits within a packet, and these are zero at its start by the layout above.
- `Capacity(c)`: the spare of `buf` or `dst` is shorter than the appended bytes, with their
  length as `requested`. A failed `len + tag` computation counts as short.
- `Capacity(c)`: the AAD scratch, below, is refused.

A seal then always succeeds, and it never waits.

**Opening.** `packet.open(c, domain, seq, mut buf, aad_at, at, extra)` opens in place. The
last tag-length bytes of `buf` are the tag, and `buf[at..len − tag]` is the ciphertext. When
the tag verifies, the ciphertext becomes the plaintext in place, the tag is truncated away,
and the result is the plaintext's length. `packet.open_into(c, domain, seq, src, aad_at, at,
extra, mut dst)` reads the same layout from `src` and appends the plaintext to the spare of
`dst`. An open takes `c` as a view. Each open checks before issue, with no effect:

- `Bounds`: `aad_at <= at <= len(buf)` fails, or the same for `src`.
- `Range`: `domain` or `seq` exceeds its field.
- `TooLong`: as for a seal.
- `Capacity(c)`, `open_into` only: the plaintext, `len − tag − at` bytes, or 0 when the
  input is shorter than `at + tag`, does not fit the spare of `dst`.
- `Capacity(c)`: the AAD scratch is refused.

As a delivery it gives `Tampered` when the bytes after `at` are shorter than the tag, or the
tag does not verify. A wrong key, nonce, AAD byte, ciphertext byte or tag byte gives the same
answer, and nothing more. After `Tampered` from a short input, `buf` is unchanged, because
there is no ciphertext/tag partition to clear. After `Tampered` from a failed tag, `open`
leaves `buf` at its length, with `buf[at..len − tag]` zeroed and all other bytes unchanged.
`open_into` never changes `dst` on a refusal. No unverified plaintext reaches the program.
Every algorithm verifies tags in constant time.

**AAD scratch.** All backends authenticate the two AAD spans as one string.
When both spans are nonempty, any AEAD seal or open admits their summed byte
length before issue from the current limit and refunds it at return. The charge
is independent of CPU and backend. This applies to SRTCP AEAD and to SFrame RFC
framing with metadata. Single-span AEAD and CM admit no AAD scratch.

**State, lifetime and erasure.** Hirsel zeroes the following storage it owns
before release or reuse.

- The agreed value is erased once the handshake or master secret is derived.
  Schedule master and traffic secrets, key blocks, exporter output and Finished
  keys are erased on replacement or drop.
- SFrame base keys are erased on ratchet or drop. Intermediate secrets, copies
  used for lookahead, padded HMAC key blocks, inner digests and ratchet PRKs
  are erased by the operation using them.
- Sealer and opener IVs and bases are erased on drop. The VAES provider's owned
  AES key schedule and GHASH table are also erased.
- An import erases the bytes it spends before returning, including on a
  delivered refusal that consumes the secret.

Consuming a share ends custody of its private key, including when construction
fails after issue. A pre-issue refusal returns the share intact. Hirsel's
erasure guarantee excludes crypto-library-owned keys (including parsed signing
keys, ephemeral shares, non-VAES AEAD and HMAC keys), registers and stack
spills. The simulation libraries provide their own erasure where implemented.

**Charge and steps.** Each charge is admitted before issue from the current limit and paid by
that limit ([MEM-19](budgets.md#mem-19-limits)). A refund after a unit move reaches the
admitting limit ([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)). A failed
construction refunds everything it admitted before it returns.

| item | admits | refunded |
| --- | --- | --- |
| `KeyShare` | 64 | at drop, or when a constructor consumes the share after schedule admission. A pre-issue refusal returns the charged share |
| `Schedule` (each constructor and `srtp`) | 512 | at drop |
| agreement registry entry (`tls13`, `dtls12`, `agree`) | 48, together with the schedule or the agreed Secret | when the entry retires, possibly after schedule drop. A refused construction refunds it at once |
| send-key registry entry (SFrame send import) | 48, together with the schedule | at run end. A refused import refunds it at once |
| a ledger entry (each issued sealer) | 16 | when its ledger retires |
| `Sealer`, `Opener` | 1024 | at drop |
| `HeaderMask` | 512 | at drop |
| an agreed Secret (`agree`) | 64, `round_up_8(32 + 32)` | when its last designation is released (TLS-5). A refused agreement refunds it at once |
| a `sign_key` or `sign_key_from_seed` document | `round_up_8(len + 32)`, `len` being the document's length: 48 for Ed25519, 138 for P-256, 54 for ML-DSA-65 | when its last designation is released (TLS-5) |
| the AAD scratch | `len(buf span) + len(extra)` | at the call's return |

Every TLS-8 operation takes one call step and never waits. Signing also takes
the work steps for its algorithm and message length under
[MEM-30](budgets.md#mem-30-step-bounds). `sign_key`, `sign_key_from_seed` and
`public_key` take the weight of their algorithm's `secret.sign` row, with no units, before
issue: each does at most the fixed work of one signature, a fixed-base scalar multiplication
for Ed25519 and P-256 and, for ML-DSA-65, the key expansion each signature repeats.
`public_key` with `Rs256` reads the modulus and exponent and takes only its call step.
`agree` takes the weight of its group's `secret.agree` row, with no units, before issue:
one variable-base scalar multiplication. The ratchet step limit
bounds work per call. Packet lengths do not add a per-byte step charge.

**Replay and recording.** Whether key material can be recomputed on replay is a property of
its own, separate from opacity. A `Secret` **has bytes on replay** when the operation that
made its bytes is recomputed on replay: `seal`, `sign_key` with a virtual `Random`, and
`agree` of a share that is not opaque (`share`, `narrow` and `provide.secret` designate the same bytes). A grant, a derivation
(`sign_key_from_seed` among them), an `unwrap`, a host `sign_key` and `agree` of an opaque share make bytes that a replay does not have, whatever their
opacity (TLS-5 replays every use of them from the recording). An unwrap under a
program-sealed KEK is not opaque and still has no bytes on replay. A share, schedule,
sealer, opener or mask has bytes on replay exactly when it is not opaque. Every import reads
a secret with bytes on replay or an opaque one. No unwrap or derivation can make an import
use: `unwrap` refuses `uses` holding one, even for a blob the program wrote itself under a
KEK it sealed, and the derivation child set has none. So every share and schedule, and
every object made from one, has bytes on replay exactly when it is not opaque.

An operation **passes the replay point**
([CAP-8](capabilities.md#cap-8-the-replay-point)) exactly when it draws from a host `Random`,
reads key material without bytes on replay (any opaque object, or a `Secret` as above),
observes an agreement registry verdict at a `tls13`, `dtls12` or `agree`, or is an
`import_srtp`, `import_traffic` or `import_sframe`, which observes the run-wide spent mark. A virtual `Random`
counts as a host one in a unit where its operations pass the replay point
([unit recordings](../recording.md#unit-recordings): one made in another unit, or one
whose home has sent it out of its unit), and a `Secret` or key object that arrived from another unit
has no bytes on replay there.
The registry is a run-wide input to the unit. The root records each verdict, including
a verdict for a wholly virtual agreement. Replay reads the verdict from the tape and
never recomputes it. An entry's retirement depends on shares in every unit, so its refund
is an input of the unit that paid it, supplied from that unit's stream; replay never
retires an entry from its own share count. The same holds for a `Secret` designation and
the sealed bytes behind it, whose holders are counted run-wide.
The run tape records the root unit. Every other TLS-8 operation is **wholly virtual**. It is recomputed on replay as it
was computed live, with no frame, and its virtual draws advance the stream exactly once
either way. This is core's rule for virtual providers. An operation that does both, such as
`sign(P256)` of a virtually drawn key with a host `Random`, passes the replay point as a
whole: its virtual inputs are in the issue frame, and it draws nothing from the virtual
stream. So does `sign` of any algorithm with a key that has no bytes on replay and a
virtual `Random`, such as a key unwrapped under a sealed KEK: live, it signs from the
run-owned bytes. On replay the signature comes from the delivery, and the virtual stream
advances as it did live: not at all for P-256, Ed25519 and RS256, since RFC 6979, Ed25519
and RS256 draw nothing, and by one 32-byte draw for ML-DSA-65. `sign(P256)` and
`sign(MlDsa65)` with an opaque key and virtual `Random` give `Denied` (randomness, above). A schedule from a wholly virtual agreement uses the recorded registry verdict.
The peer keys, hashes and received packets still suffice to compute its keys.

When an operation passes the replay point, it writes one issue frame and one delivery frame,
and a packet sealed and masked passes it twice. An issue frame holds every argument that can
change the result, by the canonical-arguments rule ([recording](../recording.md)), and the
spare of every `mut` buffer the call appends to. A delivery holds the origin of every object
the call makes. Admissions happen before issue, except an import's (above), live and on replay alike, so a replay makes
the same charges. On replay, the delivery comes from the tape and the program state changes
as follows. A ledger changes only in the rows that say so.

| operation | issue holds | delivery holds | on replay |
| --- | --- | --- | --- |
| `key_share`, host | `Random`'s identity, group, `public`'s spare | the public key and the share's origin, or a refusal | `public` gains the delivered bytes; the share has no key |
| `sign_key`, host | algorithm, `Random`, policy, spare | public key and designation origin | as above; the designation has no bytes |
| `sign_key_from_seed` | seed designation, algorithm, policy, spare | public key and designation origin, or a refusal | `public` gains the delivered bytes; the designation has no bytes |
| `public_key` of a key without bytes on replay | key designation, algorithm, `out`'s spare | the public key or a refusal | `out` gains the public key |
| `sign` | key designation, algorithm, `Random` identity, `msg` by the canonical-arguments rule, `out`'s spare | the signature or a refusal | `out` gains the signature |
| `agree` | share origin, group, policy, `peer` | the registry verdict and its position, which designates an opaque share's Secret | the share is consumed and its 64 refunded. On success the registry gains an entry for both sides. The Secret has no bytes when the share is opaque; from a virtual share it is agreed again as live, after the recorded verdict. A refusal refunds as live |
| `tls13`, `dtls12` | share origin, profile, suite, side, epoch, `peer`, randoms and hashes | the schedule's origin, or `Invalid` or `Issued` | the share is consumed and its 64 refunded. On success the registry gains an entry with the live share count, and the schedule has no secrets when opaque; a virtual one computes its secrets as live, after the recorded verdict. A refusal refunds as live |
| `import_srtp`, `import_traffic`, `import_sframe` | designation, profile or suite | schedule origin or refusal, including custody | Follow the Imports rule for custody and charging against the replay's own limit. |
| `application` | schedule origin, `finished_hash` | done or a refusal | the stage changes as live |
| `key_update` | schedule origin, `local` | done or a refusal | the generation of that direction changes and its old ledger retires, refunding its entries, as live |
| `retire` | schedule origin, space | done or a refusal | the space is spent and its ledgers retire, refunding their entries, as live |
| `srtp` | schedule origin, profile | the child schedule's origin, or a refusal | the parent's `srtp` is used; the child has no secrets |
| `finished` | schedule origin, side, hash, `out`'s spare | the value or a refusal | `out` gains the value |
| `verify_finished` | schedule origin, side, hash, `received` | the verdict or a refusal | none |
| `sealer` | schedule origin, space, domain, floor | the sealer's origin or a refusal | on success the current send epoch's ledger gains the domain |
| `opener` | schedule origin, space | the opener's origin or a refusal | no ledger changes |
| `next_opener` | schedule origin | the next receive opener's origin or a refusal | no phase or ledger changes |
| `header_mask` | schedule origin, space, `local` | the mask's origin or a refusal | no ledger changes |
| `sframe_sealer` | schedule origin, `steps`, KID, floor | the sealer's origin or a refusal | on success, when `steps` is not 0, the step changes and the old ledger retires, refunding its entries, as live; the current ledger gains the KID |
| `sframe_opener` | schedule origin, `ahead`, KID | the opener's origin or a refusal | no ledger changes, and the step does not change |
| `sframe_ratchet` | schedule origin, `steps` | done or a refusal | the step changes and its ledger retires, refunding its entries, as live |
| `seal`, `seal_into` | sealer origin, `seq`, offsets, the plaintext and AAD spans and `extra` by the canonical-arguments rule | every byte written (ciphertext and tag), or a refusal | `buf` or `dst` gets the delivered bytes at the same range and length; the high-water mark becomes `seq` |
| `open`, `open_into` | opener origin, `domain`, `seq`, offsets, the input spans and `extra` by the canonical-arguments rule | the plaintext, or `Tampered` with a reason: short or tag | success: the plaintext replaces the ciphertext and the length drops by the tag, or `dst` gains it; tag failure: `buf[at..len − tag]` is zeroed; short: `buf` unchanged; `dst` unchanged on any refusal |
| `mask` | mask origin, the 16 sample bytes | the 5 mask bytes | the 5 bytes |

A recorded successful open on an opaque path contains the entire plaintext,
including through `open_into`. Credential-bearing recordings are opt-in and
owner-readable. [Credential recordings](../recording.md#credentials).

**Timing.** Payload cryptography, PRFs, tag and Finished comparisons, and
X25519 and P-256 scalar multiplication run in constant time with respect to
secret values. All supported CPU paths produce the same bytes.

**Packet cost.** The non-recording release build has a cost target on x86-64 with VAES and
VPCLMULQDQ. In-place and into-buffer seal and open of a 1,200-byte QUIC
`Aes128GcmSha256` packet must allocate nothing and add at most 30 ns to
ring's fused AES-CTR/GHASH call. Compare expanded keys and equal payloads
in one locked run on one pinned CPU. The baseline starts with its AAD
accumulator ready. The packet operation includes AAD, nonce and tag work.
The target applies only to this algorithm and CPU profile.

SCTP uses [`crc32c.update`](../../core/std/api/crc32c.md).

**Signing key laws.** These sit with the agreement laws in
`core/std/tests/secret_agree.hirsel`, except the charge law, which joins the
`secret.sign` charge cases in `core/std/tests/work_steps.hirsel`.

- **`sign_key_from_seed_vectors`.** It catches a seed expanded with the wrong hash, domain
  or encoding. An Ed25519 seed holding the secret key of RFC 8032 §7.1 TEST 1 gives that
  test's public key, and `sign` of its empty message gives its signature. ML-DSA-65 is
  covered by [ML8](core-crypto.md#ml-dsa-65-laws). *Oracle:* RFC 8032 §7.1 and the ML8
  sources.
- **`sign_key_draw_used_as_is`.** It catches a key generator that hashes, clamps or
  reorders its draw before use. Over a `provide.random_tape`, `sign_key(Ed25519)` with
  the TEST 1 secret key gives the TEST 1 public key, `sign_key(MlDsa65)` with the `ξ` of
  ACVP keyGen test group 2 test case 26 gives that case's `pk`, and `sign_key(P256)` with
  the private key of RFC 6979 Appendix A.2.5 gives that appendix's public point.
  *Oracle:* RFC 8032, ACVP and RFC 6979.
- **`mldsa_seed_form_only`.** It catches an importer that accepts the expanded or the
  both form, so that two documents sign as one key. `public_key` of the RFC 9881
  Appendix C.1.2.1 seed-form key gives the Appendix C.2 ML-DSA-65 public key. The
  Appendix C.1.2.2 expanded and C.1.2.3 both forms of the same key give `Invalid`.
  *Oracle:* RFC 9881 Appendix C.
- **`seed_use_gates_expansion`.** It catches a seed accepted under a use that names
  another purpose, which would make `public_key` of any MAC key or KEK an unkeyed
  fingerprint of it. `sign_key_from_seed` of a 32-byte secret whose policy is `kdf` gives
  `Denied`, and a policy of `seed(ed25519) mac` gives `Invalid` before issue.
  *Oracle:* the use table and the stand-alone rule of TLS-5.
- **`no_virtual_nonce_for_opaque_key`.** It catches a program that picks the nonce or
  `rnd` of a key it never held. `sign(P256)` and `sign(MlDsa65)` of a host-generated key
  with a `provide.random_tape` give `Denied` before issue, and the tape is not advanced.
  *Oracle:* the no-mixing rule above.
- **`public_key_forms`.** It catches a wrong encoding of the public key handed out.
  `public_key` gives the RFC 8032 TEST 1 public key for Ed25519, `04 ‖ X ‖ Y` of RFC 6979
  Appendix A.2.5 for P-256, the RFC 9881 Appendix C.2 key for ML-DSA-65, and, for the
  RS256 key of RFC 7515 Appendix A.2, the DER `RSAPublicKey` of its `n` and `e`.
  *Oracle:* those RFCs.
- **`sign_mldsa65_reference_charge`.** It catches an ML-DSA-65 signature charged the
  Ed25519 row or not charged per message unit. `secret.sign` with `MlDsa65` of an
  `L`-byte message charges the call step plus the `secret.sign` `MlDsa65` row of
  [MEM-30](budgets.md#mem-30-step-bounds) at `L`, read from the table, and `sign_key`,
  `sign_key_from_seed` and `public_key` of that algorithm charge the row's weight alone.
  *Oracle:* the MEM-30 row.
- **`agree_matches_rfc8291`.** It catches an agreement that is not the SEC 1 X coordinate,
  or a Secret that is not the agreed value. Over a `provide.random_tape` holding RFC 8291
  Appendix A's `as_private`, `key_share(P256)` gives its `as_public`. `agree` with its
  `ua_public`, then `derive_hkdf_sha256` of the Secret to the IKM and of the IKM to the CEK,
  seals its plaintext under its `NONCE` to its ciphertext. *Oracle:* RFC 8291 Appendix A.
- **`agree_refuses_off_curve_peer`.** It catches a P-256 peer key accepted off the curve.
  `agree` of a P-256 share with RFC 8291's `ua_public` whose last bit is flipped gives
  `Invalid`. *Oracle:* the agreement rules above.

**Laws.**

- [Agreement and packet cipher laws](../../core/std/tests/secret_agree.hirsel)
- [SFrame schedule laws](../../core/std/tests/sframe_schedule.hirsel)
- [Packet cipher runtime tests](../../crates/hirsel-core-rt/src/host/os_tls/packet_cipher/tests.rs)
- [Schedule replay laws](../../crates/hirsel-core-rt/src/tape/key_share_tests.rs)
- [SFrame replay laws](../../crates/hirsel-core-rt/src/tape/sframe_tests.rs)

### TLS-9: Server handshake

```hirsel core
pub opaque resource type Hello
pub type TlsFailure = Certificate(CertFailure) | Name | Alpn | Roots | Protocol(u8) | Closed | Truncated | Chain | Key | Settings(TlsSetting) | Unrequested
pub type TlsSetting = Document | AlpnCount | TicketCache | CommittedCiphertext
pub type CertFailure = UnknownIssuer | NameMismatch | Expired | NotYetValid | Invalid | Absent
pub fn hello(take s: Socket, until: Until) -> Result[Hello, NetError] waits
pub fn server_name(h: Hello) -> View[String] in h
pub fn alpn_offers(h: Hello) -> View[List[Bytes]] in h
pub fn accept(take h: Hello, chain: List[Bytes], key: Secret, alpn: List[String], until: Until) -> Result[(ReadHalf, WriteHalf, Option[u64]), NetError] waits
pub type TicketKey: send { key: Secret, issued_at: u64 }
pub fn accept_with_tickets(take h: Hello, chain: List[Bytes], key: Secret, alpn: List[String], keys: List[TicketKey], until: Until) -> Result[(ReadHalf, WriteHalf, Option[u64]), NetError] waits
pub type ClientIdentity: send = SingleSan | Expected(String)
pub fn accept_verified(n: Net, take h: Hello, chain: List[Bytes], key: Secret, roots: Bytes, identity: ClientIdentity, alpn: List[String], until: Until) -> Result[(ReadHalf, WriteHalf, Handshake), NetError] waits
pub fn verified_name(w: WriteHalf) -> View[String] in w
```

`hello` pauses after the ClientHello so the program can use its SNI to select
or mint a certificate, or decline the connection. `accept` resumes with the
chosen chain and key.

| type | kind | bounds | logical size | cleanup |
|---|---|---|---|---|
| `Hello` | resource, mechanical | `send` | 8 | one nonblocking attempt to send a fatal `unrecognized_name` alert, then close |


**`tls.hello`.** It consumes `s`, an accepted TCP socket, and reads records until the
client's ClientHello is complete.

- **Name.** `server_name(h)` borrows the ASCII-lowercase DNS name without its
  trailing dot. A nonempty result has 1–253 bytes from `a`–`z`, `0`–`9`, `-`,
  `_` and `.`. Its storage carries no charge. Missing SNI yields the empty
  string. For interoperability, an IP literal also yields the empty string
  although RFC 6066 §3 forbids sending it. Any other invalid host name or an
  extension without a host name gives `Tls(Protocol(0))` after `illegal_parameter`.
  Two host names give the same result after `decode_error`.
- The name is an unauthenticated input for certificate selection. No authority
  check reads it.
- **ALPN offers.** `alpn_offers(h)` borrows the protocol names of the ClientHello's
  `application_layer_protocol_negotiation` extension, in the client's order (RFC 7301
  §3.1). Each is the name's 1 to 255 bytes, unchanged: a name is opaque bytes and need not
  be text (RFC 8701 reserves values that are not UTF-8). A ClientHello without the
  extension yields the empty list. The storage carries no charge, and the ClientHello's
  size limit bounds it. An extension that does not tile exactly into nonempty names gives
  `Tls(Protocol(0))` after `decode_error`. Like the name, the offers are unauthenticated
  input: `accept` still chooses the protocol from its own `alpn`, and reading the offers
  changes nothing about the handshake. A TLS-ALPN-01 responder (RFC 8737 §3) is the
  intended reader: it recognises a hello whose offers include `acme-tls/1`.
- **Server STARTTLS.** `s` may be an accepted socket that `net.join` rebuilt after a
  plaintext exchange ([NET-7](net.md#net-7-owned-connections)), such as a PostgreSQL
  `SSLRequest` answered `S`, or a [PROXY v2 header](launch.md#the-header-required-checked-consumed-exactly)
  read by `proxy.accept`. A byte that arrived after the go-ahead and before the
  ClientHello is read as TLS. Plaintext injected there therefore fails the handshake and
  never reaches the program.

Before issue, `hello` requires a host or served accepted TCP socket, including
one rebuilt from its halves by `net.join`. A connected socket or a Unix socket
gives `Denied`. Refusal closes `s` and has no other host effect.

When the provider is asked to read the ClientHello, these failures are possible:

| case | result |
|---|---|
| the bytes are not a TLS ClientHello, or it is malformed or larger than the provider's handshake limit | `Tls(Protocol(0))` |
| the client sent a fatal alert | `Tls(Protocol(d))` |
| the transport ended before the ClientHello was complete | `Tls(Closed)` |
| a transport error | `Reset`, `Unreachable` or `Other(errno)` |
| `until` passed | `TimedOut` |
| the task was cancelled | `Aborted` |

On every failure or refusal, `s` is closed exactly once with no TLS state left, as in TLS-1.
On success, `s` lives on in the `Hello` together with the ClientHello the provider read.

**Dropping a `Hello`** declines the connection. The runtime makes one nonblocking attempt
to send the 7-byte plaintext alert record `15 03 03 00 02 02 70`: a fatal
`unrecognized_name` (112, RFC 8446 §6 and RFC 6066 §3). Then it closes the socket. Like
any drop, it cannot wait or fail and passes no replay point. A client that sent bytes after
its ClientHello may see a reset instead of the alert. For an unknown or absent
name the program chooses whether to decline or to serve a default certificate.

**`tls.accept`.** It consumes `h` and performs a TLS 1.3 server handshake with `chain` and
`key`.

- **Chain.** Supply DER certificates in RFC 8446 §4.4.2 order, leaf first.
  Verification of the chain, validity period and name belongs to the client.
  The provider reads the leaf only as far as its SubjectPublicKeyInfo, so a
  critical extension it does not know, such as RFC 8737's acmeIdentifier, is
  served.
- **Key.** `key` is a `Secret` whose policy holds `tls_serve` (TLS-5). Its bytes are a
  PKCS#8 private key of one of TLS-5's signing kinds other than ML-DSA-65, subject to the
  same RSA modulus range. The server offers no ML-DSA signature scheme, so an ML-DSA-65
  key gives `Tls(Key)`. Its public half must be the leaf's subject public
  key. Under RFC 8446 §4.2.3 the supported signatures are `ed25519`,
  `ecdsa_secp256r1_sha256` and RSA-PSS-RSAE with SHA-512, SHA-384 or SHA-256,
  selected in provider preference order from the client's offer.
- **ALPN.** `alpn` lists the protocols the server supports, in its order of preference,
  with TLS-1's limits. If the client offered ALPN and some entry of `alpn` is among its
  offers, the server chooses the first such entry, and the result's `Option[u64]` is that
  entry's index in `alpn` (RFC 7301 §3.2). Two nonempty lists with no overlap
  produce the `no_application_protocol` alert. If either list is empty the
  result is `None`.
- **Version and features.** Only TLS 1.3 is offered. A client that offers only TLS 1.2
  passes `hello` and then fails `accept` with `Tls(Protocol(0))`, after the
  `protocol_version` alert. `tls.accept_with_tickets` takes the same arguments
  as `accept` plus a full `List[tls.TicketKey]` before the deadline. Each row
  holds an opaque `tls_ticket` Secret and its issuance time in Unix milliseconds.
  The server issues stateless tickets with the newest key aged less than 12 hours.
  It accepts tickets under a supplied key aged less than 24 hours, including
  after encryption rotates to a newer key. Future keys are ineligible. A missed
  or expired ticket falls back to a full handshake. The server binds the ticket
  to the leaf digest and key issuance timestamp. The TLS provider checks the SNI, suite and PSK binder. An empty
  snapshot, ordinary `accept`, and `accept_verified` issue no tickets.
  Key logging, stateful session storage and early data (0-RTT) are disabled. Once both
  Finished messages are through, the traffic secrets pass from the handshake to the
  provider's own TLS 1.3 records, the same records `tls.connect` uses (TLS-2): they
  seal into the session's committed-ciphertext slot and send it zero-copy where the
  socket's ring does, and no secret reaches the program or any other process. A server's records pace a new
  connection: the first 64 KiB of application bytes go in records whose wire
  form fits one 1,400-byte TCP segment (1,378 bytes of plaintext), so the peer opens each
  as its segment arrives during slow start, and later bytes go in full 16 KiB records. An
  accepted session's socket sets `TCP_NOTSENT_LOWAT` to 16 KiB: it reports writable only
  once its unsent bytes fall below one full record, so a later urgent write does not queue
  behind megabytes the peer has not yet asked for. `accept` requests no client certificate; `accept_verified` requires one
  (client certificates, below). Neither computes a channel binding value (TLS-6).

Checks before issue. Each sends one nonblocking fatal `internal_error` alert (80), closes
the connection, and has no other host effect:

1. `key`'s policy does not hold `tls_serve`: `Denied`.
2. `Tls(Chain)` if `chain` is empty, exceeds the server certificate chain entry
   limit, or contains an entry other than exactly one DER X.509 `Certificate`
   (RFC 5280 §4.1) with no trailing bytes. The same refusal applies when
   `4 + Σ(5 + DER length)` exceeds 65,535 bytes, the largest RFC 8446 §4.4.2
   Certificate message body that `tls.connect` reads. The check
   examines only the outer structure and verifies no signature.
3. `alpn` breaks TLS-1's limits: `Tls(Alpn)`.

When the provider is asked to perform the handshake, these failures are possible:

| case | result |
|---|---|
| `key` is not PKCS#8 of a supported kind, its public key is not the leaf's, or the leaf does not parse | `Tls(Key)`. A fatal `internal_error` alert is attempted, and no ServerHello is sent. |
| the client's offer leaves no common version, cipher suite, group or signature scheme | `Tls(Protocol(0))` |
| the client offered ALPN and nothing matched | `Tls(Protocol(120))`, after sending that alert |
| the client sent a fatal alert | `Tls(Protocol(d))` |
| the server detected any other protocol violation | `Tls(Protocol(0))` |
| the transport ended before the handshake finished | `Tls(Closed)` |
| a transport error | `Reset`, `Unreachable` or `Other(errno)` |
| `until` passed | `TimedOut` |
| the task was cancelled | `Aborted` |

`Tls(Key)` can reveal whether the supplied leaf's public key matches the secret.

`accept` consumes `h` on every result. Success returns two TLS-2 halves and
the negotiated index after the server sends Finished and verifies the client's
Finished. A receive on the returned half yields application plaintext.

The provider borrows the run-owned PKCS#8 document without copying it. An
indeterminate key match also gives `Tls(Key)`. A host randomness failure during
loading or signing ends the run under TLS-8. The parsed key is released on
success, failure or abort, or, for a provider cache, with its designation.
There is no erasure guarantee for library-owned parsed keys or stack temporaries.
`tls_serve` exposes only the handshake outcome to the program and the
CertificateVerify to the peer. TLS-5 governs rendering and diagnostics.

**Server halves.** `accept` binds no verified name to its stream. On its
write half `send_secret`, `scram_sha256` and `scram_final_len` give `Denied` before
issue. `net.join` gives `Unjoined`. [NET-7](net.md#net-7-owned-connections).

**Authority.** A server needs an accepted socket under its listener's authority
and a `Secret` permitting `tls_serve`. `accept` takes no `Net` argument and needs
no `Tls` rule. A file grant supplies the PKCS#8 document in DER.

**Client certificates.**

`tls.accept_verified` is `tls.accept` with one more requirement: the client must present a
certificate, and the provider must verify it under a trust rule that `n` was granted. On
success the client's name is the stream's verified name, exactly as the name a client
verified is on a stream from `tls.connect`. Everything `accept` specifies for `h`, `chain`,
`key`, `alpn`, the version, tickets and the result's consumption of `h` holds unchanged.
`tls.accept` itself does not change: it requests no certificate and binds no name.

The rule is a `Net` rule of its own kind:

`TlsClient <names> <lo>-<hi> Roots=sha256:<64 hex>`

- `<names>` is a TLS-3 pattern list, with TLS-3's grammar, normalisation and coverage. A
  bare `*` covers every name the pinned roots certify.
- `<lo>-<hi>` is checked against the local port of the accepted socket, the port the
  client connected to. The peer port of an accepted socket is the client's ephemeral port
  and names nothing.
- The trust is always a pinned bundle: the SHA-256 over the bytes of `roots`. There is no
  `System` form, and the launcher refuses one. The host's root store lists authorities for
  public server names, and no deployment means "any client a public CA certified".

In Hirsel the rule is `TlsClient(names: String, ports: (u16, u16), roots: Bytes)`, where
`roots` holds the 32 raw digest bytes; any other length is `Invalid`
([NET-6](net.md#net-6-network-rules)). `net.narrow` intersects `TlsClient` rules with
`TlsClient` rules only, as TLS-3 intersects `Tls` rules: names as sets, ports as ranges,
and roots only when equal. A `Tls` rule never covers an accepted stream, and a `TlsClient`
rule never covers a `tls.connect` handshake. A run is granted one with its Net rule list:

```sh
hirsel run app --grant 'Net=Listen 0.0.0.0/0 8443-8443;TlsClient *.packs.internal 8443-8443 Roots=sha256:<64 hex>'
```

These checks run in order before issue, after `accept`'s check 1 and before its checks 2
and 3. Each refuses as `accept`'s checks do:

1. `n` is not a `Net` of the provider that issued `h`'s socket: `Denied`. A rule the
   program made with `provide.net` never vouches for a client on a host socket.
2. `roots` holds no certificate, or holds malformed PEM: `Tls(Roots)`.
3. No `TlsClient` rule of `n` has a port range that holds the socket's local port and the
   digest of `roots`: `Denied`.
4. An `Expected` name fails TLS-1's verification-name parser, including an empty
   name or a wildcard: `Tls(Name)`.

**The handshake.** The server sends a CertificateRequest (RFC 8446 §4.3.2) listing the
signature schemes the provider verifies. It sends no `certificate_authorities` extension,
so the handshake does not tell an unauthenticated client which authorities the run
trusts. A client that holds several certificates chooses by configuration. The client must
answer with a Certificate message of at most 65,535 bytes, the bound `tls.connect` reads,
and a CertificateVerify that proves possession of the leaf's key. The provider then checks,
in this order:

- **Chain.** The leaf chains to a certificate of `roots` through the certificates the
  client sent. The host store is not used. Validity is checked at the provider's wall clock,
  and no revocation is checked, as in TLS-1. An extended key usage extension, when the leaf
  has one, must hold `id-kp-clientAuth` (RFC 5280 §4.2.1.12).
- **Name.** `SingleSan` requires exactly one `dNSName` or `iPAddress` entry in
  the leaf's SAN extension. `Expected(name)` requires exactly one matching entry and
  permits other well-formed SANs. DNS comparisons use TLS-1 normalisation. IP
  comparisons use address bytes and family, so a DNS SAN spelling an address or an
  IPv4-mapped IPv6 address cannot match the corresponding IPv4 expectation.
  A wildcard cannot be selected. The subject's common name and other SAN types
  supply no identity. Malformed SAN encodings make the certificate invalid.
- **Coverage.** Some `TlsClient` rule of `n` must cover the name together with the socket's
  local port and the digest of `roots`, all in the same rule.

Verification cannot be turned off, and there is no mode that requests a certificate and
proceeds without one. A server that takes both kinds of client decides from `server_name(h)`
or the listener's port whether to call `accept` or `accept_verified`. The server issues no
tickets, so every connection verifies a certificate. It never requests one after the
handshake (RFC 8446 §4.6.2).

A failure sends a fatal alert chosen under RFC 8446 §6.2 and adds these results to
`accept`'s table:

| case | result |
|---|---|
| the client sent no certificate | `Tls(Certificate(Absent))`, after `certificate_required` |
| the chain does not reach a certificate of `roots` | `Tls(Certificate(UnknownIssuer))` |
| the leaf or chain is outside its validity at the provider's time | `Tls(Certificate(Expired))` or `Tls(Certificate(NotYetValid))` |
| a malformed or unacceptable certificate, a bad signature, a disallowed key usage, a bad CertificateVerify or a Certificate message over the bound | `Tls(Certificate(Invalid))` |
| the selector has no unique concrete match, or no rule covers the selected name | `Tls(Certificate(NameMismatch))`, after `access_denied` |

A TLS 1.3 client finishes its handshake before the server has read its certificate, so a
refused client learns of the refusal at its first receive. No application plaintext is
read from or sent to a client before the certificate checks, CertificateVerify and
Finished succeed. One per-handshake proof supplies the name and leaf digest to the
result. The profiled entry point takes the same selector and reports the negotiated
profile with the verified client's evidence.

**The result.** `Handshake.protocol` is the chosen index into `alpn`, as `accept`'s
`Option[u64]` is. `Handshake.peer` is the SHA-256 of the client's leaf, as in TLS-1. The
chain is never returned. `tls.verified_name(w)` borrows the stream's verified name as TLS-3
prints it: the client's name here, the verification name on a stream from `tls.connect`,
and the empty string on any other half. It has at most 253 bytes, and its storage carries
no charge, like `server_name`'s.

**Binding.** The name belongs to the stream's record, which both halves share, and it is
fixed when `accept_verified` returns. No operation sets, changes or moves it. `net.join`
gives `Unjoined` on these halves as on every TLS stream
([NET-7](net.md#net-7-owned-connections)), so the name never reaches a socket. A socket
that `net.join` rebuilt before `tls.hello` (server STARTTLS, a PROXY header) is verified
like any accepted socket, at its own local port.

**What the name authorizes.** With the name bound, TLS-5's and TLS-6's checks apply as
written: check 1 passes, and check 2 requires a `tls_send` pattern of each secret to cover
the name. `scram_sha256` with a `p=` header gives `Binding`, because an accepted stream has
no binding value. A `tls_send` pattern names who may receive a secret, not which side
opened the connection. So a `TlsClient` rule makes its roots an authority for its names,
as a `Tls` rule makes its trust one: a run granted `Secret:k=… to a.example` and
`TlsClient a.example …` may send `k` to any client those roots certify as `a.example`.
An operator who wants a secret to go only to servers grants no `TlsClient` rule that
covers its patterns.

**In userspace.** Hirsel verifies the certificate and binds the name because a name that
releases a granted secret cannot be one the program vouched for. Everything after that is
the program's: mapping a name to an account, a tenant or a route, allow and deny lists
(by name, or by `Handshake.peer` for one certificate), certificate issuance
(`std.x509_build`) and rotation, and choosing per connection whether to require a
certificate. URI and e-mail names, SPIFFE IDs and revocation lists have no core support.
The client side is `tls.connect_presenting` ([TLS-1](#tls-1-client-handshake), client
certificates).

**Recording, provider and scripted provider.** `accept_verified` is `TLS_ACCEPT` (tag 175).
The native `hirsel_core_tls_accept_verified_v2` entry takes the identity mode and
text carrier after `roots`. The issue records the roots' SHA-256 and, for
`Expected`, the canonical expected name. A successful delivery records the selected
name and actual leaf digest. Replay checks that the issue matches and validates the
recorded name against the current selector and rule before binding it.

On a socket of `provide.net` the runtime runs the checks before issue, then issues
`Verify(socket, chain, alpn, roots, room, expected_len)` with `room` 253. Call word 6
holds the requested profile, if any, and word 7 holds `expected_len`. Payload fields
1 through 4 carry the chain, ALPN, roots and canonical expected name respectively.
For `SingleSan` the expected name field is empty. The server stages the result
name with `provide.fill` and answers `Secured(h)` or `Failed(e)`. A staged name
must be canonical and covered by one `TlsClient` rule and must match `Expected`
when supplied. An invalid name fails the server. A profiled success also requires a
valid receipt. TLS-5's virtual-stream rule gives `Denied` for an opaque secret.

Granting a serving key for a name the run's `Tls` rules trust makes the run that name: it
can receive what the run may send there. `tls_serve` is authority to be the identity, not
to be it at an address: a program with `Listen` on loopback only can relay bytes it
received elsewhere into its own listener.

**`tls_serve` and other uses on one key.** A policy may combine `tls_serve`
with other ordinary uses. An import use must stand alone (TLS-5). One ordinary
use is `sign(<alg>)`. A self-signed certificate is signed by
its own key. So a program that mints its server identity calls
`sign_key(P256, r, "tls_serve sign(p256)", …)`, builds the certificate with `std.x509_build`,
narrows the key to `tls_serve`, and drops the key that can still sign (TLS-8). For Ed25519
and P-256 a `sign(<alg>)` holder can already make every signature a TLS 1.3 server makes.
For RSA it cannot, because `sign(rs256)` is PKCS#1 v1.5 and TLS 1.3 signs with PSS; there
the pairing adds PSS signatures over the content below and nothing else. In each case a
`tls_serve` holder obtains signatures only over RFC 8446 §4.4.3's server
CertificateVerify content; it cannot sign arbitrary messages.

**Server CertificateVerify for QUIC (`secret.sign_tls_server_verify`).**

```hirsel core
pub fn sign_tls_server_verify(key: Secret, alg: SignAlg, r: Random, hash: Bytes, mut out: Bytes) ->
    Result[u64, KeyError]
```

QUIC runs its TLS 1.3 handshake in Hirsel ([QUIC-3](quic.md#quic-3-the-tls-13-handshake)),
so it signs its server CertificateVerify through `secret.sign_tls_server_verify` under the
same `tls_serve` use and the same host signing path as `tls.accept`. The host itself builds
the RFC 8446 §4.4.3 server CertificateVerify content: 64 `0x20` octets, the context string
`"TLS 1.3, server CertificateVerify"`, one `0x00` octet, and the supplied transcript `hash`.
The caller supplies only `hash`.

- `alg` is `Ed25519` (64 raw bytes) or `P256` (64 raw `r ‖ s` bytes; the caller DER-encodes
  it for RFC 8446 §4.2.3 `ecdsa_secp256r1_sha256`). `Rs256` and `MlDsa65` are `Invalid`.
- `hash` must be a 32-byte (SHA-256) or 48-byte (SHA-384) TLS 1.3 transcript hash; any
  other length is `Invalid`.
- The results, in order: `Denied` before issue when `key` lacks `tls_serve` or when `alg`
  is `P256`, `key` is opaque, and `r` is a virtual `Random` (TLS-8); `Invalid` before issue
  for an unsupported `alg` or `hash` length; then `Invalid` when `key`'s bytes are not a
  PKCS#8 key for `alg`, or `Capacity` when `out` has fewer than 64 spare bytes.
- A key holding `tls_serve` alone is refused (`Denied`) by `secret.sign`, and a key holding
  `sign(<alg>)` alone is refused (`Denied`) by `secret.sign_tls_server_verify`.
- Recording and replay follow `secret.sign` under `SECRET_MAC` mode 23 (`KEY_TLS_SERVER_VERIFY`),
  recording the designation, `alg`, `r`, spare and `hash` (never key bytes) and recomputing
  sealed non-host-P256 calls on replay. The C entry is
  `hirsel_core_secret_sign_tls_server_verify`.

**Recording and replay.** `TLS_HELLO`'s delivery records the outcome and, on success, the
normalised name and the ALPN offers. `TLS_ACCEPT`'s issue records the `Hello`'s ordinal, the chain's entries in
order, the key's designation and policy, `alpn` and `until`. Its delivery records the
outcome and, on success, the new stream's ordinal and the chosen index. TLS wire records
and the key's bytes stay out of the recording. Replay delivers the recorded results without
a listener, a handshake or the key ([recording](../recording.md#credentials)). A granted
serving key on replay has no bytes, like any granted secret.

**Provider calls.**

| tag | operation | states |
| --- | --- | --- |
| 174 | `TLS_HELLO` (`tls.hello`) | C, I, D |
| 175 | `TLS_ACCEPT` (`tls.accept`) | C, I, D |

`TLS_HELLO`'s `Request.handle` is the socket key. On success, `Outcome.value` is the
`Hello` key, and the runtime's `Hello` record holds the provider's `Accepted` state with a
`name_out` buffer of capacity 253 and its length, and the ALPN offers in wire form. `TLS_ACCEPT`'s `Request.handle` is the
`Hello` key. `Request.path` points to a `TlsAcceptRequest` extension holding the
`NetworkRequest` fields, followed by these:

- `chain`: a pointer to a run of entries, each a `u32` little-endian length and that many
  DER bytes, and the run's length;
- `key`: the key's designation, which the provider resolves to run-owned bytes and the
  external provider never sees;
- `alpn`: as in `TLS_CONNECT`;
- `protocol_out`: one `u64`, written on success, with `u64::MAX` for `None`;
- `roots`, `name_out` and `peer_out`: `accept_verified`'s PEM roots, empty for `accept`; the
  client's verified name, capacity 253; and the 32 bytes of its leaf's SHA-256 (client
  certificates, below).
- `expected`: the canonical `Expected` name, empty for plain accept or `SingleSan`.

Callbacks, `Pending`, readiness, deadlines and aborts are `TLS_CONNECT`'s (TLS-4). The C
entries are `hirsel_core_host_tls_hello` and `hirsel_core_host_tls_accept`. `IoError.code`
encodes `Chain` as 7, `Key` as 8 and `Settings` as 9 in the low byte.

**Scripted provider.** The scripted provider is `provide.net`. On a socket its listener
accepted, the server handshake is two served calls, and the server script plays the
client:

- `tls.hello` issues `Hello(socket, room)` with `room` 65,788: 253 bytes for the name and
  65,535 for the offers. The server stages the ClientHello's server name with
  `provide.fill` and answers `Count(n)`, where `n` is the name's length, or `Failed(e)`.
  A served `Hello` has no ALPN offers unless the script stages them: a second
  `provide.fill` stages the offers in wire form (RFC 7301 §3.1's `ProtocolNameList`
  body), and bytes that do not tile into nonempty names fail the server.
  The first `n` staged bytes must be empty (no name) or a name `tls.server_name` could
  return under the OS provider: lower-case, no trailing dot, not an IP address, at most
  253 bytes, a DNS name by rustls's rule. Any other name, or `n` past the staged bytes,
  fails the server.
- `tls.accept` runs the checks before issue first, as the OS provider does: the key's
  `tls_serve` grant (`Denied`), the chain (`Tls(Chain)`) and the ALPN list. Only then does
  it issue `Serve(socket, chain, alpn)`, whose field 1 is the chain's run of entries as in
  `TlsAcceptRequest` and field 2 the ALPN list in wire form. The key is never sent: the
  server sees neither its bytes nor its designation. The server answers
  `Accepted(protocol)` with the chosen index into the program's list, or `Failed(e)`; an
  index past the list fails the server.

The script decides the name, result and ALPN index. It can inspect the chain.
It does no cryptography and reports any key mismatch itself with `Failed(Tls(Key))`.
Dropping a served `Hello` releases `Released(socket, Whole)` and sends no alert.
A failed `accept` releases the socket. The same provenance and sink restrictions
apply to served sockets. After `accept` the provider serves plaintext I/O as
for a client half (TLS-4).

### TLS-10: Rotation

Every secret or certificate a running program replaces while it serves follows one
lifecycle, implemented once in std's `rotate` module. A **material** is the value that
rotates together with what a holder needs to use it: a chain and its key, a credential
set, a key set.

```hirsel core
// package std, module rotate
pub type ProofError: send = Refused(String) | TimedOut
pub type Kept: send = Unproven(ProofError) | Expired
pub type Proof[M] = scoped fn(M) -> Result[(), ProofError] waits

pub fn admit[M: send](take next: M, proof: Proof[M], expires_ns: u64, now_ns: u64) -> Result[M, Kept] waits
```

`admit` decides whether `next` may replace its owner's material, and the owner installs
what it returns. With `now_ns` at or past `expires_ns` it drops `next` and returns
`Expired` without running the proof. Otherwise it runs `proof(next)` once: on `Ok` it
returns `next`, and on an error it drops `next` and returns `Unproven(e)`. A refused
`next` leaves the owner's material as it is. `admit` reads no clock: the caller supplies
`now_ns`, and `expires_ns` is `u64` max for material that does not expire. The proof is a
scoped callback, so it can use the owner's network, pool and keys for the one call.
A `Latest` cannot hold a `Secret` ([CONC-13](tasks.md#conc-13-latest), [OWN-4](ownership.md#own-4-bounds)),
so `admit` returns the material rather than publishing it. Each owner installs only what
`admit` returned:

| owner | installs with |
|---|---|
| the object client (TLS-7) | its lane's `AuthState`, and each lane's refresh channel from the renewal task |
| the WebTransport endpoint | `quic.set_identity`, for an identity that `browser_server` or `rotate` admitted |
| the JWKS refresher | `latest.publish` of the verifier's seed |

The five rules:

1. **Prove, then install.** A replacement is installed only after a proof of use that is
   specific to the material has succeeded with that replacement. Parsing is not a proof.
2. **Never a gap.** The installed material stays in use until a replacement is installed.
   Material that cannot work once expired, such as a credential, is dropped at its expiry
   and its holders then fail in their own terms. A served certificate stays installed
   past its expiry, because it is still the best answer for its name, and the owner's
   status says `Expired`.
3. **Install is a publish, never a restart.** Holders read the `Latest` value once per
   use. A use in flight keeps what it read, and its own `secret.share` of any key, until
   it ends. No process and no Place restarts to take a replacement.
4. **The next attempt survives a restart where a Store exists.** The owner keeps the time
   of its next attempt and its attempt count in a row when it has a Store, and in memory
   otherwise. Each failure doubles the delay from a named initial value up to a named
   cap. A source that states a wait (`Retry-After`) sets a floor under the delay.
5. **Inside the emergency fraction the status says so.** Each material names the last
   fraction of its lifetime in which a missing replacement is reported at the owner's
   status root, whatever the retry schedule says.

| material | proof of use | owner |
|---|---|---|
| a served certificate and its key | the chain parses, the leaf covers the row's names, and a signature the key makes over a fresh probe verifies under the leaf's public key | the ingress ([Certs](certs.md#cert-5-the-ingress-installs-by-proof)) |
| bucket credentials (`cred.Credentials`) | a signed bucket `HEAD` | the object client (TLS-7) |
| a WebTransport browser identity | the key signs a probe that the certificate's public key verifies | the WebTransport endpoint ([`rotate`](webtransport.md)) |
| JWKS verification keys | the set parses within its size limit and holds a usable key | the Runner's Issuer (RUNNER-SPEC §15) |
| the edge KEK | it unwraps the canary blob of its generation | the ingress and `certs@1` ([CERT-6](certs.md#cert-6-keys-at-rest-and-the-edge-kek)) |

**The one exception.** A `Secret` or `Cred` that a program receives as an entry grant
(TLS-5) is read once, before the run starts. A new value for it reaches the program only
through a new start. The lifecycle above covers material a program obtains while it
runs. The edge KEK is entry-granted, so a new generation is taken by a start, and rule 3
holds for it only in this form: no certificate, credential or key set waits on that start
(CERT-6).

## Laws

- **`rotate_prove_then_install`** (class-wide over every material in TLS-10's table).
  It catches an unproven replacement that is installed, and an installed material that
  is dropped before its replacement works. For every sequence of good, unproven,
  expired-on-arrival and failed replacements, the material installed at each instant
  passed its proof, and at no instant is none installed while an unexpired one exists.
  *Oracle:* a pure model of the five rules. The cases join the credential refresh cases
  in `core/std/tests/cred_rotate.hirsel`, one material at a time.

The client certificate laws (TLS-1) are cases of
`tls_server_loopback_laws` in the TLS server laws, where a `tls.connect_presenting` client
meets the built `tls.accept_verified` server under a `TlsClient` rule, except where a law
names another harness. The fixture CA signs each client leaf, and its names are written in
the fixture.

- **`client_presents_to_verifier`.** It catches a client that sends no certificate, the
  wrong chain order, or a CertificateVerify the leaf's key did not make. A client holding
  the `alpha.test` leaf and its key as `mtls_client_id(server.test)` connects to
  `server.test`; the server's `accept_verified` succeeds, its `verified_name` is
  `alpha.test`, and its `Handshake.peer` is the SHA-256 of the fixture leaf's DER. The
  served case in [served TLS server cases](../../core/core/tests/provide_tls_serve.hirsel)
  checks that `Present` carries the chain's entries and no key. *Oracle:* the server's
  verifier and the fixture's bytes, neither of which the client code computes.
- **`client_identity_stays_in_pattern`.** It catches a pattern that is not checked, or is
  checked against the socket's address or the `Tls` rule instead of the verification name.
  With a `Tls` rule covering `*.test`, the same key connecting to `other.test` gives
  `Denied` with `os::probe::CALLS` empty and no byte at the server, and a key holding only
  `tls_serve` gives the same. *Oracle:* the use table.
- **`client_credential_never_dropped`.** It catches a credential that is silently unused,
  and a plain client that hangs or invents one. `connect_presenting` to a plain
  `tls.accept` server gives `Tls(Unrequested)` and the server's first receive is 0 bytes.
  `tls.connect` to an `accept_verified` server gives the server `Certificate(Absent)` and
  the client `Tls(Protocol(116))` at its first receive. A chain whose leaf holds another
  key gives `Tls(Key)` and the server's `hello` gives `Tls(Closed)`. *Oracle:* TLS-1's
  result tables and RFC 8446 §6.2's alert code.
- **`client_certificate_is_never_cleartext`.** It catches a presenting client that offers
  TLS 1.2, where the certificate crosses the wire unencrypted, or that offers a ticket.
  Against a recording test server, the ClientHello's `supported_versions` holds TLS 1.3
  alone and no `pre_shared_key`, on a second connection to the same name as on the first.
  *Oracle:* the bytes the test server received, read by its own parser.
- **`mtls_client_id_patterns`.** It catches a bare use that authorizes every server, and a
  `narrow` or `unwrap` that widens. As cases in
  [the secret grant tests](../../crates/hirsel-core-net/src/secret_grant/tests.rs) and
  [secret and SCRAM laws](../../core/std/tests/secret_kdf.hirsel): `mtls_client_id` and
  `mtls_client_id(*)` are `Invalid`; `mtls_client_id(*.a.test)` narrowed by
  `mtls_client_id(x.a.test,b.test)` is `mtls_client_id(x.a.test)`; and an `unwrap` asking
  for `mtls_client_id(b.test)` of a blob bound to `mtls_client_id(a.test)` is `Denied`.
  *Oracle:* TLS-3's intersection rules, worked by hand.
- **`client_key_stays_off_tape`.** It catches key bytes or a signature in a recording, and
  a replay that needs the key. In
  [the TLS replay laws](../../crates/hirsel-core-rt/src/tape/tls.rs), a recorded
  `connect_presenting` with a granted key has an issue frame holding the chain and the
  designation and policy, no frame holds a run of the PKCS#8 document's bytes, and replay
  with no key bytes delivers the recorded `Handshake`. *Oracle:* the frame layout of
  TLS-1 and the fixture key's bytes.

- [TLS runtime laws](../../crates/hirsel-core-rt/src/host/tls/tests.rs)
- [TLS server laws](../../crates/hirsel-core-rt/src/host/tls/tests/server.rs)
- [TLS authority laws](../../crates/hirsel-core-rt/src/host/tls/tests/authority.rs)
- [Served TLS server cases](../../core/core/tests/provide_tls_serve.hirsel)
- [Secret and SCRAM laws](../../core/std/tests/secret_kdf.hirsel)
- [Credential refresh and rotation laws](../../core/std/tests/cred_rotate.hirsel)
- [S3 credential grant laws](https://github.com/hirsel-lang/s3/blob/main/tests/credentials.hirsel)
