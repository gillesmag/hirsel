# WebTransport over HTTP/3

`webtransport` is a sans-IO client and server over [QUIC](quic.md). Its wire profile uses the following editions.

| Subject | Normative reference |
| --- | --- |
| Session establishment, streams, datagrams, flow control, termination, draft selection and codepoints | [WebTransport over HTTP/3, draft 17 §§3–6, 7.1 and 9](https://datatracker.ietf.org/doc/html/draft-ietf-webtrans-http3-17#section-3). The transport model is [WebTransport overview, draft 13 §§2–5](https://datatracker.ietf.org/doc/html/draft-ietf-webtrans-overview-13#section-2). |
| Browser negotiation in WT-1 | [WebTransport over HTTP/3, draft 07 §§3.1, 3.3 and 6](https://datatracker.ietf.org/doc/html/draft-ietf-webtrans-http3-07#section-3.1) and [draft 02 §§3.1, 3.3 and 6](https://datatracker.ietf.org/doc/html/draft-ietf-webtrans-http3-02#section-3.1). |
| HTTP/3 messages, GOAWAY, streams, frames, errors and unknown extensions | [RFC 9114 §§4–9](https://www.rfc-editor.org/rfc/rfc9114#section-4) |
| QPACK tables, wire format, settings and errors | [RFC 9204 §§3–6 and Appendix A](https://www.rfc-editor.org/rfc/rfc9204#section-3), with the Huffman alphabet in [RFC 7541 Appendix B](https://www.rfc-editor.org/rfc/rfc7541#appendix-B) |
| Extended CONNECT | [RFC 9220 §3](https://www.rfc-editor.org/rfc/rfc9220#section-3) |
| HTTP Datagrams and capsules | [RFC 9297 §§2–3](https://www.rfc-editor.org/rfc/rfc9297#section-2) |
| Browser certificate hashes | [W3C WebTransport Candidate Recommendation, §6.9](https://www.w3.org/TR/2026/CR-webtransport-20260730/#dom-webtransportoptions-servercertificatehashes) |

## WT-1: Codepoints

Hirsel clients offer draft 17 only. Servers select the first matching row in the client's SETTINGS.
Both roles send the draft 17 setting. Servers also advertise the two browser profiles when `sessions` and `sessions_per_connection` permit a session.

| Profile | Version setting | Sent value | Peer value for selection | CONNECT `:protocol` |
| --- | --- | --- | --- | --- |
| Draft 17 | `SETTINGS_WT_ENABLED` (`0x20b8933b`) | 1 | 1 | `webtransport-h3` |
| Browser draft 07 | `SETTINGS_WEBTRANSPORT_MAX_SESSIONS` (`0xc671706a`) | 1 | Positive | `webtransport` |
| Browser draft 02 | `SETTINGS_ENABLE_WEBTRANSPORT` (`0x2b603742`) | 1 | 1 | `webtransport` |

The server requires a recognized setting because it supports only these profiles. Draft 17 §7.1
also describes selecting the final version when the client sends no recognized draft codepoint.
The browser profiles use WT-4 framing and the close and drain capsules. Draft 02 acceptance
includes `sec-webtransport-http3-draft: draft02` in the response.

The ALPN is `h3`. All profiles use QUIC DATAGRAM with a positive `max_datagram_frame_size`,
`SETTINGS_H3_DATAGRAM` = 1 on both sides and `SETTINGS_ENABLE_CONNECT_PROTOCOL` = 1 on the
server. DATAGRAM capsules are outside this profile. Draft 17 also requires `reset_stream_at`.
If a requirement is missing, the client closes the connection with `WT_REQUIREMENTS_NOT_MET`
before opening a session. The server resets each affected WebTransport CONNECT with `H3_MESSAGE_ERROR`.
Server push and PRIORITY_UPDATE are outside the profile. A PUSH_PROMISE is `H3_FRAME_UNEXPECTED`.

## WT-2: Shape

```hirsel signatures webtransport/webtransport
pub opaque type Endpoint
pub type SessionHandle: key = SessionHandle(conn: quic.ConnectionHandle, id: quic.StreamId)
pub type Admission {
    authorities: List[String],
}
pub type Limits {
    origin: std.http_origin.OriginPolicy,
    sessions: u16,
    sessions_per_connection: u16,
    pending_connects: u16,
    streams_bidi: u64,
    streams_uni: u64,
    data: u64,
    buffered: u16,
    buffered_datagrams: u16,
    header_bytes: u32,
}
pub type Settings {
    early_expiry: Option[u8],
    cert_rotate: Option[u32],
}
pub type SettingsError: cross = EarlyExpiry | CertRotate | StreamsBidi | StreamsUni | DataWindow | Budget(Capacity)
pub type ReadError = Missing(String) | Data(std.data.Report)
pub type TransportGrant {
    connections: u32,
    memory_bytes: u64,
}
pub type Request {
    authority: String,
    path: String,
    origin: Option[String],
    protocols: List[String],
    headers: List[(String, String)]
}
pub type Verdict = Accept(protocol: Option[String], headers: List[(String, String)]) | Refuse(status: u16)
pub type Refusal = Status(u16) | Pin
pub type Event = Requested(SessionHandle, Request) | Ready(s: SessionHandle, protocol: Option[String]) | Refused(s: SessionHandle, reason: Refusal) | Stream(s: SessionHandle, stream: quic.StreamId, bidi: bool) | Readable(SessionHandle, quic.StreamId) | Writable(SessionHandle, quic.StreamId) | Reset(s: SessionHandle, stream: quic.StreamId, code: Option[u32], final_size: u64) | Stopped(s: SessionHandle, stream: quic.StreamId, code: Option[u32]) | Acked(SessionHandle, quic.StreamId) | Datagram(SessionHandle, quic.PayloadSlice) | Draining(SessionHandle) | Closed(s: SessionHandle, code: u32, reason: Bytes)
pub type WtError = UnknownSession | State | Url | Blocked | Quic(quic.QuicError)

pub fn default_settings() -> Settings
pub fn read_settings(input: Bytes, limits: std.data.Limits) -> Result[Settings, std.data.Report]
pub fn read_admission(input: Bytes, envelope: std.data.Limits) -> Result[Admission, ReadError]
pub fn read_limits(input: Bytes, envelope: std.data.Limits, take origin: std.http_origin.OriginPolicy) -> Result[Limits, ReadError]
pub fn endpoint(take admission: Admission, take limits: Limits, settings: Settings, grant: TransportGrant) -> Result[Endpoint, SettingsError]
pub fn transport(w: Endpoint) -> quic.TransportConfig
pub fn receive(mut w: Endpoint, mut e: quic.Endpoint, now: u64, events: List[quic.Event], mut out: List[Event])
pub fn poll(mut w: Endpoint, mut e: quic.Endpoint, now: u64, mut out: List[Event]) -> Option[u64]
pub fn answer(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, take v: Verdict) -> Result[(), WtError]
pub fn connect(mut w: Endpoint, mut e: quic.Endpoint, now: u64, to: Addr, url: String, take pins: List[quic.handshake.Pin], take protocols: List[String]) -> Result[SessionHandle, WtError]
pub fn open(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, bidi: bool) -> Result[quic.StreamId, WtError]
pub fn read(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, mut into: Bytes) -> Result[(u64, bool), WtError]
pub fn write(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, data: Bytes, fin: bool) -> Result[u64, WtError]
pub fn write_shared(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, take data: quic.PayloadSlice, fin: bool) -> Result[bool, WtError]
pub fn reset(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, code: u32) -> Result[(), WtError]
pub fn reset_at(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, code: u32, reliable: u64) -> Result[(), WtError]
pub fn priority(w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, p: quic.Priority) -> Result[(), WtError]
pub fn stop(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, stream: quic.StreamId, code: u32) -> Result[(), WtError]
pub fn send_datagram(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, take data: quic.FramedSlice, p: quic.Priority, tag: u64) -> Result[(), WtError]
pub fn drop_datagrams(w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, tag: u64) ->
    u64 noalloc
pub fn drain(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle)
pub fn close(mut w: Endpoint, mut e: quic.Endpoint, s: SessionHandle, code: u32, reason: Bytes)
pub fn dropped_datagrams(w: Endpoint) -> u64 noalloc

pub opaque type BrowserIdentity: send
pub type CertificateError = Lifetime | Rotation | Key(KeyError) | Certificate(std.x509_build.BuildError) | State | Quic(quic.QuicError) | Kept(std.rotate.Kept)
pub fn browser_identity(w: Endpoint, r: Random, serial: u64, name: String, not_before: std.time.Timestamp, not_after: std.time.Timestamp) -> Result[BrowserIdentity, CertificateError]
pub fn browser_server(mut w: Endpoint, r: Random, now: std.time.Timestamp, take config: quic.EndpointConfig, take current: BrowserIdentity, take next: BrowserIdentity) -> Result[quic.Endpoint, CertificateError] waits
pub fn rotate(mut w: Endpoint, mut e: quic.Endpoint, r: Random, now: std.time.Timestamp, take next: BrowserIdentity) -> Result[(), CertificateError] waits
pub fn certificate_rotation_at(w: Endpoint) -> Option[i64]
pub fn certificate_hashes(w: Endpoint) -> List[quic.handshake.Pin]
```

One `Endpoint` serves both roles over one `quic.Endpoint`. A `SessionHandle` identifies the
connection and its CONNECT stream for the endpoint's lifetime. The pair is never reused.
At open, the endpoint owner supplies an explicit `Admission`, independent of the
resource profile in `Limits`. The owner can read these through `read_admission` and
`read_limits`. Each omitted field refuses with `Missing` naming the qualified setting.
`endpoint` checks the derived QUIC stream counts and receive window before publishing
the endpoint. It prices the QUIC receive and send windows, the pending CONNECT headers
and parked input per granted connection, and the advertised session slots against the
owner's transport allowance. An overflowing or unaffordable price returns `Budget`.
The endpoint caps the number of connections it manages at the granted count.
`transport(w)` supplies the checked WT-1 transport configuration with stream credit
for the control and QPACK streams, CONNECT streams and each session's data streams.

`connect` returns a pending handle. It reuses an eligible connection with the same destination
address, authority and pin list, or starts a pinned connection (QUIC-3). The client receives
`Ready` with the selected protocol after the handshake, SETTINGS exchange and final
successful response. A refusal carries `Status(n)` for an unsuccessful final status or
`Pin` for a TLS pin mismatch. Other QUIC or HTTP/3 failures first emit `Closed`.

The application receives session events and uses the session API for all stream operations.
An unknown handle returns `UnknownSession`. An invalid phase or a stream belonging to another
session returns `State` and leaves that stream untouched. `connect` requires an HTTPS URL
with an authority. For `https://authority` it sends `/` as the request path (RFC 9114
§4.3.1). An invalid URL returns `Url`. QUIC errors propagate as `Quic`.

Stream reads and writes pass application buffers or shared slices without a WebTransport copy.
While an opened stream's header waits for QUIC credit, `write` returns 0 and `write_shared`
returns `false`. The owner receives `Writable` when the header clears and `Acked` on QUIC
acknowledgement of the last byte. `priority` sets the stream's QUIC-1 priority.

`reset_at` retains the header and the first `reliable` application bytes under QUIC-5.
`reset` requests zero reliable application bytes. An offset beyond the bytes written returns
`Quic(StreamState)`. Without `reset_stream_at`, a browser session uses ordinary RESET_STREAM
at offset zero and returns `Quic(Unsupported)` for a positive offset. `reset` and `stop`
use the application-error mapping in draft 17 §4.4. `Reset` and `Stopped` carry the decoded
32-bit code or `None` for a wire error outside that mapping.

`receive` consumes the QUIC events of one `quic.receive_datagram` or `quic.timeout` call.
The next `receive` or `poll` delivers events from `answer`. `poll` also expires pending
input under WT-4 and returns the next deadline for the QUIC driver's wait.

## WT-3: Session establishment

1. The server holds decoded requests until the peer's SETTINGS arrive.
   [`place.webtransport.pending_connects`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L24)
   bounds requests per connection from the start of header buffering through the application
   verdict. The server resets excess requests with `H3_REQUEST_REJECTED`.
   RFC 9114 §6.2.1 and RFC 9204 §4.2
   govern closure of the control and QPACK streams.
2. The client sends the extended CONNECT of draft 17 §3.2 with the token selected by WT-1.
   It may open streams and send datagrams after sending CONNECT while awaiting the response.
3. At admission, the server answers an authority outside
   [`place.webtransport.authorities`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L9)
   with `404`. It applies the shared [upgrade origin policy](http.md#websocket-origin-policy)
   to [`place.webtransport.origin`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L16)
   under SPEC-RULE-1128. A refusal sends `403` before `200` and delivers no
   `Requested` event.
4. The application calls `answer` once. `Accept` sends `200` with any selected protocol from
   the client's offer, using draft 17 §3.3. The server emits `Ready` with that selection before
   delivering buffered streams or datagrams. Until acceptance it reads nothing beyond the
   request HEADERS and delivers no session data. It processes early capsules on acceptance
   and discards them on refusal. `Refuse(n)` sends the given status in the range 300–599.
   A second verdict or an invalid refusal status returns `State`.
5. Draft 17 §6 governs termination, the close reason's UTF-8 and size checks, and teardown
   of the session's streams. On peer close, the endpoint answers with FIN and STOP_SENDING
   (`WT_SESSION_GONE`) and emits `Closed` with the peer's code and reason. FIN or reset
   without a close capsule gives code zero and an empty reason. Local `close` truncates an
   overlong reason at a UTF-8 boundary and sends the capsule and FIN for a live session.
   For a pending session it resets an opened CONNECT stream with `H3_REQUEST_CANCELLED`
   (RFC 9114 §4.1.1). If CONNECT is still unsent, it closes the unused connection with
   `H3_NO_ERROR`. Local close emits no `Closed` event.
6. `Draining` reports WT_DRAIN_SESSION or GOAWAY. On GOAWAY the client reports `Closed`
   for unsent sessions and those at or above the indicated stream ID. RFC 9114 §5.2 governs
   invalid or increasing GOAWAY IDs.
7. A well-formed ordinary request or plain CONNECT receives `404` with no body, FIN and
   STOP_SENDING (`H3_NO_ERROR`). A different extended CONNECT protocol receives `501`.
   Malformed requests receive a stream reset with `H3_MESSAGE_ERROR` (RFC 9114 §§4.1–4.4).
   The client waits for the required server SETTINGS before sending CONNECT and skips interim responses.

## WT-4: Streams, datagrams and buffering

Draft 17 §§4.2–4.5 govern stream headers, placement of the bidirectional signal and
datagram association. The server waits for a referenced client bidirectional stream whose
CONNECT it has yet to see. The client waits for its CONNECT response. Pending streams hold
only their headers. All application bytes after the header remain available through `read`.
An invalid session ID on a stream is a connection error (`H3_ID_ERROR`). A stream arriving
for a closed session receives `WT_SESSION_GONE`.

Draft 17 §4.6 leaves the choice of which input to discard to the endpoint. Per connection,
[`place.webtransport.buffered`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L33) limits pending streams
and [`place.webtransport.buffered_datagrams`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L35)
limits pending datagrams.
At capacity the endpoint resets the newest stream with `WT_BUFFERED_STREAM_REJECTED`
or drops the newest datagram. Pending input expires after the configured number of QUIC PTOs
([`place.webtransport.early_expiry`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L43)).
Expiry or closure of the pending CONNECT rejects buffered streams with the same code
and drops buffered datagrams.

`send_datagram` prefixes the caller's framed slice with the quarter stream ID before any
application header. `Datagram` delivers a shared slice after that ID. Neither path copies
the payload. An invalid quarter stream ID is `H3_DATAGRAM_ERROR` (RFC 9297 §2.1).
The endpoint drops datagrams whose session is gone. `dropped_datagrams` counts receive-side drops.

The sender preserves the caller's priority and tag. Its QUIC-7 datagram owner is the CONNECT
stream ID plus one, distinct from raw QUIC owner zero. `drop_datagrams(s, tag)` purges that
session's matching sends under QUIC-7. Session termination purges all its queued sends and
buffered receive datagrams.

## WT-5: Flow control and session limits

Draft 17 §5.1 governs negotiation, the single-session restriction and ignored flow-control
capsules when either endpoint offers no session credit. In this mode the client never sends
a concurrent second CONNECT and the server resets one with `H3_REQUEST_REJECTED`.
Browser profiles use QUIC credit only and allow one session per connection within
`sessions_per_connection` and `sessions`.

[`place.webtransport.sessions_per_connection`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L21)
limits simultaneous sessions on a connection and
[`place.webtransport.sessions`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L19)
limits them across the endpoint. The server answers a CONNECT past either limit with `429`
subject to the draft 17 single-session restriction above. Both endpoints advertise
[`place.webtransport.streams_uni`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L28),
[`place.webtransport.streams_bidi`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L26) and
[`place.webtransport.data`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L31) as the initial
session windows (draft 17 §§5.3–5.5).

Charge each stream's highest received body offset, including the final size on reset and
excluding its header. A data or stream overrun closes the affected session immediately with
`WT_FLOW_CONTROL_ERROR`, even before the application reads. Draft 17 §5.4 also makes the
WT_MAX_STREAM_DATA and WT_STREAM_DATA_BLOCKED capsules a session error. As the application reads or peer streams
close, the endpoint sends the corresponding credit increase at the **window update threshold**.

Writes take at most the peer's remaining session data credit. A credit-limited write signals
WT_DATA_BLOCKED. A stream open beyond the peer's stream credit returns `Blocked` and signals
WT_STREAMS_BLOCKED. Reset refunds accepted bytes beyond the QUIC final size.

## WT-6: QPACK

Hirsel advertises zero dynamic table capacity. It encodes and accepts static references
and literals with static or literal names. It decodes Huffman strings and encodes them when shorter.
In this profile, an insert or a positive capacity instruction on the encoder stream is
`QPACK_ENCODER_STREAM_ERROR`. A dynamic field reference or a nonzero Required Insert Count
is `QPACK_DECOMPRESSION_FAILED` (RFC 9204 §§3.2, 4.3, 4.5 and 6).

[`place.webtransport.header_bytes`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L37)
sets the advertised SETTINGS_MAX_FIELD_SECTION_SIZE. The decoder stops at the
decoded limit. RFC 9114 §4.2.2 permits refusing oversized sections. Hirsel treats the
message as malformed and resets the stream with `H3_MESSAGE_ERROR`.
A HEADERS payload longer than the **encoded header bound** receives the same reset without
buffering the whole frame.

## WT-7: Certificates for browsers

Chromium and Firefox can authenticate the server through `serverCertificateHashes`.
This profile uses QUIC-3 `Pin.Cert`, the SHA-256 digest of the DER leaf, and `quic.set_identity`
takes a `certs@1` certificate chain with its `tls_serve` key for public names. Hirsel chooses
ECDSA P-256, which W3C WebTransport §6.9 requires browsers to support. `browser_identity`
rejects a nonpositive validity
interval or one over the W3C two-week limit with `Lifetime` before minting a key. It uses
the caller's `Random` authority to issue a self-signed server leaf with the DNS name or IP
address in subjectAltName.

`browser_server` serves the current identity. The page or signaling service publishes
`certificate_hashes` in order, current pin then next pin. `certificate_rotation_at` gives
the Unix second before which the server rotates. The deadline derives from the credential's
validity and [`place.webtransport.cert_rotate`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/endpoint.hirsel#L47).
An explicit age at or after expiry refuses before minting a key. `rotate` promotes the next identity for new handshakes
and installs the supplied successor, under the rotation lifecycle of [TLS-10](tls.md#tls-10-rotation):
`browser_server` and `rotate` pass each next identity through `std.rotate.admit` at `now`
before announcing it, and a refused one returns `Kept` and changes nothing. Established connections retain their identity.
A new connection pinned only to the retired certificate receives `Refused(Pin)`.

## Settings

Callers supply all fields of `Limits` (WT-2). `read_limits` takes the validated
origin policy separately from the resource document. Use `read_settings` to decode a typed
`webtransport.Settings` document or pass `default_settings()` to use declared defaults.
The endpoint validates its settings at creation.

| Derived quantity | Rule |
| --- | --- |
| Window update threshold (WT-5) | Half the initial window, rounded down, with a minimum of one unit |
| Encoded header bound (WT-6) | `4 × header_bytes + 64` bytes |

## Laws

- [Codepoint and QPACK laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/laws.hirsel)
- [CONNECT negotiation and refusal laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/session_laws.hirsel)
- [Buffering, close and stream laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/stream_laws.hirsel)
- [Session flow-control laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/flow_laws.hirsel)
- [Certificate laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/certificate_laws.hirsel)
- [Browser qualification runner](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webtransport/browser/run.py)
