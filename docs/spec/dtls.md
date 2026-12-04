# DTLS and SRTP

The `dtls@1` and `srtp@1` packages use the following wire profiles.

| Subject | Normative edition and sections |
|---|---|
| DTLS 1.2 records, datagram boundaries, protection and replay | [RFC 6347 §4.1](https://www.rfc-editor.org/rfc/rfc6347#section-4.1) and [RFC 5246 §6.2](https://www.rfc-editor.org/rfc/rfc5246#section-6.2) |
| Cookies, message sequencing, fragmentation, flights, ChangeCipherSpec and transcript | [RFC 6347 §§4.2.1–4.2.6](https://www.rfc-editor.org/rfc/rfc6347#section-4.2.1) |
| TLS 1.2 alerts, handshake messages and version selection | [RFC 5246 §§7.2–7.4 and Appendix E.1](https://www.rfc-editor.org/rfc/rfc5246#section-7.2) |
| ECDHE-ECDSA, groups and signatures | [RFC 8422 §§2.1, 3.1 and 5](https://www.rfc-editor.org/rfc/rfc8422#section-2.1) |
| AES-GCM and ChaCha20-Poly1305 suites | [RFC 5289 §3.2](https://www.rfc-editor.org/rfc/rfc5289#section-3.2), [RFC 5288 §3](https://www.rfc-editor.org/rfc/rfc5288#section-3), [RFC 7905 §2](https://www.rfc-editor.org/rfc/rfc7905#section-2) |
| Extended Master Secret (EMS) and initial renegotiation indication | [RFC 7627 §§3–5.2](https://www.rfc-editor.org/rfc/rfc7627#section-3), [RFC 5746 §§3.2, 3.4 and 3.6](https://www.rfc-editor.org/rfc/rfc5746#section-3.2) |
| SRTP negotiation and directional exporter | [RFC 5764 §§4.1–4.2](https://www.rfc-editor.org/rfc/rfc5764#section-4) |
| Certificate fingerprints and setup roles | [RFC 8122 §§5–6](https://www.rfc-editor.org/rfc/rfc8122#section-5), [RFC 5763 §5](https://www.rfc-editor.org/rfc/rfc5763#section-5), [RFC 4145 §4.1](https://www.rfc-editor.org/rfc/rfc4145#section-4.1) |
| ICE connectivity checks | [RFC 8445 §7](https://www.rfc-editor.org/rfc/rfc8445#section-7) |
| RTP headers and retransmission | [RFC 3550 §§5.1 and 5.3.1](https://www.rfc-editor.org/rfc/rfc3550#section-5.1), [RFC 4588 §§4–5](https://www.rfc-editor.org/rfc/rfc4588#section-4) |
| SRTP/SRTCP packets, rollover, replay and AES-CM/HMAC | [RFC 3711 §§3.1, 3.3–3.4, 4.1–4.3 and Appendix A](https://www.rfc-editor.org/rfc/rfc3711#section-3.1) |
| AEAD SRTP and SRTCP | [RFC 7714 §§8–10 and 14.2](https://www.rfc-editor.org/rfc/rfc7714#section-8) |

[TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement) owns key agreement,
schedules, derivation, packet nonces and sender ownership. Both packages
are sans-IO Hirsel and support simulation and explicit recording and replay
under [FFI-8](foreign.md). DTLS-9 defines the caller's responsibilities.

## DTLS

### DTLS-1: Scope

An `Endpoint` serves one peer address and one DTLS 1.2 association. It
supports the full ECDHE-ECDSA handshake and protected application data.

| Item | Profile |
|---|---|
| Cipher suites | `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` (0xC02B), `TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384` (0xC02C), `TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256` (0xCCA9) |
| Groups | X25519 (0x001D) and secp256r1 (0x0017) |
| Local signature | ECDSA with a P-256 key and SHA-256 (0x0403) |
| Peer signature | Strict DER ECDSA, 0x0403 with P-256 or 0x0503 with P-384 and SHA-384 |
| Extensions | `supported_groups` (10), `ec_point_formats` (11, uncompressed only), `signature_algorithms` (13), `use_srtp` (14), `extended_master_secret` (23), `renegotiation_info` (0xFF01, empty only) |
| Compression | Null only |

EMS is compulsory to bind the master secret to this handshake. Both peers
must present a certificate and prove possession of its key. DTLS-5 defines
negotiation and refusals. PSK, RSA, DHE, CBC and CCM are outside the profile.
The server ignores client session IDs and tickets and sends an empty session
ID. A renegotiating ClientHello receives warning `no_renegotiation` (100)
and leaves the association intact. DTLS-4 governs stale records.

### DTLS-2: Types

```hirsel signatures dtls/dtls
pub type Setup = Active | Passive | ActPass
pub type HashFunc: key = Sha256 | Sha384 | Sha512
pub type Fingerprint { hash: HashFunc, digest: Bytes }

pub type Config {
    suites: List[schedule.Suite12],
    groups: List[secret.Group],
    srtp: List[schedule.SrtpProfile],
    mtu: u16,
    start_rto_ns: u64,
    max_rto_ns: u64,
    retries: u8,
    handshake_ns: u64,
    max_message: u32,
    max_ahead: u16
}
pub type Transport: key {
    mtu: u16,
    start_rto_ns: u64,
    max_rto_ns: u64,
    retries: u8,
    handshake_ns: u64,
    max_message: u32,
    max_ahead: u16
}
pub type TransportSettings {
    mtu: Option[u16],
    start_rto_ns: Option[u64],
    max_rto_ns: Option[u64],
    retries: Option[u8],
    handshake_ns: Option[u64],
    max_message: Option[u32],
    max_ahead: Option[u16],
}
pub type TransportError = Mtu | StartRto | RtoOrder | HandshakeNs | Message | Reservation(requested: u64, available: u64)

pub opaque type Identity
pub opaque type Endpoint

pub type State = Handshaking | Connected | Closed(Close)
pub type Close = Local | PeerClosed | PeerAlert(u8) | SentAlert(u8) | Timeout
pub type Poll = Send(u64) | WakeAt(u64) | Idle
pub type HostSettings { cookie_age: Option[u8] }
pub type CookieError = BucketWidth | Age | HandshakeDeadline
pub opaque type CookieListener
pub opaque type CookiePolicy
pub type Admission = Verified | Cookie(CookiePolicy)
pub type Admit = Reply(u64) | Admitted | Discard
pub type Discards { malformed: u64, replayed: u64, tampered: u64, stale_epoch: u64, overflow: u64, early_alert: u64 }

pub type DtlsError = Config | CookieSettings(CookieError) | TransportProfile(TransportError) | Setup | Fingerprint | Closed(Close) | NotConnected
                   | Taken | NoSrtp | Key(KeyError) | Schedule(schedule.ScheduleError)
                   | Packet(packet.PacketError) | Capacity(Capacity)

pub fn defaults() -> Config
pub fn read_transport_settings(input: Bytes, limits: std.data.Limits) -> Result[TransportSettings, std.data.Report]
pub fn bind_transport(settings: TransportSettings, datagram: u64, receive_budget: u64) -> Result[
    Transport, TransportError] noalloc
pub fn config_for(transport: Transport) -> Config
pub fn identity(take key: Secret, take chain: List[Bytes], r: Random) -> Result[Identity, DtlsError]
pub fn share_identity(i: Identity) -> Identity
pub fn fingerprint(i: Identity, h: HashFunc) -> Fingerprint
pub fn fingerprint_text(f: Fingerprint, mut out: Bytes) -> u64
pub fn parse_fingerprint(text: Bytes) -> Result[Fingerprint, DtlsError]
pub fn negotiate_setup(offer: Setup, answer: Setup) -> Result[schedule.Side, DtlsError]

pub fn read_host_settings(input: Bytes, limits: std.data.Limits) -> Result[HostSettings, std.data.Report]
pub fn check_cookie_bucket(width: u64) -> Result[(), CookieError]
pub fn cookie_listener(key: Inline[u8, 32], settings: HostSettings) -> Result[CookieListener, CookieError]
pub fn bind_cookie(listener: CookieListener, handshake_ns: u64) -> Result[CookiePolicy, CookieError]
pub fn admit(policy: CookiePolicy, now: u64, peer: Addr, datagram: Bytes, mut out: Bytes) -> Admit
pub fn client(take id: Identity, c: Config, peer: Addr) -> Result[Endpoint, DtlsError]
pub fn server(take id: Identity, c: Config, peer: Addr, a: Admission) -> Result[Endpoint, DtlsError]
pub fn expect(mut e: Endpoint, take fingerprints: List[Fingerprint]) -> Result[(), DtlsError]
pub fn receive(mut e: Endpoint, now: u64, r: Random, datagram: Bytes, mut data: Bytes) -> Result[u64, DtlsError]
pub fn poll(mut e: Endpoint, now: u64, r: Random, mut out: Bytes) -> Result[Poll, DtlsError]
pub fn send(mut e: Endpoint, data: Bytes, mut out: Bytes) -> Result[u64, DtlsError]
pub fn close(mut e: Endpoint, mut out: Bytes) -> Result[u64, DtlsError]
pub fn state(e: Endpoint) -> State
pub fn peer_certificate(e: Endpoint) -> Option[Bytes]
pub fn srtp_profile(e: Endpoint) -> Option[schedule.SrtpProfile]
pub fn take_srtp(mut e: Endpoint) -> Result[schedule.Schedule, DtlsError]
pub fn discards(e: Endpoint) -> Discards
```

#### Settings

`defaults()` supplies the DTLS configuration. A Place with overrides decodes
`dtls.TransportSettings` and calls `bind_transport` at activation with its datagram
envelope and funded receive reservation. Supply the resulting transport to `config_for`
or the SFU peer profile. The caller supplies the three SRTP stream limits to each session.

| Setting | Default or policy value | Meaning and accepted range |
|---|---|---|
| `suites` | AES-128-GCM, AES-256-GCM, ChaCha20-Poly1305 | Nonempty preference list from DTLS-1 |
| `groups` | X25519, P-256 | Nonempty preference list from DTLS-1 |
| `srtp` | AEAD AES-128-GCM, AEAD AES-256-GCM, AES-CM/HMAC-SHA1-80 | Preference list from SRTP-1. Empty disables the extension. |
| Transcript budget | 3 × `max_message` | Package policy, in bytes including canonical handshake headers |
| `send_streams`, `receive_streams`, `ended_streams` | Explicit | Maximum live send SSRCs, live receive SSRCs and retained receive SSRCs respectively |

The Place binds [`place.dtls.transport.mtu`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L5),
[`place.dtls.transport.start_rto_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L6),
[`place.dtls.transport.max_rto_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L7),
[`place.dtls.transport.retries`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L8),
[`place.dtls.transport.handshake_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L9),
[`place.dtls.transport.max_message`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L10)
and [`place.dtls.transport.max_ahead`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/endpoint.hirsel#L11).

Construction returns `Config` for empty suite or group preferences or duplicates
in any preference list. An out-of-range transport field returns `TransportProfile`
with the failed constraint. The caller supplies monotonic
nanoseconds for `now`. A time earlier than the endpoint's last call returns
`Config` without effect.

### DTLS-3: Sans-IO driving

- `receive` takes one complete datagram from the peer, processes its records
  in wire order and appends delivered plaintext to `data`. It returns the
  number of bytes appended. Handshake progress can queue a flight for `poll`.
- `poll` starts the client's first flight. `Send(n)` appends one datagram of
  at most `mtu` bytes. Insufficient spare returns `Capacity` before issue
  and keeps the datagram queued. While handshaking, `poll` checks the
  DTLS-5 absolute deadline and then any pending DTLS-7 pin before issuing a
  queued flight. It drains queued datagrams before servicing a due
  retransmission timer. `WakeAt(t)` means the queue is empty and the caller
  must poll at or after `t`.
  `Idle` means the queue is empty and no timer is armed.
- `send` requires `Connected` or returns `NotConnected` while handshaking.
  It seals application data in epoch 1, splits at `mtu`, appends the
  datagrams to `out` and returns the byte count.

The transition to `Connected` occurs once, after the peer's handshake
signature and Finished verify and its leaf matches a pin (DTLS-7).
Authenticated application data arriving earlier waits for this transition
under the shared `max_ahead` limit. Beyond the limit it is `overflow`.
No call delivers application data before `Connected`.

Discards (DTLS-6) do not fail the call. Errors from `receive`, `poll` or
`send` are fatal except for `Capacity`, `Config` and `NotConnected`.
The failing call returns its error and the endpoint enters `Closed(c)`.
Subsequent driving calls return `Closed(c)`, except that `poll` hands
out any queued fatal alert once under the usual output-space check.

### DTLS-4: Records

Use RFC 6347 §4.1 for record framing. Accepted content types are
ChangeCipherSpec (20), alert (21), handshake (22) and application data (23).
A bad type, length or record version counts as `malformed` and discards
the remainder of the datagram.

The DTLS 1.2 record version is 0xFEFD. Before version selection, the server also accepts
0xFEFF on an epoch-0 ClientHello and the client accepts it on epoch-0
handshake records before processing ServerHello. This permits peers to use
a version-flexible initial record header. Only the outgoing HelloVerifyRequest
record uses 0xFEFF. DTLS-5 specifies the hello body versions.

Epoch 0 carries the plaintext handshake. An unauthenticated record number
cannot advance a replay window. Message sequence and fragment range
identify repeated handshake messages. Epoch-0 application data is
`malformed`. A repeated ChangeCipherSpec has no effect. After the peer's
ChangeCipherSpec, it is the only epoch-0 record still accepted. All other epoch-0 records are
`stale_epoch`. Once connected, every epoch-0 record is `stale_epoch`.

Epoch 1 uses the TLS-8 DTLS 1.2 application space, domain and initial
floor zero. Record numbers start at zero per epoch and increase on every
transmission, including retransmissions, subject to DTLS-5 cookie numbering.
For AES-GCM the sender uses the epoch and sequence as the explicit nonce.
The authenticated fields follow RFC 6347 §4.1.2 and RFC 5246 §6.2.3.3.

An epoch-1 record arriving before the keys and peer ChangeCipherSpec are
both available waits under `max_ahead`. Excess records count as `overflow`.
A fragment longer than the TLS plaintext limit plus the largest explicit
nonce and tag in DTLS-1 counts as `tampered` even before keys are available.
The bound on held ciphertext fragment bytes is this maximum size times
`max_ahead`. Records in any other epoch count as `stale_epoch`.

For epoch 1, the build sets the window with
[`place.dtls.replay_width`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/records.hirsel#L2).
A record below the DTLS replay window or already marked in it
counts as `replayed` before opening. The endpoint marks an authenticated
record even if it discards the contents, except for application data
dropped as `overflow`. Unauthenticated input leaves the window unchanged.
Authentication failure counts as `tampered`, sends no alert and
leaves the association open (RFC 6347 §§4.1.2.6–4.1.2.7).

An authenticated fatal alert closes as `PeerAlert(n)`. Authenticated
`close_notify` closes as `PeerClosed`. Other warnings have no effect.
Before the peer's ChangeCipherSpec, a plaintext fatal alert or
`close_notify` counts as `early_alert` and leaves the handshake running.
Only authenticated alerts can close the association. Local `close` queues
`close_notify` and closes as `Local`.

### DTLS-5: Handshake and flights

#### Admission

`Verified` authorizes the server to skip the cookie exchange only when the
caller has already verified the source address, for example with an ICE
connectivity check authenticated under the peer's credentials. For every
unproven address, call `admit` before constructing an endpoint. It requires
no identity, randomness or per-address state.

At startup the listener resolves [`host.dtls.cookie_age`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/admit.hirsel#L21).
At each Place activation, call `bind_cookie` with the Place's handshake deadline.
It refuses with `HandshakeDeadline` unless the guaranteed cookie lifetime covers that
deadline. Pass the resulting policy to both the stateless gate and the server endpoint.

Only the first record of the datagram can earn a reply. It must be an
epoch-0 ClientHello with message sequence 0 or 1. Its first fragment must
start at offset zero and include the complete cookie field.

| Result | Caller action |
|---|---|
| `Reply(n)` | An absent, expired or otherwise invalid cookie earns one HelloVerifyRequest if it fits. Send the appended bytes to the source address. |
| `Admitted` | A valid cookie needs no reply space. Construct a `Cookie(policy)` server and pass the same datagram to `receive`. The endpoint reassembles the remaining fragments. |
| `Discard` | Send nothing. This includes malformed framing, later or insufficient first fragments, or insufficient space for a required HelloVerifyRequest. |

Admission never amplifies a datagram. The shortest eligible request occupies
61 bytes. The reply occupies 60 bytes, copies the request's record sequence
and has message sequence zero. Flight 4 starts at the cookie ClientHello's
record and message sequence numbers and continues from them.

The cookie is HMAC-SHA256 over the big-endian u64 bucket, address family,
address, big-endian port and client random, in that order. The bucket is
`now` divided by [`host.dtls.cookie_bucket_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/admit.hirsel#L8).
The verifier uses constant-time digest equality
over the buckets allowed by the cookie age policy, excluding negative
buckets. Rotating the key for both `admit` and `server` invalidates cookies
issued under the prior key. A `Cookie` server independently checks its first
ClientHello. A failed check counts as `malformed` and earns no reply.

RFC 6347 §4.2.1 recommends also binding the version, session ID, suites and
compression methods. Hirsel binds the address, time bucket and random so
admission can process a first fragment through the cookie field. Negotiation
and the transcript use the ClientHello that passes admission.

#### Negotiation

The client's initial ClientHello has body version 0xFEFD, a fresh hello
random, empty session ID and cookie, null compression, and the DTLS-1
extensions. It offers the configured preferences in order. A nonempty
`srtp` list adds `use_srtp` with an empty MKI.

The server accepts a ClientHello body with major 254 and minor at most
253, including an offer carrying `supported_versions` and `key_share`.
It ignores those two extensions and selects DTLS 1.2. ServerHello must
carry 0xFEFD. HelloVerifyRequest carries 0xFEFF as recommended by RFC 6347
§4.2.1. The client accepts either 0xFEFF or 0xFEFD in that message.

The server selects the first shared entry in each of its configured
nonempty preference lists. ServerHello carries the selected suite, EMS, empty
`renegotiation_info`, uncompressed point format and, when negotiated,
one SRTP profile with an empty MKI. If the client offered SRTP it requires
the server to select a profile. RFC 5764 §4.1.1 permits the server to
decline, but that would leave the client without media keys.

#### Required messages

RFC 6347 §4.2.4 defines the flights and RFC 5246 §§7.3–7.4 defines message
order. The cookie exchange is optional only under the admission rule.
HelloVerifyRequest must answer a ClientHello before ServerHello. The
server's handshake flight requires ServerHello, Certificate, ServerKeyExchange,
CertificateRequest and ServerHelloDone in that order. Each side sends its
identity's DER certificate chain, leaf first. CertificateRequest asks for `ecdsa_sign`
(64), lists 0x0403 and 0x0503 and names no certificate authorities.

The client's final flight requires Certificate, ClientKeyExchange and
CertificateVerify before ChangeCipherSpec and Finished. The server's
final flight requires ChangeCipherSpec and Finished. Only Finished is in
epoch 1. The client checks the selected suite, group and profile against its
offer and verifies the signed ServerKeyExchange. The server requires a
nonempty client certificate and verifies CertificateVerify before deriving
keys. Both sides verify Finished.

The session hash ends at ClientKeyExchange (RFC 7627 §§3–4). Use RFC 6347
§§4.2.1 and 4.2.6 for the first transcript message, canonical fragment
headers and duplicate exclusion. The transcript budget in DTLS-2 bounds
the canonical transcript.

Pack whole records into a datagram while they fit `mtu`. RFC 6347 §4.2.3
governs fragmentation and reassembly. Count the record header, tag and any
explicit nonce against the datagram limit. Reassembly accepts reordered,
overlapping and duplicate fragments. Inconsistent fragments, ranges beyond
the declared body or a body larger than `max_message` fail the handshake.
Fragments more than one message ahead share `max_ahead` with held records.
Excess fragments count as `overflow`. Already processed message sequences
are retransmissions and do not fail the order check.

A premature ChangeCipherSpec counts as `overflow`, allowing retransmission
to recover from reordering. An early protected Finished follows DTLS-4.
Neither can substitute for a missing CertificateVerify. A flight ending
without proof of possession cannot connect and times out in the absence
of further messages.

#### Retransmission and deadlines

The first flight starts with `start_rto_ns`. Each expiry resends the whole
flight with fresh record numbers and doubles the interval up to `max_rto_ns`.
After `retries` unanswered retransmissions, the next expiry closes as
`Timeout`. The first complete handshake message processed from the next
peer flight stops the timer. A fragment or ChangeCipherSpec alone leaves
it running. RFC 6347 §4.2.4 waits for the whole flight. Hirsel bounds
the wait for the remaining messages with the absolute handshake deadline.
An answer without retransmission resets the next flight's interval to
`start_rto_ns`. Otherwise the next flight keeps the backed-off interval.
Timers have no jitter.

The absolute `handshake_ns` deadline starts with the client's first flight
or the server's first retained ClientHello fragment. Even a server holding
only fragments returns `WakeAt` for that deadline. An endpoint still
`Handshaking` at expiry closes as `Timeout`, including while awaiting pins.

Until close or drop, the connected server resends its final flight exactly
once for each retransmitted client Finished that authenticates with a fresh
epoch-1 record number. No other input triggers this response. A server
waiting for flight 5 resends flight 4 on a retransmitted flight 3 at most
once per armed timer interval and keeps the expiry unchanged. This departs
from RFC 6347 §4.2.4 to bound replies to repeated epoch-0 input. Other
retransmitted messages are ignored, subject to the DTLS-4 discard rules.

#### Fatal alerts

On a fatal handshake failure the endpoint attempts to queue one fatal
alert, protected when epoch 1 is active. It closes as `SentAlert(n)`
even if it cannot seal or queue the alert (RFC 5246 §7.2.2).
DTLS-8 maps failures from TLS-8.
The profile groups an unsolicited ServerHello extension with other invalid
selections under alert 47. RFC 5246 §7.4.1.4 prescribes alert 110.

| Alert | Condition |
|---|---|
| `unexpected_message` (10) | A message out of the required order, including a skipped ServerKeyExchange or CertificateVerify, or Finished in epoch 0 |
| `handshake_failure` (40) | No shared suite, group or required SRTP profile, an unanswered SRTP offer, missing EMS, no 0x0403 in the peer's signature algorithms or CertificateRequest, or transcript budget exceeded |
| `bad_certificate` (42) | Missing or empty peer certificate, unsupported leaf key, or pin mismatch |
| `illegal_parameter` (47) | Malformed or contradictory message, nonempty MKI, empty or odd-length SRTP profile vector, an unoffered selection or extension, invalid peer point, or fragment inconsistency or size violation |
| `decrypt_error` (51) | Handshake signature or Finished verification failed |
| `protocol_version` (70) | ClientHello or ServerHello body version outside the accepted range for that message |

### DTLS-6: Discards

`discards(e)` counts each dropped datagram or record. Apart from that
counter, a discard affects only the DTLS-2 call clock and the replay
window as specified in DTLS-4. DTLS-4 and DTLS-5 specify when to drop
the rest of a datagram or wait for retransmission.

| Counter | Cause |
|---|---|
| `malformed` | Invalid framing, unexpected plaintext application data or failed endpoint admission |
| `replayed` | Duplicate or too-old protected record |
| `tampered` | Failed record authentication or oversized protected fragment |
| `stale_epoch` | Epoch the endpoint can neither process nor hold |
| `overflow` | Shared ahead limit reached or premature ChangeCipherSpec |
| `early_alert` | Plaintext fatal alert or close notification before peer ChangeCipherSpec |

### DTLS-7: Certificates, fingerprints and roles

`identity` requires a `sign(p256)` key and a nonempty DER certificate chain
whose leaf contains that public point. It uses the caller's `Random` to check
possession and returns `Config` on mismatch. DTLS-8 maps signing errors.
[`std.x509_build.self_signed_p256`](../../core/std/api/x509_build.md)
can supply the sole certificate in a self-signed chain. `share_identity` grants
the same signing authority and chain to another endpoint without signing again.
Dropping either identity leaves the other usable.

The peer identity is the leaf key extracted by `std.x509_key` and pinned
through signalling. The endpoint does not validate chains, names or
validity periods. `fingerprint(i, h)` hashes the entire DER leaf certificate
with the chosen hash. `fingerprint_text` appends the RFC 8122 §5 attribute
value using `sha-256`, `sha-384` or `sha-512` and uppercase hex pairs.
`parse_fingerprint` takes the value after `fingerprint:`. It accepts
either case in the name and digits and returns `Fingerprint` on any other
hash, malformed pair or incorrect digest length.

`expect` accepts the signalling pins once, before or after the handshake
messages arrive. A second call returns `Fingerprint`. When both pins and
the peer certificate are available, the first `receive` or `poll` compares
them. Any matching digest in the supplied list suffices. RFC 8122 §5.1
selects fingerprints made with the most preferred offered hash. A caller
applying that SDP rule passes the selected set to `expect`. A mismatch
causes the DTLS-5 certificate alert. While waiting for pins the endpoint
stays `Handshaking` and answers retransmissions under the DTLS-5 deadline.

`negotiate_setup` returns the **offerer's** side. The active peer is the
client. RFC 5763 §5 requires an actpass offer. The helper also resolves
complementary fixed roles under RFC 4145 §4.1.

| Offer | Answer | Result |
|---|---|---|
| `ActPass` or `Passive` | `Active` | `Server` |
| `ActPass` or `Active` | `Passive` | `Client` |
| Any other pairing | | `Setup` error |

### DTLS-8: Keys, randomness and revocation

`take_srtp` requires `Connected` and a negotiated profile. It returns
`NotConnected` while handshaking or `NoSrtp` when connected without SRTP.
`srtp_profile` identifies the negotiated profile. The only key material
the endpoint releases is one move-only SRTP schedule from the RFC 5764
§4.2 exporter. The local half sends and the peer's half receives.

Dropping the endpoint ends all authority to seal or open DTLS records
under this association. An exported media session has its own lifetime
(SRTP-5). Drop both to revoke DTLS and SRTP synchronously.

The endpoint draws the hello random, ephemeral key share and ECDSA signing
randomness from the caller's `Random` on each call that needs them. The
identity key and signing randomness must have matching host or virtual
provenance. In simulation each endpoint needs its own stream. Repeating
an agreement on the same side can cause TLS-8 to refuse the second issue.

| TLS-8 result | Endpoint outcome |
|---|---|
| Key share or signing `Capacity(c)` | Return `Capacity(c)`, send none of the flight and retry on the next poll |
| Signing `Denied` (including mismatched randomness) or `Invalid` | Fatal `Key(..)`, alert 40 |
| DTLS schedule `Invalid` | Fatal, alert 47 |
| DTLS schedule `Issued` | Fatal `Schedule(Issued)`, alert 40 |
| Schedule `Capacity(c)` before issue | Return `Capacity(c)` and retry on the next call |
| SRTP exporter `Issued` | Return `Taken` |
| Record seal `Range` at epoch-1 sequence exhaustion | Return `Packet(Range)` and close as `Local` without a notification. The endpoint reserves no record number for closure (RFC 6347 §4.1, RFC 9147 §4.2.1 and RFC 8446 §5.3). |
| Record seal `Capacity(c)` | Return `Capacity(c)` without sending the record |
| Record open `Tampered` or `Range` | Count `tampered` |
| Record seal `Reused` or `TooLong` | Unreachable for records numbered and split by the endpoint |

### DTLS-9: What the caller does

The caller owns the socket and clock, classifies shared-port datagrams by
first byte ([RTC-3](webrtc.md#rtc-3-peersession)), and chooses when to
construct the endpoint subject to DTLS-5 admission. DTLS validates records
after routing. The caller extracts SDP setup and fingerprints, uses DTLS-7
to choose `client` or `server`, and supplies the pins. After each
`receive`, poll until `Idle` or `WakeAt`, then poll at the requested time.
For media, take the exporter after connection and pass it to SRTP-2.
Rekeying requires a new association.

## SRTP

### SRTP-1: Scope

A `Session` protects and opens one association's RTP and RTCP. It accepts
`AEAD_AES_128_GCM`, `AEAD_AES_256_GCM` and `AES_CM_128_HMAC_SHA1_80`.
The profile uses an empty MKI and key derivation rate zero. The short
HMAC-SHA1 tag profile and NULL cipher are outside the profile.

### SRTP-2: Types

```hirsel core
// package srtp
pub type Discard: key = Malformed | Replayed | TooOld | Tampered
pub type SrtpError = Discarded(Discard) | Reused | Exhausted | Streams | Retired
                   | Short | Direction | Schedule(schedule.ScheduleError)
                   | Capacity(Capacity)
pub type Limits { send_streams: u32, receive_streams: u32, ended_streams: u32 }
pub type Opened { length: u64, ssrc: u32, index: u64 }

pub opaque type Session

pub fn session(take s: schedule.Schedule, p: schedule.SrtpProfile, l: Limits) -> Result[Session, SrtpError]
pub fn session_pair(take send: schedule.Schedule, take receive: schedule.Schedule, p: schedule.SrtpProfile, l: Limits) -> Result[Session, SrtpError]
pub fn send_from(mut s: Session, ssrc: u32, roc: u32, seq: u16, srtcp: u32) -> Result[(), SrtpError]
pub fn receive_from(mut s: Session, ssrc: u32, roc: u32, seq: u16, srtcp: u32) -> Result[(), SrtpError]
pub fn end_send(mut s: Session, ssrc: u32)
pub fn end_receive(mut s: Session, ssrc: u32) -> Result[(), SrtpError]
pub fn protect_rtp(mut s: Session, mut buf: Bytes) -> Result[u64, SrtpError]
pub fn protect_rtp_into(mut s: Session, header: Bytes, src: Bytes, from: u64, mut dst: Bytes) -> Result[u64, SrtpError]
pub fn unprotect_rtp(mut s: Session, mut buf: Bytes) -> Result[Opened, SrtpError]
pub fn protect_rtcp(mut s: Session, mut buf: Bytes) -> Result[u64, SrtpError]
pub fn unprotect_rtcp(mut s: Session, mut buf: Bytes) -> Result[u64, SrtpError]
pub fn tag_room(p: schedule.SrtpProfile) -> u64
```

`session` takes the DTLS-8 bidirectional schedule. `session_pair` takes
one TLS-8 send import and one receive import of the same profile. A wrong
direction or profile is `Direction`. The caller must import distinct
sending and receiving keys. The package provides no key-equality probe
and neither direction authorizes the other.

### SRTP-3: Streams, ROC and sending

A sending SSRC has independent RTP and RTCP indices under its TLS-8
domain. A new SSRC exceeding `send_streams` returns `Streams` before
issue. `end_send` frees the slot and retires that SSRC for the sending
schedule's lifetime. Reuse returns `Retired`.

`send_from(ssrc, roc, seq, srtcp)` sets the initial RTP estimate and floor
to `2^16 × roc + seq`. The first packet may use that index. The first
SRTCP index is `srtcp`, which must fit 31 bits. With no explicit start,
RTP begins at ROC zero with its first sequence number and SRTCP at index
zero. Starting an already used or ended SSRC returns `Retired`.

[RTP-2](rtp.md#rtp-2-extended-sequence-numbers) owns the extended index
estimate against the highest sent index (RFC 3711 §3.3.1 and Appendix A).
On send, `Before` is `Reused`
and `Beyond` is `Exhausted`. Every seal after the first requires an index
above the highest sent. Otherwise `Reused` leaves the buffer and counter
unchanged. Resending on the original SSRC uses the already protected
bytes. [RTP-11](rtp.md#rtp-11-stream-rewriting-and-layer-switching)
owns late-packet mapping and the negotiated RTX-or-drop rule.

`protect_rtp` uses the RFC 3550 header boundary, including CSRCs and header
extensions. A truncated header or version other than 2 returns
`Discarded(Malformed)` with the buffer unchanged. The header stays clear
and authenticated. RFC 3711 §§3.1 and 4.2 and RFC 7714 §8 govern payload
and padding protection, ROC authentication and the tag. The call requires
`tag_room(p)` spare bytes (16 for AEAD, 10 for CM) or returns `Short`
before issue. Success returns the protected length.

`protect_rtp_into` takes the SSRC and sequence number from `header`.
It appends that header, the ciphertext of `src[from..]` and the tag to
`dst` and returns the number of bytes appended. Callers can share the
source payload across sessions without copying it before encryption.

`protect_rtcp` takes the sender SSRC from the first RTCP header. A compound
shorter than eight bytes or with version other than 2 is `Discarded(Malformed)`.
The sender always encrypts (`E = 1`). RFC 3711 §3.4 and RFC 7714 §9.2
define the two trailer layouts and their authenticated fields. The call needs
`tag_room(p) + 4` spare bytes and advances the SRTCP index on success.
The last 48-bit RTP index and last 31-bit SRTCP index each seal once.
The next index returns `Exhausted`.

On an established stream, `protect_rtp`, `protect_rtp_into`,
`unprotect_rtp`, `protect_rtcp` and `unprotect_rtcp` allocate nothing.

### SRTP-4: Receiving, ROC estimation and replay

Each receiving SSRC has separate RTP and SRTCP replay windows of the built
[`srtp.replay_width`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/srtp/replay.hirsel#L4).
Without an explicit start the first RTP
estimate uses ROC zero and the packet's sequence number. An unknown SSRC
claims a live slot only after authentication. If `receive_streams` is
full, an authenticated packet on a new SSRC returns `Streams` without
creating a stream.

`receive_from` seeds the RTP estimate and initial floor with
`2^16 × roc + seq` and sets the SRTCP floor to `srtcp`. A live or
retained SSRC returns `Retired`. On receive, RTP-2's `Before` and
`Beyond` both mean `Discarded(TooOld)`.

Before opening, an index below the window is `Discarded(TooOld)` and a
marked index is `Discarded(Replayed)`. Both leave the buffer unchanged.
Only authentication marks an index and advances the window or rollover
counter. Failed authentication leaves both windows and the estimate intact. The next RTP estimate uses the highest authenticated RTP
index, including its ROC.

`end_receive` releases the live slot and retains the highest authenticated
index of **each** kind for the session's lifetime. Either kind can resume
the SSRC with an authenticated packet above its retained index. Both
windows then start empty of prior receipts, but both retained indices
remain exclusive floors. An index at or below its retained value is
`Discarded(TooOld)`, even inside a resumed window. Until a kind receives
a new authenticated packet it uses its own retained reference. RTP
continues with the ROC of the authenticated estimate.

If the live limit prevents resumption, return `Streams` and preserve the
retained entry. Resuming never frees that entry. Ending the SSRC again
raises its floors. If a new retained entry would exceed `ended_streams`,
`end_receive` returns `Streams` and leaves the stream open with both
windows intact.

`unprotect_rtp` rejects a packet shorter than its header plus tag as
`Discarded(Malformed)`. On success it removes the tag and returns
`Opened` with the plaintext length, SSRC and authenticated 48-bit extended
index. Stateful RTP operations use this index. On authentication failure
it returns `Discarded(Tampered)`, preserves the buffer length and zeroes
the ciphertext range under TLS-8.

`unprotect_rtcp` authenticates the compound and its trailer index under the
SSRC's SRTCP window. It accepts both encrypted compounds and authenticated
clear compounds (`E = 0`, RFC 3711 §3.4 and RFC 7714 §9.3). On success it
removes the trailer and tag and returns the plaintext length.

### SRTP-5: Revocation and lifetime

A session never releases a sealer or opener. Dropping it ends all ability
to protect or open packets with its authority. Replace the session on
`Exhausted`. Indices never wrap or reset. DTLS rekeying uses DTLS-9 and
a new session.

### SRTP-6: Errors from TLS-8

| TLS-8 result | Session outcome |
|---|---|
| Sealer `Issued` for an SSRC | `Retired` |
| Sealer or opener `Invalid` for direction | `Direction` |
| Schedule `Capacity(c)` | `Capacity(c)` before issue, without state change |
| Seal `Reused` | `Reused` |
| Seal `Range` | `Exhausted` |
| Seal `TooLong` (CM payload over 2^20 bytes) | `Discarded(Malformed)` |
| Seal or open `Capacity(c)` | `Capacity(c)` |
| Open `Tampered` or `Range` | `Discarded(Tampered)` |

## Build laws

- [DTLS law declarations](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/hirsel.hcfg)
- [DTLS loss and retransmission laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/loss_laws.hirsel)
- [DTLS OpenSSL and dimpl interoperability runner](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/dtls/interop.py)
- [SRTP laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/srtp/laws.hirsel)
- [SRTP packet vectors](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/srtp/vectors.hirsel)
- [SRTP allocation check](../../bench/srtp/cost.py)
