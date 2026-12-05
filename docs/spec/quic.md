# QUIC

The `quic` package implements QUIC version 1 (`0x00000001`) in both endpoint roles.
The following editions govern its wire protocol.

| Protocol | Normative sections |
| --- | --- |
| [QUIC invariants, RFC 8999](https://www.rfc-editor.org/rfc/rfc8999) | §§5–6, headers and Version Negotiation |
| [QUIC v1 transport, RFC 9000](https://www.rfc-editor.org/rfc/rfc9000) | §§2–4, streams and credit. §§5–10, connection IDs, negotiation, parameters, address validation, migration and termination. §§12–14, packets, ACKs, ECN and MTU. §§16–20 and Appendix A.3, encoding, frames, errors and packet numbers. |
| [TLS for QUIC, RFC 9001](https://www.rfc-editor.org/rfc/rfc9001) | §§4–6 and 8, handshake, packet protection, key updates, ALPN and transport parameters |
| [TLS 1.3, RFC 8446](https://www.rfc-editor.org/rfc/rfc8446), [ALPN, RFC 7301](https://www.rfc-editor.org/rfc/rfc7301), [Ed25519 keys, RFC 8410](https://www.rfc-editor.org/rfc/rfc8410) | RFC 8446 §§4, 6 and 7, messages, alerts and keys. RFC 7301 §3, protocol selection. RFC 8410 §4, SubjectPublicKeyInfo. |
| [Recovery, RFC 9002](https://www.rfc-editor.org/rfc/rfc9002), [CUBIC, RFC 9438](https://www.rfc-editor.org/rfc/rfc9438), [HyStart++, RFC 9406](https://www.rfc-editor.org/rfc/rfc9406) | RFC 9002 §§5–7 and Appendices A–B, RTT, loss detection, PTO and congestion control. RFC 9438 §4 and RFC 9406 §4, CUBIC and slow start. |
| [Datagram PLPMTUD, RFC 8899](https://www.rfc-editor.org/rfc/rfc8899) | §§4–5 and 6.3, probe search, black holes and QUIC binding |
| [Unreliable datagrams, RFC 9221](https://www.rfc-editor.org/rfc/rfc9221) | §§3–5, negotiation, both DATAGRAM encodings and delivery |
| [Reliable stream reset, draft-ietf-quic-reliable-stream-reset-11](https://www.ietf.org/archive/id/draft-ietf-quic-reliable-stream-reset-11.txt) | §§3–5, transport parameter, frame and reliable size |

## Settings

The caller supplies the configuration in QUIC-1. The table gives the recommended values
and other protocol parameters and local bounds selected by the profile.

| Setting | Recommended value or profile selection |
| --- | --- |
| Credit update threshold | Half the receive window |
| Packet threshold, time threshold, timer granularity and initial RTT | RFC 9002 §6 and Appendix A.2 defaults (3 packets, 9/8, 1 ms and 333 ms) |
| Pacer burst | 10 packets |
| AES-GCM key update threshold | 2^22 seals per key |
| CRYPTO receive limit | 16 KiB per encryption level |
| Previous receive key lifetime | Three PTOs (RFC 9001 §6.5) |
| Closing period | Three PTOs (RFC 9000 §10.2) |

## QUIC-1: Shape

One `Endpoint` serves a socket or one member of a [NET-16](net.md) socket group.
The caller supplies monotonic time in `host.mono_ns` nanoseconds, UDP input and output,
and the `Random` authority. The protocol runs in Hirsel without `Foreign` code and
supports FFI-8 replay. QUIC-10 supplies the socket driver.

```hirsel signatures quic/quic
pub opaque type Endpoint
pub opaque type Connection
pub type ConnectionHandle: key = ConnectionHandle(u32)
pub type StreamId: key = StreamId(u64)
pub type EndpointConfig: cross {
    member: u16,
    members: u16,
    cid: CidPolicy,
    max_mtu: u16,
    retry: Retry,
    ack: AckPolicy,
    path: PathPolicy,
    reset_key: Secret,
    token_key: Secret,
    limits: EndpointLimits
}
pub type EndpointLimits: cross {
    connections: u32,
    unvalidated: u32,
    datagram_bytes: u32
}
pub type TransportConfig {
    max_idle_ms: u32,
    initial_max_data: u64,
    initial_max_stream_data: u64,
    max_streams_bidi: u64,
    max_streams_uni: u64,
    max_datagram_frame: u16,
    send_bytes: u64,
    flow: FlowPolicy,
    alpn: List[String],
    client_pins: Option[List[handshake.Pin]]
}
pub type Controller: key + cross = NewReno | Cubic | Bbr2
pub type CidPolicy: cross {
    active_cids: u64,
    cid_len: u8,
}
pub type CidSettings {
    active_cids: Option[u64],
    cid_len: Option[u8],
}
pub type CidError = CidLength | ActiveCids | CidPopulation
pub type FlowPolicy: cross {
    max_gaps: u16,
    congestion_controller: Controller,
}
pub type FlowSettings {
    max_gaps: Option[u16],
    congestion_controller: Option[Controller],
}
pub type RetryPolicy: cross = Never | Always | Above(u32)
pub type Retry: cross {
    life_ns: u64,
    policy: RetryPolicy,
}
pub type RetrySettings {
    retry_life: Option[u64],
    retry_policy: Option[RetryPolicy],
}
pub type RetryError = RetryLife | RetryThreshold
pub type AckPolicy: cross {
    ack_every: u8,
    max_ack_delay: u16,
    ack_ranges: u8,
}
pub type AckSettings {
    ack_every: Option[u8],
    max_ack_delay: Option[u16],
    ack_ranges: Option[u8],
}
pub type AckError = AckEvery | AckDelay | AckRanges
pub type DatagramExpiry: cross = SmoothedRtt | DurationNs(u64)
pub type StreamTieOrder: key + cross = TurnTaking | PacketBurst
pub type PathPolicy: cross {
    datagram_expiry: DatagramExpiry,
    stream_tie_order: StreamTieOrder,
    pmtu_probes: u8,
    reprobe_ns: u64,
}
pub type PathSettings {
    datagram_expiry: Option[DatagramExpiry],
    stream_tie_order: Option[StreamTieOrder],
    pmtu_probes: Option[u8],
    reprobe_ns: Option[u64],
}
pub type PathError = DatagramDuration | ProbeCount | Reprobe
pub type Priority: key {
    urgency: u8,
    then_high: u8,
    order: u64,
    then: u64
}
pub type DatagramTag: key {
    owner: u64,
    tag: u64
}
pub opaque type PayloadSlice: send + cross
pub opaque type FramedSlice: send + cross
pub const FRAMED_PREFIX_MAX: u64 = 64
pub type ListenerProfile {
    identity: Option[handshake.Identity],
    transport: TransportConfig
}
pub type PeerParams {
    max_idle_ms: u64,
    max_udp_payload: u64,
    max_ack_delay_ms: u64,
    max_datagram_frame: u64,
    reset_stream_at: bool,
    active_cid_limit: u64
}

pub type Output = Transmit(to: Addr, at: u64, len: u64, ecn: u8, send_at: u64) | Wake(at: u64)
pub type Event =
    Connected(c: ConnectionHandle, alpn: String)
    | Opened(c: ConnectionHandle, s: StreamId, early_data: bool)
    | Readable(c: ConnectionHandle, s: StreamId, early_data: bool)
    | EarlyDataRejected(ConnectionHandle)
    | Writable(ConnectionHandle, StreamId)
    | Acked(ConnectionHandle, StreamId)
    | Reset(c: ConnectionHandle, s: StreamId, code: u64, final_size: u64, early_data: bool)
    | Stopped(c: ConnectionHandle, s: StreamId, code: u64, early_data: bool)
    | Datagram(c: ConnectionHandle, data: PayloadSlice, early_data: bool)
    | DatagramRoomChanged(c: ConnectionHandle, room: u64)
    | Closed(ConnectionHandle, CloseReason)
pub type CloseReason = Transport(code: u64, frame: u64) | Application(code: u64) | Idle | Reset | Refused(Refusal)
pub type Refusal = Version | Alpn | Pin | Limit(u32) | Token | Certificate
pub type QuicError = Config | RetrySetting(RetryError) | AckSetting(AckError) | PathSetting(PathError) | Capacity(Capacity) | CidSetting(CidError) | CidExhausted | ReceiveWindow | Limit | Handshake(handshake.Error) | UnknownConnection | UnknownStream | StreamState | StreamReset(u64) | TooLarge(u64) | Unsupported

pub fn endpoint(r: Random, take c: EndpointConfig, take profiles: List[ListenerProfile]) -> Result[Endpoint, QuicError]
pub fn connect(mut e: Endpoint, now: u64, to: Addr, take name: String, take pins: List[handshake.Pin], take identity: Option[handshake.Identity], take t: TransportConfig) -> Result[ConnectionHandle, QuicError]
pub fn receive_datagram(mut e: Endpoint, mut events: List[Event], now: u64, from: Addr, ecn: u8, mut buf: Bytes, at: u64, len: u64)
pub fn drop_truncated(mut e: Endpoint)
pub fn timeout(mut e: Endpoint, mut events: List[Event], now: u64)
pub fn poll(mut e: Endpoint, mut out: Bytes, mut tx: List[Output], now: u64) -> Option[u64]
pub fn committed(mut e: Endpoint, now: u64, k: u64)
pub fn open(mut e: Endpoint, c: ConnectionHandle, bidi: bool) -> Result[StreamId, QuicError]
pub fn write(mut e: Endpoint, c: ConnectionHandle, s: StreamId, data: Bytes, fin: bool) -> Result[u64, QuicError]
pub fn write_shared(mut e: Endpoint, c: ConnectionHandle, s: StreamId, take data: PayloadSlice, fin: bool) -> Result[bool, QuicError]
pub fn read(mut e: Endpoint, c: ConnectionHandle, s: StreamId, mut out: Bytes) -> Result[bool, QuicError]
pub fn received(e: Endpoint, c: ConnectionHandle, s: StreamId) -> u64
pub fn reset(mut e: Endpoint, c: ConnectionHandle, s: StreamId, code: u64, reliable: u64) -> Result[(), QuicError]
pub fn stop(mut e: Endpoint, c: ConnectionHandle, s: StreamId, code: u64) -> Result[(), QuicError]
pub fn max_datagram_payload(e: Endpoint, c: ConnectionHandle) -> u64 noalloc
pub fn send_datagram(mut e: Endpoint, c: ConnectionHandle, take data: FramedSlice, p: Priority, tag: DatagramTag) -> Result[(), QuicError]
pub fn drop_datagrams(mut e: Endpoint, c: ConnectionHandle, tag: DatagramTag) -> u64 noalloc
pub fn drop_owner_datagrams(mut e: Endpoint, c: ConnectionHandle, owner: u64) -> u64 noalloc
pub fn payload_bytes_copied(e: Endpoint, c: ConnectionHandle) -> u64 noalloc
pub fn priority(mut e: Endpoint, c: ConnectionHandle, s: StreamId, p: Priority) -> Result[(),
    QuicError] noalloc
pub fn close(mut e: Endpoint, id: ConnectionHandle, code: u64, take reason: Bytes)
pub fn set_identity(mut e: Endpoint, alpn: String, take id: Option[handshake.Identity]) -> Result[
    (), QuicError]
pub fn set_sni_identity(mut e: Endpoint, alpn: String, name: String, take id: Option[
    handshake.Identity]) -> Result[(), QuicError]
pub fn set_client_pins(mut e: Endpoint, alpn: String, take pins: Option[List[handshake.Pin]]) -> Result[(), QuicError]
pub fn server_name(e: Endpoint, id: ConnectionHandle) -> Option[String]
pub fn peer_pin(e: Endpoint, id: ConnectionHandle) -> Option[handshake.Pin]
pub fn peer_params(e: Endpoint, id: ConnectionHandle) -> Option[PeerParams]
pub fn receive_backing_bytes(window: u64, stream_window: u64, flow: FlowPolicy) -> Result[u64, QuicError] noalloc
pub fn pto_ns(e: Endpoint, id: ConnectionHandle) -> u64 noalloc
pub fn release_gate(mut e: Endpoint, c: ConnectionHandle, at: u64, grant: u64) -> Result[(), QuicError]
pub fn release_grant(e: Endpoint, c: ConnectionHandle) -> Option[u64]
```

`max_datagram_payload` is the largest application datagram that fits the peer's limit and the
current path MTU. After `Connected`, each change to it is reported once as `DatagramRoomChanged`.

`quic.handshake` declares the identity and pin types.

```hirsel signatures quic/handshake
pub type Identity: send = Identity(chain: List[Bytes], key: Secret, alg: SignAlg)
pub type Pin = Spki(Inline[u8, 32]) | Cert(Inline[u8, 32])
```

A destination CID selects the connection. The caller uses its handle. `receive_datagram`
takes the NET-16 peer, ECN and borrowed range `buf[at, at + len)` and needs no local
address. It removes header protection inside that range, opens the ciphertext directly
into endpoint-owned scratch and keeps no reference to the buffer. Pass only complete
datagrams: a host that reads a truncated datagram calls `drop_truncated` instead, which
counts it as `Truncated` (QUIC-10). `timeout` runs timers due at `now`. `poll` returns the next deadline and
appends one ordered `Transmit` per datagram in `out`. Its `at` and `len` select the bytes,
and `send_at` is the earliest send time. QUIC-10 describes NET-16 batching.

`committed(e, now, k)` reports the prefix UDP accepted. Only those packets start loss
timers and consume congestion and anti-amplification credit. The endpoint skips the
remaining packet numbers (RFC 9000 §12.3) and returns unsent frames to their queues
without a congestion response. QUIC-5 resets and QUIC-7 purges also apply to this
suffix. A second `poll` without a commit abandons the entire first batch.

### Path MTU

The validated UDP payload size starts at the QUIC minimum of 1,200 bytes (RFC 9000 §14)
and supplies `max_datagram_size` for recovery. `endpoint` refuses a `max_mtu` outside
1,200 to 65,527 bytes (RFC 9000 §18.2).
The ceiling is the lesser of `max_mtu` and the peer's `max_udp_payload_size`. A socket's
receive slot can hold a coalesced datagram and does not determine this ceiling.

After handshake confirmation and path validation, `poll` may send one probe at a time,
subject to pacing and congestion credit for its full size. The probe is a padded 1-RTT
PING. The first probe tests the ceiling. An ACK raises the validated size.
[`place.quic.pmtu_probes`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/mtu.hirsel#L15)
losses at a size rule out that size and larger ones. Subsequent probes bisect the
remaining interval to byte precision. Probe loss neither reduces the congestion window
nor starts a persistent congestion period (RFC 9000 §14.4).

Below the ceiling, a converged search reports a wake after
[`place.quic.reprobe_ns`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/mtu.hirsel#L16) through `poll`. Expiry
reopens the search above the validated size. At the ceiling the timer stops. A new peer IP
address or persistent congestion above the base returns the MTU to base and restarts
discovery. A change of port alone keeps the validated size. Frame space is the validated size less the header and AEAD tag. For 1-RTT,
subtract one header byte, the peer CID length, four packet-number bytes and a 16-byte tag.

### Payloads and stream events

```hirsel signatures quic/quic
pub fn payload_whole(take backing: Shared[Bytes]) -> PayloadSlice noalloc
pub fn payload_slice(take backing: Shared[Bytes], at: u64, len: u64) -> Option[
    PayloadSlice] noalloc
pub fn payload_share(s: PayloadSlice) -> PayloadSlice noalloc
pub fn payload_trim_front(take s: PayloadSlice, n: u64) -> Option[PayloadSlice] noalloc
pub fn payload_trim_range(take s: PayloadSlice, offset: u64, len: u64) -> Option[
    PayloadSlice] noalloc
pub fn payload_len(s: PayloadSlice) -> u64 noalloc
pub fn payload_bytes(s: PayloadSlice) -> View[Bytes] in s noalloc
pub fn payload_retained_bytes(s: PayloadSlice) -> u64 noalloc
pub fn framed_from(take payload: PayloadSlice) -> FramedSlice noalloc
pub fn framed_prepend(mut f: FramedSlice, header: Bytes) -> bool noalloc
pub fn framed_prepend_inline(mut f: FramedSlice, header: Inline[u8, 64], n: u64) -> bool noalloc
pub fn framed_room(f: FramedSlice) -> u64 noalloc
pub fn framed_len(f: FramedSlice) -> u64 noalloc
pub fn framed_retained_bytes(f: FramedSlice) -> u64 noalloc
```

A `PayloadSlice` holds a range of an owned `Shared[Bytes]`. A valid range satisfies
`at <= size && len <= size - at`. Invalid ranges return `None`, including on overflow.
Both trims measure from the start of the current slice. Sharing and trimming preserve
the backing. A `FramedSlice` adds up to `FRAMED_PREFIX_MAX` bytes before the payload.
Prepending costs O(header length) and leaves the payload in place. A prepend exceeding
`framed_room` returns `false` with the frame intact. The caller then coalesces into one
`Shared[Bytes]`. `framed_len` includes every prefix byte.

For 1-RTT, STREAM data and DATAGRAM prefix and payload go directly into the caller's
output slot, where the packet is sealed. A failed seal leaves no partial packet in
`out` and requeues its frames. `payload_bytes_copied` counts each application byte
once per assembly copy. On receive, each DATAGRAM event owns a whole, exact-length
backing after one payload copy. The caller can reuse its receive slab immediately.
Each holder keeps its backing alive and pays the charge in QUIC-9.

`priority` sets stream priority. Streams and DATAGRAMs compete on
`(urgency, order, then_high, then, turn)`, lexicographically lowest first. Urgency
ranges from 0 to 7 and `then_high` from 0 to 1. An invalid value returns `Config`.
[`place.quic.stream_tie_order`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/mtu.hirsel#L14)
selects how streams tied on every priority field share the current packet.
[MOQ-5](moq.md) defines the MoQ mapping.

`Acked` means every send-side byte and the FIN have been acknowledged (RFC 9000 §3.1).
`received` gives the largest received offset, including unread data. `set_identity`
and `set_client_pins` replace the identity and client pins of the QUIC-3 listener
profile that serves `alpn`, for connections that select it afterwards. They return
`Config` when no profile serves `alpn`. `peer_params` exposes the
peer's parameters once received. `pto_ns` gives the current PTO (RFC 9002 §6.2.1).

## QUIC-2: Packets and frames

The codec supports the long and short headers and every RFC 9000 §19 frame, plus the
two RFC 9221 §4 DATAGRAM types and QUIC-5's reliable reset. It writes the shortest
varint and accepts every RFC 9000 §16 width for ordinary varints. On receive it
requires the minimal width for a frame type (§12.4). It sends and requires the v1 fixed bit. It does not use
[RFC 9287](https://www.rfc-editor.org/rfc/rfc9287) greasing or
[RFC 9369](https://www.rfc-editor.org/rfc/rfc9369) version 2.

The first applicable receive decision determines the reply or counted drop reason.
Drops are silent unless a reply is specified. A reply to an unmatched datagram (Version
Negotiation, Retry, refusal or stateless reset) waits for the next `poll`. The endpoint
holds at most `max(1, connections)` such replies and sends none beyond that.

1. Drop a datagram shorter than 21 bytes (RFC 9000 §10.3).
2. For Version Negotiation (§6.2), a server drops the packet. A client considers it
   only before authenticating any server packet and only if it omits the client's version.
3. For any unsupported nonzero version, a server sends one Version Negotiation packet
   if the datagram meets the QUIC minimum size. Otherwise it drops it. A client drops it.
4. A server drops an Initial below the QUIC minimum, measured across the entire datagram (§14.1).
5. For an unknown destination CID, a short header goes to QUIC-4 stateless reset.
   Only a client Initial at a server can start a connection. Drop other unmatched packets.
   - Drop an Initial with a destination CID shorter than eight bytes unless it carries a
     valid Retry token. After Retry, the client uses the server's Retry SCID (§7.2).
   - If a Retry token fails validation, the refusal code is `INVALID_TOKEN`, even at an
     admission limit (§8.1.2). Otherwise, reaching either QUIC-4 limit gives
     `CONNECTION_REFUSED`. In both cases the server queues an Initial CONNECTION_CLOSE
     only if the packet authenticates under its Initial keys. It keeps no connection
     state (§10.2.3).
   - With room under both limits, the server sends Retry if the Initial is tokenless
     and the QUIC-4 policy calls for it. Otherwise admission proceeds to packet opening.
6. Drop a packet too short to supply the header-protection sample (RFC 9001 §5.4.2).
   Recover the packet number against the largest authenticated receive number in its space
   (RFC 9000 §17.1 and Appendix A.3).
7. Drop a packet that fails authentication and charge the failure under QUIC-6.
8. Process frames in wire order. A connection error closes the connection and the
   packet receives no ACK. An unknown frame gives `FRAME_ENCODING_ERROR`. A known frame
   forbidden in this packet gives `PROTOCOL_VIOLATION` (RFC 9000 §§12.4, 19). Receiving
   DATAGRAM without having advertised it also gives `PROTOCOL_VIOLATION` (RFC 9221 §3).

Coalesced packets go through routing, protection and frame processing individually.
Dropping one packet does not discard the next. [TLS-8](tls.md) owns header and packet
protection, nonces and key phases. QUIC has no access to key bytes.

## QUIC-3: The TLS 1.3 handshake

`quic.handshake` exchanges RFC 8446 §4 messages over CRYPTO frames (RFC 9001 §4).
It uses X25519 or P-256 and the three TLS-8 suites (AES-128-GCM/SHA-256,
AES-256-GCM/SHA-384 and ChaCha20-Poly1305/SHA-256). The handshake uses ClientHello,
ServerHello, EncryptedExtensions, Certificate, CertificateVerify and Finished, plus
CertificateRequest for mutual authentication. The server selects an offered share or
returns `handshake_failure`. Only the client handles HelloRetryRequest.

A server configured with `enable_tickets` and ticket keys issues session tickets.
The client moves a ticket from `take_session_ticket` into `connect_resuming` and
opts in explicitly to sending 0-RTT data. The issuing endpoint accepts early data
at most once per ticket within the replay window. `Readable` keeps `early_data`
set for the life of a stream once any of its data or FIN arrived in 0-RTT. On
`EarlyDataRejected`, discard the application state for early streams and open
fresh streams after `Connected`.

The extensions are `supported_versions` (TLS 1.3), `key_share`, `supported_groups`,
`signature_algorithms`, `server_name`, ALPN and `quic_transport_parameters` (`0x39`).
RFC 8446 §4.2 governs unknown ClientHello extensions and unsolicited server extensions
(`unsupported_extension`). ALPN is required. No match gives `no_application_protocol`
(QUIC `0x0178`, RFC 9001 §8.1).

CertificateVerify accepts `ecdsa_secp256r1_sha256` (strict DER) and `ed25519` (raw
64-byte signature). The server signs CertificateVerify only through
`secret.sign_tls_server_verify` under `tls_serve` authority ([TLS-9](tls.md#tls-9-server-handshake))
and the endpoint's `Random`; general `secret.sign` is not used on the server handshake, so
a server key narrowed to `tls_serve` cannot sign arbitrary messages. For `P256`,
`secret.sign_tls_server_verify` returns 64 raw `r ‖ s` bytes, which the handshake DER-encodes
for `ecdsa_secp256r1_sha256` (RFC 8446 §4.2.3). Client CertificateVerify for mutual
authentication signs under TLS-5 `sign(<alg>)` authority. The available RSA signing use
produces PKCS#1 v1.5 signatures, which TLS 1.3 forbids for CertificateVerify. RFC 8446 §4.4.3
defines the signed content and `decrypt_error` on failed verification. `quic.set_identity`
accepts a `certs@1` certificate chain (DER leaf first) with its `tls_serve` key.

The client authenticates the server by matching any supplied SHA-256 pin against the
leaf. `Cert` covers its entire DER certificate. `Spki` covers the DER SubjectPublicKeyInfo
and remains valid when the same key is recertified. Authentication requires no Web PKI
chain or name check. `client_pins = None` omits client authentication. With `Some(pins)`,
the server requests a client certificate and applies the same pin rule. An empty client
Certificate gives `certificate_required` (`0x0174`), a pin mismatch `bad_certificate`
(`0x012a`). The server verifies CertificateVerify and Finished before `Connected`,
acceptance of 1-RTT frames or HANDSHAKE_DONE.

### Listener profiles

A listening endpoint holds one `ListenerProfile` per ALPN protocol ID it serves. The
ID is the single entry of the profile's `transport.alpn`. A profile owns its transport
parameters, receive windows, `client_pins` and server identities. `endpoint` returns
`Config` for a profile whose `alpn` does not hold exactly one ID of 1 to 255 bytes
(RFC 7301 §3.1) and for an ID that two profiles share. An endpoint without profiles
only connects out. A client offers exactly the `alpn` list `connect` receives.

The server selects the profile that serves the first ID in the client's ALPN list
served by any profile (RFC 7301 §3.2, RFC 9001 §8.1). Nothing a profile owns applies
before the complete ClientHello selects it. The server sends the selected profile's
transport parameters in EncryptedExtensions, signs with the selected identity, requests a client
certificate only when it has `client_pins` and matches the certificate against those
pins alone. A leaf pinned only by another profile gives `bad_certificate`.

The profile looks up the offered SNI by case-insensitive exact DNS name, then by a
wildcard covering one label, then by its optional default. With no identity it
refuses with `unrecognized_name` (RFC 6066 §3). Updates apply to new handshakes.
`server_name` returns the offered name with its original ASCII case.

Until selection a server connection idles out at the shortest idle timeout any profile
sets, or never when none sets one, and advertises no credit. QUIC-9 bounds what it holds.

RFC 9000 §§7.3 and 18 govern parameter validation and `TRANSPORT_PARAMETER_ERROR`.
The endpoint advertises `max_mtu` as `max_udp_payload_size` and advertises
`max_datagram_frame_size` only for nonzero `max_datagram_frame`. It always advertises
the empty reliable-reset parameter (QUIC-5). A nonempty value gives `TRANSPORT_PARAMETER_ERROR`.

## QUIC-4: Connections, CIDs and address validation

Use `read_cid_settings` and `bind_cids` to configure the endpoint at open.
[`place.quic.cid_len`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/admission.hirsel#L3) selects the length of
its local CIDs. Octets 1 and 2 hold the big-endian NET-16 routing member. Each member
owns its connections in its own unit. The endpoint uses neither encrypted load-balancer
CIDs nor multipath. The client's
first Initial uses a separately drawn eight-byte destination CID (RFC 9000 §7.2).
[`place.quic.active_cids`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L241) sets both the
advertised limit and the local issuance target. Each end issues up to the smaller of
its target and the peer's limit after handshake confirmation. The closed retirement
allowance is twice the validated local limit, as recommended by RFC 9000 §5.1.2.
Connection admission reserves that many owed-retirement records. A record keeps its
slot until acknowledgement, including while the frame is outstanding or needs retransmission.

Endpoint open reserves `connections × active_cids` routes and the listener reserves
one Initial route per unvalidated slot. Route keys and retained NEW_CONNECTION_ID
frames occupy fixed-size records. Live connections
include unvalidated handshakes. If their routes exceed the u64 table length or the
member's `256^(cid_len − 2)` values, open refuses with `CidSetting(CidPopulation)`.
Each endpoint draws a fresh secret and permutes a counter over all the non-routing
octets. Ten balanced Feistel rounds use HMAC-SHA256 keyed by that secret over the round
number and the right half, with one nibble per octet in each half. Every round is
invertible. A counter value can therefore identify only one issuance, including Retry
and stateless refusal CIDs. The endpoint advances the counter when publishing a CID.
Retirement removes the route immediately and closing a connection releases all its
routes. Neither operation rewinds the counter (RFC 9000 §5.1).

After the last value, `connect` refuses with `CidExhausted` before starting a handshake.
An incoming Initial that needs admission receives no reply. Each refused admission
increments the `CidExhausted` drop count. A connection that needs another CID counts
one refusal and stops issuing. Its outstanding CIDs still route. The same rule applies
when a connection exhausts the RFC 9000 sequence-number field.

Socket-group members share `reset_key` and `token_key`. Any member can validate a group
token. A restarted member recognizes its predecessor's resets. The reset token is
the first 16 bytes of HMAC-SHA256 over the CID with `reset_key` and its `mac` use.
Only an unmatched short-header datagram of length `n > 21 + cid_len` can elicit a reset.
The endpoint sends at most one short-header reset per datagram. For `n ≤ 43` the reply is
`n − 1` bytes. Otherwise its length is uniform in `[43, n − 1]` (RFC 9000 §§10.3–10.3.3).

On an unvalidated server path the RFC 9000 §8.1 amplification budget counts UDP bytes
per path, including padding and coalesced packets. QUIC-1 defines when sends count. For passive
rebinding a non-probing packet from a new address starts PATH_CHALLENGE. Data waits for
PATH_RESPONSE, and the budget applies to the new path until then. Congestion state resets unless only the port changed (§§9.3–9.4). The
client keeps its path. Active migration and `preferred_address` are unsupported.

A Retry token encodes `type ‖ salt ‖ sealed`, with type octet `0x01` and a fresh
16-byte salt from `Random`. An Initial with any other token type counts as tokenless.
The server derives a 32-byte key with HKDF-SHA256 from `token_key`, the salt and
`"hirsel quic token" ‖ type`. It seals the original DCID followed by the issue time
with ChaCha20-Poly1305 and a zero nonce. The AAD is `type ‖ salt ‖ address ‖ Retry SCID`.
The server checks the binding using the presenting Initial's source IP and port and its
DCID. A failed binding or an age past
[`place.quic.retry_life`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L15) invalidates
the token. The endpoint binds that lifetime and
[`place.quic.retry_policy`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L19) when
it opens. Use `read_retry_settings` and `bind_retry` to configure them through a
typed `quic.RetrySettings` document. Members that validate the same tokens use
the same lifetime and token key.

The server never sends NEW_TOKEN. A client accepts a valid NEW_TOKEN frame, acknowledges
the packet carrying it and discards the token (RFC 9000 §§8.1.3 and 19.7).

For a tokenless Initial eligible for Retry under QUIC-2, `Always` sends Retry,
`Never` skips it and `Above(n)` sends it while at least `n` handshakes are in progress.
`endpoint` returns `RetrySetting(RetryThreshold)` for `Above(n)` with `n ≥ unvalidated`.
It returns `Config` for `unvalidated > connections`, `members = 0` or `member ≥ members`.
A CID length outside 3 to 20 gives `CidSetting(CidLength)`. An endpoint that also accepts
incoming connections routes Retry to an outgoing connection by destination CID. The
connection checks its role, peer address and the original destination CID before accepting
the Retry. Retry uses the v1
integrity tag in RFC 9001 §5.8. `connections` bounds live connections per endpoint and
`unvalidated` bounds handshakes in progress.

## QUIC-5: Streams and flow control

RFC 9000 §§2–4 govern bidirectional and unidirectional streams, MAX_STREAMS, connection
and stream credit, `FLOW_CONTROL_ERROR` and `STREAM_LIMIT_ERROR`. The endpoint sends
the applicable `*_BLOCKED` frame when blocked and treats received ones as advisory.
Use `read_flow_settings` and `bind_flow` when opening the listener or client connection.
Receive credit bounds buffered bytes by `initial_max_stream_data` per stream and
`initial_max_data` per connection. Application reads advance credit, at the credit
update threshold. Unread data that a peer reset discards also returns its connection
credit. A frame that would exceed
[`place.quic.max_gaps`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/admission.hirsel#L55) disjoint out-of-order ranges is
dropped without an ACK, so the sender can retransmit.

`send_bytes` bounds queued and unacknowledged data across the connection's streams.
`write` returns the count that fits stream credit and the remaining local budget,
including rounding. `write_shared` admits a whole slice with `Ok(true)` or returns
`Ok(false)` when its charge would exceed the budget. A short `write` or an `Ok(false)`
requests one `Writable` for that stream, emitted when ACKs or peer credit leave room. QUIC-9 owns the charges.

`reset(e, c, s, code, reliable)` sends RESET_STREAM for zero reliable size. For a
positive size it sends RESET_STREAM_AT (type `0x24`) only if the peer advertised
`reset_stream_at` (`0x1d`). Otherwise it returns `Unsupported`. Draft-11 §§3–5 govern
the reliable prefix. Reset immediately discards queued, unacknowledged and retransmittable
bytes at or above `reliable`, including the uncommitted suffix of a poll. Those bytes
are never sent again. Earlier bytes remain deliverable and retransmittable. A received
reliable reset applies the same prefix. `Event.Reset` gives its code and final size.

## QUIC-6: Loss detection and congestion control

RFC 9002 §§5–7 and Appendices A–B govern RTT, packet- and time-threshold loss, PTO
backoff and persistent congestion. Recovery uses the peer's `max_ack_delay`.
`FlowPolicy.congestion_controller` selects NewReno, CUBIC with HyStart++, or BBRv2.
Pacing spreads a window over a smoothed RTT, subject to the pacer burst. `poll`
reports `Wake` at the next paced send time.

Initial and Handshake acknowledge immediately. Application
[`ack_every`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L25) (default 1) sets how many
ack-eliciting packets make an ACK due at the next `poll` (RFC 9000 §§13.2.1–13.2.2).
The endpoint advertises its local [`max_ack_delay`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L26)
and schedules a wake for the first packet's deadline. Reordering and CE can make an
ACK immediate. It forgets the oldest received range when a new one would exceed
[`place.quic.ack_ranges`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/connection.hirsel#L27) and bounds the ranges
it advertises by the same limit (RFC 9000 §13.2.3). NET-16 supplies received ECN marks. ACK_ECN
validates the path under RFC 9000 §13.4.2. A validated CE increase elicits the loss
response at most once per RTT. The endpoint does not implement L4S.

The endpoint initiates a key update only after confirmation and an ACK in the current
phase. Only an authenticated packet under the next key advances receive keys and elicits
the corresponding send update. A forged phase flip leaves the current key usable. The
previous receive key stays usable for its profile lifetime (RFC 9001 §§6.1–6.5).

The profile counts seals per send key and failed opens over the connection, across all
keys. RFC 9001 §6.6 gives the numerical
limits for AES-GCM (2^23 seals and 2^52 failed opens) and ChaCha20-Poly1305 (2^36
failed opens and a seal limit beyond the packet number space). AES-GCM updates at the profile
threshold. A send key that reaches its seal limit without an update, or a failed-open
count that exceeds the integrity limit, closes the connection with `AEAD_LIMIT_REACHED`
(`0x0f`).

RFC 9001 §§4.1.2 and 4.9 govern HANDSHAKE_DONE and retirement of Initial and Handshake
keys. For the client, sending its first Handshake packet means committing it to UDP.

## QUIC-7: Datagrams

RFC 9221 §§3–5 govern negotiation, frame size, ACK elicitation, congestion control
and delivery without retransmission. `send_datagram` returns `Unsupported` unless the
peer advertised `max_datagram_frame_size`.
Its frame size is one type byte plus the length varint plus `framed_len`. Exceeding
the peer's limit or the frame space of one empty 1-RTT packet (QUIC-1) gives
`TooLarge(n)` with `n = framed_len` and sends nothing. Exceeding `send_bytes` gives
`Limit`. The first poll sets the datagram deadline from
[`place.quic.datagram_expiry`](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/mtu.hirsel#L13).
An expired datagram still uncommitted to UDP is dropped and counted as
`DatagramLate`. QUIC-9 defines its charge.

A `DatagramTag` is the pair `(owner, tag)`. QUIC compares owners only for equality.
Raw callers use owner zero. A session layer assigns an owner never reused by another
session on that connection. `drop_datagrams` purges exact pair matches.
`drop_owner_datagrams` purges all tags for the owner. Both include polled but uncommitted
datagrams, return the number removed and leave UDP-committed datagrams alone.

Receive delivers `Event.Datagram` in arrival order without reassembly or an application
ACK. `EndpointLimits.datagram_bytes` bounds the sum of payload lengths across held events
for all endpoint connections. A datagram that would exceed the remaining room is dropped
and counted as `DatagramBuffer`. Within one receive batch each admitted datagram
reduces the room for those after it.

## QUIC-8: Timers, closing and idling

RFC 9000 §10.1 defines the negotiated idle timeout, its disabled case and the
three-PTO floor. `close` sends CONNECTION_CLOSE and stays in closing for the
profile closing period (§10.2). It sends at most one close per received datagram, no larger than the received
byte count. Draining discards all input. The caller learns all deadlines from `poll`.

## QUIC-9: Memory and bounds

The connection's configuration bounds every per-connection table for its lifetime.
QUIC-5 bounds receive and send buffering, QUIC-6 bounds ACK ranges, QUIC-4 bounds CIDs
in each direction, and QUIC-7 bounds endpoint receive events. Sent-packet records are
bounded by the congestion window in packets plus PTO probes. The CRYPTO receive limit
bounds both bytes ahead of the read position and a single reassembled handshake message,
per encryption level. Exceeding it gives `CRYPTO_BUFFER_EXCEEDED`.

Table allocation can raise the local `Capacity` failure defined by [MEM-21](budgets.md)
at each of these points. QUIC sends no CONNECTION_CLOSE for that failure.

- A connection reserves its recovery and CID tables, receive page bytes and free-page
  index before it sends its first handshake flight. The pool has
  `w + min(w, 2 × (max_gaps + 2))` pages of 1,024
  bytes, where `w` is the connection receive window rounded up to pages. Receive
  windows must fit QUIC varints and pool page numbers must fit the usable u32 range.
  An unrepresentable window gives `ReceiveWindow`. The client reserves before starting
  TLS. On insufficient backing it returns `Capacity` without sending an Initial.
- The server checks the Initial's protection, token and admission limits, then reserves
  the CID tables. It reserves the receive pool and in-flight tables when the ClientHello
  selects a QUIC-3 listener profile, sized by that profile. Until selection the
  connection holds only tables that `EndpointConfig` and the CRYPTO receive limit bound,
  which are the same under every profile. No connection therefore holds more than its
  own profile's bound, and an unvalidated handshake holds no profile's receive pool
  before its ClientHello is complete. On insufficient backing the server counts
  `ReceiveBuffer` and sends no reply. It publishes no connection when the first Initial
  completes the ClientHello. A connection published by an earlier Initial drains.
- Application-key installation enables the reserved receive pool and initializes the
  tables for in-flight application data. If those tables cannot be funded, the handshake
  stops before `Connected` and the endpoint sends no 1-RTT packets.
- At stream creation, the endpoint reserves a page index for a receive direction and
  send-piece tables for a send direction. On refusal the peer sees no frame opening
  a local stream and receives no ACK for a packet whose processing needed the new stream.

Wire checks use the slice's length. Retained memory follows [MEM-24](budgets.md).
Each holder pays the whole backing's capacity rounded up to eight bytes plus the shared
node, `round8(bytes[Bytes] + 40)`, regardless of slice range or aliases.
`payload_retained_bytes` and `framed_retained_bytes` measure this storage. A copied
`write` pays its length rounded up to eight. A held `write_shared` pays the slice charge.
A queued DATAGRAM pays its framed retained bytes plus `4 × bytes[QueuedDatagram]`
for the queued and staged records under the MEM-24 growth rule.

A charge follows the piece or datagram through staging and requeue. It settles once.

- ACKs release a copied piece by acknowledged byte and release the rounding remainder
  with the last byte. A held slice stays fully charged until the ACK floor passes its end.
- Reset releases discarded pieces. A piece straddling the reliable boundary stays charged.
  Datagram purges release the matching charges.
- UDP commit or expiry releases a datagram. Closing releases everything the connection holds.

## QUIC-10: The driver

```hirsel signatures quic/quic
pub fn drive(mut e: Endpoint, clock: Clock, mut sock: UdpSocket, mut events: List[Event], until: u64) -> Result[(), NetError] waits
```

`drive` runs due timers, polls, then hands the batch of `UdpTx(to, at, len, ecn, dscp: 0)`
records to one NET-16 `udp_send` after waiting for the first future `send_at`. It
reports the committed prefix under QUIC-1 before taking the next deadline. It then
receives one batch until that deadline or `until`, whichever comes first. Queued output
therefore leaves before a receive wait. It passes a truncated `UdpPacket` to `drop_truncated`,
which counts it as `Truncated`. A too-small socket slot is observable through that counter. NET-16 exposes
no slot-size query to the driver.

Packets that fill to the limit are padded to that limit. Consecutive equal-length
packets for one peer form a NET-16 GSO train on Linux. Darwin sends them individually.

### Release gate

Each connection has a release gate for its **stream packets**: packets that carry a
STREAM frame, whether the data is new, a loss retransmission or a PTO probe's.
`release_gate(e, c, at, grant)` sets the gate. It is closed while `poll`'s `now` is before
`at`, and from `at` it is open with a grant of `grant` bytes. A connection whose gate was never
set sends without it. `release_grant` returns the unspent grant.

- **Closed.** `poll` stages no stream packet. When stream data waits for the gate, `poll`
  reports `at` as a deadline.
- **Grant.** A stream packet is staged only if its whole datagram size, header, tag and
  padding included, is at most the unspent grant. A larger packet waits whole: it is
  neither split nor shrunk to fit, and the grant is never rounded up to a packet.
  `committed` debits the grant by the size of each stream packet in the accepted
  prefix. Packets it abandons debit nothing. The gate stays open with whatever is left
  until the next `release_gate`, which replaces both the instant and the grant.
- **Exempt.** Every frame other than STREAM is exempt: ACK, MAX_DATA, MAX_STREAM_DATA,
  MAX_STREAMS, CONNECTION_CLOSE, handshake and path frames, DATAGRAM, and a PTO probe's
  PING. A packet that would mix held stream data with exempt frames is sent with the
  exempt frames and without the stream data.
- **Timers.** The PTO, idle and ACK-delay timers of a gated connection run unchanged.
  Held stream data stays queued under QUIC-5 and QUIC-9, and a PTO that fires while the
  gate holds its stream data sends a probe without that data.

`release_gate` applies to packets staged by a later `poll`. Packets already staged commit
without debiting the new grant.

## Laws

- [QUIC law declarations](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/hirsel.hcfg)
- [QUIC interoperability runner](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/interop.py)
- Release gate (QUIC-10): `release_gate_holds_stream_packets` in
  [the stream laws](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/stream_laws.hirsel) holds new and
  retransmitted stream data behind a closed gate and bounds each release by its grant.
