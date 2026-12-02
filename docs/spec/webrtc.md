# WebRTC sessions and the SFU router

## Conformance profile

| Subject | Normative edition and sections |
| --- | --- |
| SDP and JSEP | [RFC 8866 §§5–6, 9](https://www.rfc-editor.org/rfc/rfc8866#section-5) defines the fields and grammar. [RFC 9429 §§5.2–5.3, 5.8–5.11](https://www.rfc-editor.org/rfc/rfc9429#section-5.2) defines construction, validation and application of offers and answers. |
| Bundled transport | [RFC 9143 §§7, 9, 15](https://www.rfc-editor.org/rfc/rfc9143#section-7) defines tagging, multiplexing and MID. [RFC 8859 §4.7](https://www.rfc-editor.org/rfc/rfc8859#section-4.7) defines identical payload-type configuration. [RFC 8858 §3](https://www.rfc-editor.org/rfc/rfc8858#section-3) defines the mux-only attribute. |
| Datagram classification | [RFC 9443 §3](https://www.rfc-editor.org/rfc/rfc9443#section-3) updates RFC 7983's first-octet ranges. [RFC 5761 §4](https://www.rfc-editor.org/rfc/rfc5761#section-4) distinguishes RTP and RTCP. |
| Transport identity | [RFC 8445 §§2.5, 7](https://www.rfc-editor.org/rfc/rfc8445#section-2.5) defines ICE-Lite and connectivity checks. [RFC 8122 §5](https://www.rfc-editor.org/rfc/rfc8122#section-5) defines fingerprints and [RFC 8842 §§5.2–5.5](https://www.rfc-editor.org/rfc/rfc8842#section-5.2) defines DTLS association negotiation. |
| Header extensions | [RFC 8285 §§4, 6–7](https://www.rfc-editor.org/rfc/rfc8285#section-4) defines forms, IDs and directions. [RFC 6464 §§3–4](https://www.rfc-editor.org/rfc/rfc6464#section-3) defines the audio level and V bit. |
| Stream identity and simulcast | [RFC 8851 §§6, 10](https://www.rfc-editor.org/rfc/rfc8851#section-6) defines SDP RID restrictions and syntax. [RFC 8852 §3](https://www.rfc-editor.org/rfc/rfc8852#section-3) defines the wire identifiers. [RFC 8853 §5](https://www.rfc-editor.org/rfc/rfc8853#section-5) defines simulcast lists and their negotiation. |
| Glare | [W3C WebRTC 1.0 Recommendation §10.7](https://www.w3.org/TR/2025/REC-webrtc-20250313/#perfect-negotiation-example) illustrates the polite/impolite split. RTC-2 assigns the roles. |
| Video orientation | 3GPP TS 26.114, release 18, edition 18.6.0 §7.4.5 defines CVO. [Edition cited by JSEP](https://www.rfc-editor.org/rfc/rfc9429#ref-TS26.114) |
| Transport feedback and FEC | [draft-holmer-rmcat-transport-wide-cc-extensions-01 §§2–3](https://datatracker.ietf.org/doc/html/draft-holmer-rmcat-transport-wide-cc-extensions-01#section-2) and [draft-ietf-payload-flexible-fec-scheme-03 §4](https://datatracker.ietf.org/doc/html/draft-ietf-payload-flexible-fec-scheme-03#section-4) supply the formats selected by RTP-8 and RTP-14. |
| Reports, collisions and repair | [RFC 3550 §§6.4, 8.2](https://www.rfc-editor.org/rfc/rfc3550#section-6.4), [RFC 4588 §§4, 8](https://www.rfc-editor.org/rfc/rfc4588#section-4), [RFC 4585 §§4, 6](https://www.rfc-editor.org/rfc/rfc4585#section-6), [RFC 5104 §4.3.1](https://www.rfc-editor.org/rfc/rfc5104#section-4.3.1) and [RFC 5506 §§4–5](https://www.rfc-editor.org/rfc/rfc5506#section-4) govern SR/RR, RTX, NACK/PLI, FIR and reduced-size RTCP. |
| Payloads | [RFC 7587 §7.1](https://www.rfc-editor.org/rfc/rfc7587#section-7.1) defines Opus offer/answer. [RFC 2198 §3](https://www.rfc-editor.org/rfc/rfc2198#section-3) defines RED. [RFC 7741 §§4.2–4.3](https://www.rfc-editor.org/rfc/rfc7741#section-4.2), [RFC 9628 §4.2](https://www.rfc-editor.org/rfc/rfc9628#section-4.2), [RFC 6184 §§5, 8.1](https://www.rfc-editor.org/rfc/rfc6184#section-5) and [AV1 RTP 1.0.0 Appendix A.8](https://aomediacodec.github.io/av1-rtp-spec/#a8-dependency) define the video payload and dependency fields used for switching. |

[RTP-3, RTP-8 and RTP-14](rtp.md) own the extension URIs, transport-wide feedback
and `flexfec-03` wire profiles, including the libwebrtc extensions and 3GPP video orientation.
[DTLS and SRTP](dtls.md) own the handshake, export, protection and replay checks.
[TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement) owns key and counter lifetimes.
[NET-15 through NET-17](net.md#udp) own UDP authority and batch commitment.

The package is `hirsel.ai/webrtc_sfu@1`, published from the
[realtime repository](https://github.com/hirsel-lang/realtime/tree/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu).
A service binds it, and binds `hirsel.ai/turn@1` when it names TURN types. The service entry point is
`signal.serve_pool`.

## Session shape

A participant publishes and subscribes on one bundled transport. The public server is
ICE-Lite and DTLS passive. It never sends the first packet. Each media unit has one
bound UDP port. The participant's home unit supplies its sole host candidate and remains
its home throughout the session ([CONC-15](tasks.md#conc-15-units)). Adding a subscription reuses the handshake and 5-tuple.
RTC-8 binds signaling to room membership. RTC-10 defines home selection and pooling.
Rooms and routing state are ephemeral. The service needs no Store mount.

## RTC-1: SDP descriptions

```hirsel signatures webrtc_sfu/sdp
pub type Media: key = Audio | Video | Application
pub type Direction: key = SendRecv | SendOnly | RecvOnly | Inactive
pub type Setup: key = Active | Passive | ActPass
pub type Codec: key = Opus | Vp8 | Vp9 | H264 | Av1 | Rtx | Red | Ulpfec | Flexfec
pub type Ext: key = Mid | RidExtension | RepairedRid | AudioLevel | AbsSendTime | TransportCc | DependencyDescriptor | VideoLayersAllocation | PlayoutDelay | VideoOrientation | AbsCaptureTime
pub type Format { pt: u8, codec: Codec, clock: u32, channels: u8, fmtp: Bytes, apt: Option[u8], nack: bool, pli: bool, fir: bool, twcc: bool }
pub type Vad: key = VadOn | VadOff
pub type Extmap { id: u8, ext: Ext, dir: Option[Direction], vad: Option[Vad] }
pub type RidDir: key = RidSend | RidRecv
pub type Rid { id: Inline[u8, 16], len: u8, dir: RidDir, pts: List[u8], depend: List[u8], unresolved: List[Id], restrictions: Bytes }
pub type Stream { alternatives: List[u8], paused: List[bool] }
pub type Simulcast { send: List[Stream], recv: List[Stream] }
pub type Port: key = Rejected | BundleOnly | Port(u16)
pub type Section {
    media: Media,
    protocol: Bytes,
    fallback: Bytes,
    connection: Bytes,
    port: Port,
    mid: Inline[u8, 16],
    mid_len: u8,
    dir: Direction,
    formats: List[Format],
    extmaps: List[Extmap],
    mixed_extmaps: bool,
    rids: List[Rid],
    simulcast: Simulcast,
    ssrcs: List[u32],
    rtx_pairs: List[(u32, u32)],
    fec_pairs: List[(u32, u32)],
    msid: Bytes,
    rtcp_mux: bool,
    rtcp_rsize: bool
}
pub type Description {
    origin_session: u64,
    origin_version: u64,
    bundle: List[u8],
    ice_ufrag: Bytes,
    ice_pwd: Bytes,
    ice_lite: bool,
    ice_options: Bytes,
    mixed_extmaps: bool,
    fingerprint: Inline[u8, 32],
    setup: Setup,
    tls_id: Bytes,
    sections: List[Section],
    candidates: List[Bytes],
    end_of_candidates: bool
}
pub type SdpError = TooLarge | Malformed(u64) | NoBundle | NotBundled(u8) | NoRtcpMux(u8) | NoMid(u8) | NoFingerprint | WrongFingerprint | NoIceCredentials | ExtmapConflict(u8) | PayloadConflict(u8) | TooManySections | TooManyFormats(u8) | TooManyRids(u8) | BadRid(u8) | AnswerMismatch(u8) | AssociationChanged | Capacity(Capacity)

pub fn parse(text: Bytes, mut out: Description) -> Result[(), SdpError]
pub fn write(d: Description, mut out: Bytes) -> Result[u64, SdpError]
```

`parse` clears and refills the caller's `Description`. It accepts CRLF and bare LF.
Limits are inclusive. Excess text is `TooLarge`, excess sections `TooManySections`,
excess formats `TooManyFormats(i)` and excess RIDs across both directions `TooManyRids(i)`.
The [settings table](#settings) names each bound. The parser never truncates to fit.
A session narrows two of them (SPEC-RULE-1128). An offer or re-offer longer
than [`place.sfu.sdp_limit`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L13) is `TooLarge` before it is parsed, and a RID longer than
[`place.sfu.rid_limit`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L15) bytes is `BadRid(i)` before any negotiation.

The profile reads `v`, `o`, `s`, `t`, `c`, `m` and the following attributes.

| Fields | Profile |
| --- | --- |
| Transport | `group:BUNDLE`, `bundle-only`, `ice-ufrag`, `ice-pwd`, `ice-lite`, `ice-options`, `fingerprint`, `setup`, `tls-id`, `candidate`, `end-of-candidates`, `rtcp-mux`, `rtcp-rsize`. Session ICE credentials, fingerprint, setup and `tls-id` apply to sections lacking their own. `ice-lite` is session-level only. `tls-id` is retained as bytes. |
| Section and sources | `mid`, the four directions, `msid`, `ssrc` with `cname` or `msid`, `ssrc-group:FID` and `ssrc-group:FEC-FR` (media SSRC first). |
| Formats and streams | `rtpmap`, `fmtp`, `rtcp-fb`, `extmap`, `extmap-allow-mixed`, `rid`, `simulcast`. |

The parser requires tagged RTP to offer `rtcp-mux`. The profile uses multiplexed
RTP exclusively and does not negotiate the separate `rtcp-mux-only` attribute
of RFC 9143 §9.3.1 and RFC 8858 §3. Unknown attributes follow RFC 8866 §5.13. Unknown codec names and extension URIs are
skipped along with the corresponding payload type or ID. The recognized encodings are
`opus/48000/2`, `red/48000/2`, and `VP8`, `VP9`, `H264`, `AV1`, `rtx`, `ulpfec` and
`flexfec-03` at 90000 Hz. Encoding names compare ASCII case-insensitively.

`Ext` selects MID, RID and repaired RID, audio level, absolute send time, transport-wide
CC, the AV1 Dependency Descriptor, `video-layers-allocation00`, playout delay, video
orientation and absolute capture time. An extmap keeps its direction and, for audio
level, its optional `vad`. Absence has the RFC 6464 §4 default. Other extension
attributes are skipped. `extmap-allow-mixed` selects `Mixed`. Otherwise an agreed ID
above 14 selects `TwoOnly`, and the remaining case selects `OneOnly` (RTP-3).

Only SHA-256 fingerprints are accepted. Offering only other RFC 8122 hash functions
gives `NoFingerprint`. The server pins its peer through RTC-3.

### BUNDLE and stream validation

`Port` distinguishes `Rejected` (zero port without `bundle-only`), `BundleOnly`
(zero port with `bundle-only`) and `Port(n)`. A `BundleOnly` offer is live.
The server requires one BUNDLE group covering every live section.

| Check at parse | Failure or result |
| --- | --- |
| Group present and all live sections included | `NoBundle` or `NotBundled(i)` |
| Bundled section has a MID, and bundled RTP has the MID extension | `NoMid(i)` |
| First MID in the group identifies the tagged section | Its credentials, fingerprint, setup, `tls-id`, candidates and `rtcp-mux` supply the description transport. `NoRtcpMux(i)` for missing required mux. `BundleOnly` needs no separate transport attributes. |
| Bundled extension IDs and URIs give the same mapping across sections | `ExtmapConflict(id)` |
| Reused payload type agrees on media kind, codec, clock and channels | `PayloadConflict(pt)` |
| RTP payload type permits the RFC 5761 §4 mux split | `PayloadConflict(pt)` for types 64 through 95 |

For browser interoperability the receiver accepts section-local `fmtp`, RTX `apt` and
`rtcp-fb` on a repeated payload type. This relaxes RFC 9143 §9.1.1 and RFC 8859 §4.7.
RTC-3 requires another binding when payload type alone is ambiguous.

RID syntax follows RFC 8851 §10 up to the identifier width of `Rid.id`.
Parsing retains direction, `pt`, dependencies as RID indexes, and other restriction
bytes. It keeps both simulcast directions, stream order, alternatives and their
individual paused bits (RFC 8853 §5.1). An invalid identifier, unresolved or
wrong-direction simulcast reference, or RIDs without `a=simulcast` give `BadRid(i)`.
Only alphanumeric identifiers can be negotiated for use on RTP (RFC 8852 §3).

`write` appends the supported attributes in RFC 9429 §5.2 order with CRLF and
returns the byte count. Every description it accepts round-trips through `parse`.

## RTC-2: Offer and answer

```hirsel signatures webrtc_sfu/sdp
pub type Policy: shareable + cross { audio: List[Codec], video: List[Codec], exts: List[Ext], max_sections: u8, simulcast: bool }
pub type Negotiated {
    remote_ufrag: Bytes,
    remote_pwd: Bytes,
    remote_fingerprint: Inline[u8, 32],
    remote_setup: Setup,
    tls_id: Bytes,
    local: LocalEnd,
    mixed_extmaps: bool,
    sections: List[Agreed]
}
pub type Agreed {
    index: u8,
    mid: Inline[u8, 16],
    mid_len: u8,
    media: Media,
    recv: bool,
    send: bool,
    formats: List[Format],
    extmaps: List[Extmap],
    ext_form: ExtForm,
    rids: List[Rid],
    streams: List[Stream],
    rid_drops: RidDrops,
    local: Section,
    down_track: bool,
    remote_ssrcs: List[u32],
    remote_rtx: List[(u32, u32)]
}
pub type Signaling: key = Stable | HaveLocalOffer(u64) | HaveRemoteOffer(u64)

pub fn answer(policy: Policy, current: Option[Negotiated], remote: Description, local: LocalEnd, mut out: Description, mut agreed: Negotiated) -> Result[(), SdpError]
pub fn offer(policy: Policy, current: Negotiated, local: LocalEnd, adds: List[SendSection], mut out: Description) -> Result[(), SdpError]
pub fn accept_answer(current: Negotiated, sent: Description, remote: Description, mut agreed: Negotiated) -> Result[(), SdpError]
```

`LocalEnd` supplies the home unit's certificate fingerprint and host candidate, and a
fresh ICE ufrag, password and `tls-id` per session. A `SendSection` describes a down-track.

### Answering a participant

The answer preserves section count, order and MIDs. A rejected or `Application` section
is rejected. A live `BundleOnly` section uses the BUNDLE transport port in the answer.
The group lists only accepted MIDs, in offer order. The server receives on a
client-created `sendonly` or `sendrecv` section and sends on `recvonly` or a section it
created. It answers a client-created `sendrecv` section `recvonly`. A receive-only
first offer is valid. Its sending sections acquire down-tracks
on subscription. Admission to publish is governed by RTC-8.

| Offered item | What the server accepts |
| --- | --- |
| Section protocol | Only `UDP/TLS/RTP/SAVPF`. For any other protocol, answer that section with port zero and `a=inactive`. |
| Media format | The codecs selected by `Policy`, in offered order, with the offered PT, `fmtp` and feedback. H.264 requires `packetization-mode=1`. No surviving media format rejects the section. |
| RTX | The `apt` format must survive. |
| Audio RED | Policy must allow RED. Every block in `fmtp` must name the same kept primary PT. Keep that mapping. |
| FlexFEC | Only on a video `recvonly` offer with a kept media format and `Flexfec` in policy. The server sends FEC only. FlexFEC cannot supply the primary format. Legs without it use their negotiated repair. |
| Header extension | Policy must allow it. Keep the offered ID and answer with a complementary direction overlapping the section, per RFC 8285 §7. Repeat the audio-level `vad` value. MID is mandatory under RTC-1. |
| Dependency Descriptor | Requires mixed extmaps and AV1 as the first agreed media format on a receiving section, or among the agreed formats on a send-only section. The server uses the same filter for its own offers. |

The default audio policy includes Opus and RED. Default video includes FlexFEC.
The four RTP-3 video extensions follow the same ID and direction rule as other extmaps.

The server receives simulcast only. It declines every `recv` RID and sends no simulcast
`send` list. For the offer's `send` list, intersect each RID's PT restrictions with
the kept formats (an absent `pt` allows all). Keep only wire-representable RIDs with
a nonempty intersection and all dependencies retained. Answer `recv` with the
narrowed restrictions, preserving the other restriction bytes. Remove paused
alternatives and empty streams. The answer's receive list retains offer order. Each
remaining stream has one encoding index, regardless of which alternative supplies a
packet. With `Policy.simulcast` disabled or no surviving stream, use the unlabelled
encoding and omit both kinds of attribute. Count removals by reason.

Each kept section advertises the local ICE credentials, fingerprint, `tls-id` and
`setup:passive`. The tagged section carries the candidate and `end-of-candidates`.
Echo `rtcp-rsize` when offered, which permits reduced-size RTCP in RTC-3.

### Continuing a session

A participant re-offer must preserve the ordered prefix of section MIDs and media
kinds (`AnswerMismatch(i)` at the first mismatch). Its ICE ufrag and password,
fingerprint and `tls-id` must match, with `setup:active` or `actpass`. An association
change gives `AssociationChanged` and leaves the running session intact. ICE or DTLS
restart requires rejoin.

A server offer reuses existing sections in place. An ended down-track leaves an
inactive section available for its media kind, with its MID. A newly appended
down-track section sends toward the client, uses the next session MID (`s0`, `s1`, …)
and offers `rtcp-rsize`. It takes the publication's first matching format and its
matching RED mapping when allowed. RTC-4 governs SSRC signaling and repair pairs.
A section advertising another track's SSRCs, in the outstanding offer or current
agreement, needs a re-offer. A changed Opus `fmtp` on subscribe or rebind also needs
a re-offer, using the publication's parameters from its own receiving section and
the subscriber's PT, including across units.

A server offer uses `setup:actpass` and the current credentials, fingerprint,
`tls-id` and candidate. Only one can be outstanding. Further changes wait for its
answer. `accept_answer` checks section count, order, MID, kind, protocol, direction
and offered formats with their PTs (`AnswerMismatch(i)`). It checks the running
remote ICE credentials, fingerprint, `tls-id` and `setup:active` (`AssociationChanged`).
Opus parameters are directional under RFC 7587 §7.1. Future offers keep the offered
parameters, and incoming media uses the answer's parameters. `rtcp-rsize` remains
in force only if repeated. Validation is atomic across the agreement and signaling state.

On glare the server keeps its outstanding offer and sends `Glare(v)`. The client
rolls back and answers that offer first. A stale answer version gives `AnswerMismatch(0)`
without changing the agreement. RTC-8 specifies delivery, retries and rejoin.

[SDP offer and answer laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/sdp_wire_laws.hirsel)

## RTC-3: PeerSession

```hirsel signatures webrtc_sfu/peer
pub opaque type PeerSession
pub type OfferAnswer: shareable + cross { answer: Bytes, sends: List[(u8, sdp.Media, sdp.Id)], recvs: List[u8] }
pub type RoomId: key = RoomId(u64)
pub type Participant {
    gen: Gen,
    room: RoomId
}
pub type PeerLimits {
    sections: u8,
    down_tracks: u16,
    rtx_bytes: u64,
    pacer_packets: u32,
    start_bps: u64,
    dtls_transport: dtls.Transport,
    repair_profile: RepairProfile,
    rtp_profile: rtp.profile.Profile,
    session_profile: SessionProfile
}
pub type SessionProfile: key {
    rewrite_ranges: u32,
    rewrite_frames: u32,
    nack_pairs: u32,
    min_resend_ns: u64,
    report_ns: u64,
    queue_limit_ns: u64,
    probe_retry_ns: u64,
    probe_initial_ns: u64,
    probe_initial_retry_ns: u64,
    sdp_limit: u32,
    rid_limit: u8,
    min_bps: u64,
    max_bps: u64
}
pub type SessionBound: key = RewriteRanges | RewriteFrames | NackPairs | MinResendNs | ReportNs | QueueLimitNs | ProbeRetryNs | ProbeInitialNs | ProbeInitialRetryNs | SdpLimit | RidLimit | MinBps | MaxBps
pub fn read_session(input: Bytes, envelope: std.data.Limits) -> Result[SessionProfile, SessionSettingsError]
pub fn check_session(p: SessionProfile) -> Result[(), SessionBound]
pub type PeerError = Sdp(sdp.SdpError) | Fenced | Closed | Ice(stun_ice.IceError) | Dtls(dtls.DtlsError) | Srtp(srtp.SrtpError) | Rtp(rtp.header.WriteError) | Capacity(Capacity) | RepairConfig(RepairBound) | EstimatorConfig | SessionConfig(SessionBound) | IngressFailure
pub type Class: key = Stun | Dtls | Rtp | Rtcp | Drop
pub type Input = Nothing | Replied | Media(MediaIn) | Repair(MediaIn) | Control(ControlIn)
pub type Poll = Transmit | WakeAt(u64) | Idle
pub type Gen: key = Gen(id: u64, epoch: u64)
pub type Tag { src: Option[Gen], dst: Gen, room: RoomId }
pub type Outbox { data: Bytes, pkts: List[UdpTx], tags: List[Tag] }

pub fn classify(prefix: Bytes) -> Class
pub fn open(take local: sdp.LocalEnd, take cert: dtls.Identity, r: Random, base: Addr, limits: PeerLimits, take policy: Shared[sdp.Policy], agreed: sdp.Negotiated, participant: Participant) -> Result[PeerSession, PeerError]
pub fn receive(mut p: PeerSession, now: u64, from: Addr, mut slot: Bytes, mut out: Outbox) -> Result[Input, PeerError]
pub fn poll(mut p: PeerSession, now: u64, mut out: Outbox) -> Poll
pub fn renegotiated(mut p: PeerSession, agreed: sdp.Negotiated) -> Result[(), PeerError]
pub fn close(take p: PeerSession, notify: bool, mut out: Outbox)
```

A `PeerSession` consumes the caller's time, datagrams and output buffers without
network or clock access. RTP-9 starts at `PeerLimits.start_bps` within the bandwidth
bounds in the settings table. Each `UdpTx` names a span of `out.data` and has a
corresponding `out.tags` entry. Each tag carries its room and destination generation,
and media and repair also carry the publisher generation. This identity survives
pacing, cross-unit transfer and partial send, through every RTC-7 fence check.

### Datagram admission

`classify` uses at most two octets. Apply RFC 9443 §3, then RFC 5761 §4 to the
RTP/RTCP range. The media port admits only STUN, DTLS, RTP and RTCP. Drop and
count ZRTP, QUIC and TURN channels, including the range shared by TURN and QUIC.
An unknown or empty prefix, or a missing second octet for RTP/RTCP, gives `Drop`.
Classification gives no authority. Each reader drops and counts a short header
(STUN 20 bytes, DTLS 13, RTP 12, RTCP 8).

A STUN Binding request must match an admitted member's ufrag in `USERNAME` and pass
`MESSAGE-INTEGRITY` under that session's ICE password before it can select or move a path. Failure sends nothing and
leaves the selected path unchanged. DTLS, RTP and RTCP outside a selected 5-tuple
are dropped and counted. A session awaiting admission is parked on its home unit
and has no path or ufrag in this lookup. A refused admission releases its parked
session.

The DTLS 1.2 server pins the offered fingerprint with `expect`. Mismatch fails the
handshake as `Fingerprint`. The home unit shares a self-signed P-256 certificate
from `std.x509_build.self_signed_p256` across sessions. Each session has independent traffic keys. `Config.srtp` prefers
`AeadAes128Gcm`, `AeadAes256Gcm`, `Aes128CmHmacSha1_80` in that order.
DTLS-5 chooses the first of those that the client offers.
Drop and count media during the handshake. The peer takes the DTLS schedule once
and becomes ready when SRTP construction succeeds. If construction refuses, the
peer closes with the typed `Srtp` error and releases its keys. Afterward, `poll`
returns `Idle`, and `receive` returns the same error. The client must reconnect.

An SRTP packet refusal changes only drop counters. Statistics, loss tracking, NACK, TWCC,
history, rewriting, BWE, speaker scores and stream bindings require an authenticated
packet. If the isolated RTP decoder fails on an authenticated packet, `receive`
returns `IngressFailure`. A malformed RTP header counts as a drop and returns `Nothing`.
Bind RTP by RFC 9143 §9.2, among receiving sections only. A MID identifies
its section and can update a binding only at a newer authenticated extended index.
An unknown MID drops the packet. Without a MID use the bound SSRC, then a unique
receiving PT. Ambiguous or unknown PTs, including PTs outside the bound section,
drop and count. RID or repaired RID through `Agreed.streams`, or the RTX pairing,
selects the encoding. `Media` gives the section, encoding, header, level, layer
and a view of the payload in `slot`.

RTX needs authentication on its own SSRC, an agreed `apt` and a media stream
identified by FID or repaired RID. Extend its OSN against the media stream's
highest index. An unextendible or already received index drops and counts. Otherwise
`Repair` carries the media section, encoding, extended index and original payload
view. RTC-5 routes it as late media. Authenticated RTCP must pass `rtcp.check` in
the agreed mode before feedback is returned as `Control`.

`poll` covers DTLS retransmissions, ICE consent, RTCP reports, TWCC, NACK, pacing
and keyframe throttles. `WakeAt` gives the earliest deadline. Explicit `close` removes the
path, invalidates credentials and erases DTLS and SRTP state. Pacer and repair
entries are released. The sole permitted closing datagram is `close_notify` on
ordinary leave. RTC-7 governs revoke.

## RTC-4: Outbound SSRCs, sequence numbers and repair

### Sender identity

A down-track has a media SSRC and, for video with RTX, a paired RTX SSRC. Each is
fresh within the session and distinct from any SSRC the peer has already used.
TLS-8 and SRTP-3 govern sealer issuance and monotone packet indexes. Layer switches,
`Off` and rebind preserve the down-track's SSRCs, sealers and RTP-11 sequence and
timestamp continuity. A new DTLS session after rejoin has a new send epoch.

An authenticated remote packet or RTCP report using a local sender SSRC confirms
a collision (RFC 3550 §8.2). Send BYE, retire the colliding stream, and allocate
fresh media and RTX SSRCs if either member of the pair collided. Clear the prior
parameter sets and pending rebind. The new rewrite starts at a random sequence
number and timestamp. Reapply the target, request a keyframe and start the new
stream there. Re-offer the new SSRCs and FID. Retired SSRCs remain unavailable
throughout the session. RTC-8 governs a refused re-offer.

The join answer names no sender SSRC. Adding or resubscribing a down-track requires
a re-offer when its negotiated RTX or FlexFEC pairing is absent from the agreement.
Signal media and repair SSRCs and their `a=ssrc-group:FID` or `FEC-FR`. Without
either repair pairing the browser can take the media by MID. Unsubscribe alone
needs no re-offer. The next offer omits SSRCs for ended tracks. RTC-2 covers
replacement of a section that still announces another track's SSRCs.

### Late media and NACK

RTP-11 assigns indexes in source order. `Late(index, ts)` fills an existing gap
only by RTX. Send the low 16 bits of `index` as OSN, with its mapped timestamp
and marker, RTX PT, and the RTX stream's next sequence number and sealer. A leg
without negotiated RTX drops and counts the late packet. Audio has no RTX in this
profile. RTC-5 governs RED on its later packets.

Each video down-track's egress history maps an outbound extended index to the original
rewrite and the publisher's plaintext. It preserves the source generation, sequence
number, timestamp, marker, PT, MID, extension IDs and codec descriptor counters.
A subscriber NACK can be answered only with negotiated RTX, a current source
generation, a post-switch entry (RTP-7 `History.gate` at `Rewrite.switch_index`)
and plaintext still in the ingress ring. Send the recorded rewrite with the original
outbound sequence as OSN and a fresh transport sequence number. A NACK from a leg
without RTX is counted and unanswered. Audio keeps no egress history. Its NACKs feed
the leg's RED policy. RTP-6 governs keyframe requests for unrepaired loss.

At publish, the ingress ring reserves `floor(rtx_bytes / RING_SLOT)` slots. Oversize
packets are forwarded under the ordinary routing rules but cannot be kept for NACK.
A lookup that misses increments `ring_misses`.

### Reports and FlexFEC

Each down-track sends an SR with its media SSRC as sender, that SSRC's SRTCP sealer
and index, its own NTP-to-RTP mapping and its actual packet and octet counts. It leaves
the report blocks empty. Standalone RR, NACK, PLI, FIR and TWCC use a separate control
SSRC from the same generator. SRTCP indexes advance per sender SSRC (SRTP-3).

A down-track with negotiated `Flexfec` has a separate FEC SSRC and sealer, and a
sequence space with a random start. Send FEC only after the answer accepts its
advertised FEC-FR pair. A FEC collision retires and redraws the FEC SSRC, clears
the group and requires a re-offer. Repair packets have no retransmission history.
A NACK or report block for the FEC SSRC receives no answer.

## RTC-5: Router, rooms and fan-out

```hirsel signatures webrtc_sfu/router
pub opaque type Router
pub type PublicationId: key = PublicationId(u64)
pub type Target: key + codec = Off | Layer(encoding: u8, spatial: u8, temporal: u8)
pub type RoomLimits { participants: u16, ids: u16, publications: u16, down_tracks: u32, audio_forward: u8, pause_delay_ms: u32, pause: bool }
pub type Cause = Signaling | Lease | Term
pub type RouterError = NoRoom | NoParticipant | NoPublication | Fenced | Suspended | Exists | Limit(u32) | Unrepresentable | Peer(peer.PeerError) | Capacity(Capacity)

pub fn router(r: Random, clock: Clock) -> Router
pub fn open_room(mut r: Router, room: peer.RoomId, limits: RoomLimits) -> Result[(), RouterError]
pub fn close_room(mut r: Router, room: peer.RoomId, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn join(mut r: Router, take session: peer.PeerSession) -> Result[(), RouterError]
pub fn subscribe(mut r: Router, room: peer.RoomId, who: peer.Gen, p: PublicationId, section: u8, target: Target, now: u64, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn set_target(mut r: Router, room: peer.RoomId, who: peer.Gen, p: PublicationId, target: Target, now: u64, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn set_playout(mut r: Router, room: peer.RoomId, who: peer.Gen, p: PublicationId, delay: Option[peer.Delay]) -> Result[(), RouterError]
pub fn rebind(mut r: Router, room: peer.RoomId, who: peer.Gen, from: PublicationId, to: PublicationId, target: Target, now: u64, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn unsubscribe(mut r: Router, room: peer.RoomId, who: peer.Gen, p: PublicationId) -> Result[(), RouterError]
pub fn leave(mut r: Router, room: peer.RoomId, who: peer.Gen, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn revoke(mut r: Router, room: peer.RoomId, id: u64, epoch: u64, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn suspend(mut r: Router, room: peer.RoomId, cause: Cause, mut out: peer.Outbox) -> Result[(), RouterError]
pub fn resume(mut r: Router, room: peer.RoomId, cause: Cause, mut out: peer.Outbox) -> Result[(), RouterError]
```

```hirsel signatures webrtc_sfu/units
pub opaque type Unit
pub type Event = Fenced(peer.Participant) | Fault(room: peer.RoomId, error: router.RouterError) | Layers(room: peer.RoomId, publication: router.PublicationId, mask: u8) | Speakers(room: peer.RoomId, top: Inline[u64, 8], count: u8) | Offer(who: peer.Participant, version: u64, text: Bytes) | Shut(who: peer.Participant)
pub type Plane: key { inflight: u16, rooms: u32, media_take: u32 }
pub fn inboxes(addr: Addr, index: u16, units: u16, plane: Plane) -> Result[(Doors, Inbox[ControlMessage], Inbox[router.Carried]), router.RouterError]
pub fn unit(r: Random, clock: Clock, index: u16, doors: List[Doors], take control: Inbox[ControlMessage], take media: Inbox[router.Carried], out_bytes: u64, out_packets: u64, plane: Plane) -> Result[Unit, router.RouterError]
pub fn begin(mut u: Unit, now: u64, take c: router.Change) -> Result[(), router.RouterError]
pub fn finished(mut u: Unit, room: peer.RoomId) -> Option[Result[router.Answer, router.RouterError]]
pub fn call(mut u: Unit, clock: Clock, mut sock: UdpSocket, take c: router.Change) -> Result[router.Answer, router.RouterError] waits
pub fn turn(mut u: Unit, clock: Clock, mut sock: UdpSocket, until: u64) -> Result[Option[u64], router.RouterError] waits
pub fn take_events(mut u: Unit) -> List[Event]
```

A participant is `(room, id, epoch)`. The caller supplies `id` below `RoomLimits.ids`
and increases its epoch on readmission. RTC-8 maps a room peer to this identity.
Epoch ordering is meaningful only for the same room and participant ID. One receiving
section and its encodings form a publication. One down-track binds a subscriber's
sending section to its copy of a publication.

### Control and datagram delivery

Each media unit runs one router on its socket. The control unit is the unit running
the RTC-8 adapter. It submits changes with `units.call` or `begin` and `finished`. The affected session's home unit applies a
change first. Refusal stops it there. The control unit propagates success to the other
units. Completion requires all their acknowledgements.

An inbox post wakes the destination through a zero-length UDP doorbell. At most one is
sent per destination per turn, from a permitted sibling unit address. Other sources'
empty datagrams drop and count. A doorbell conveys no authority. The unit sends wakeups
before media with a separate deadline, retries the unsent suffix next turn and recovers
a lost wake at its receive poll deadline.

A turn takes control, cross-unit media and one UDP receive batch. Fences arriving
during the wait apply before routing any returned datagram. The unit routes media and
repair, polls due sessions and submits its batch. `Ok(k)` commits exactly the first
`k` datagrams. Before each send or retry, remove tags naming a fenced endpoint or a
suspended room's media or repair (RTC-7). The next receive deadline is the earlier of
the configured poll deadline and the earliest reported session deadline.
`units.take_events` supplies signaling and dynacast events to the adapter.

### Fan-out and repair

Steady-state routing allocates nothing per forwarded packet. The home unit decrypts
once. For each interested remote unit it posts one shared plaintext `Media` message
per packet regardless of subscriber count. The message carries the publisher
generation, speaking state, encoding rate and dropped set. Units count the messages
by kind (`UnitCounts`). Units without a down-track receive no copy. `UNITS_MAX`
bounds the fan-out set.

On each subscribing unit, pass packets of both the current and pending encoding to
RTP-11 `Rewrite.on_packet`. Its signed extended timestamp comes from RTP-2.
`Forward` and `Late` carry wire timestamps. Each leg writes its own SSRC, mapped
sequence and timestamp, PT for the agreed codec configuration, section MID, negotiated
extension IDs and translated picture ID or frame number. A down-track emits one
unlabelled stream. Publisher MID, RID, PT and transport sequence do not pass through.
Egress media is protected for the subscriber, including any rewritten descriptor.
RTC-6 governs the descriptor, marker and layer decision.

A publisher repair follows the same path as the original media arriving late. An RTX
repair puts the rewritten descriptor ahead of the remaining payload. For a remote
NACK, use the down-track's egress history on its own unit and the publication's ingress
ring on its home unit. `RepairAsk` identifies the publication, both generations and
ingress index. The home replies with shared plaintext only for an unfenced source.
The receiving unit checks both generations before sending.

Each subscriber has an RTP-10 pacer bounded by `pacer_packets`. Sections with TWCC
use it. Sections without TWCC send directly. The pacer treats audio as `Audio` even
in debt, video as `Video` and RTX as `Retransmit`. Each slot can hold `peer.SLOT`
payload bytes including any rewritten descriptor or RTX OSN. Payload and header
identity survive pacing. The final header takes the session's next TWCC number at
send, then the packet is sealed. The pace rate is the BWE target times `PACE_FACTOR`,
raised to drain the queue within `QUEUE_LIMIT_NS`.

All classes can use any free slot. The subscriber reserves admission for one audio
packet shared across all down-tracks. On a full slab with no audio queued, a fitting
audio packet displaces the oldest packet of the lowest queued class. FlexFEC shares
the video class. Oversize audio returns `Capacity` without displacement. Count one
`paced` drop for a displaced packet or a packet refused for lack of a slot.
The outbound index stays used and available for NACK through the history.

The pacer drains on enqueue and poll. Its next send contributes to `WakeAt`. A full
outbox drops and counts `capacity` and draining continues. End and collision cancel
queued track work. A retired SSRC cannot send. RTC-6 specifies `Probe` and `Pad`.

`rebind(who, from, to, target)` preserves the subscriber's section, SSRCs, sealers,
rewrite and history. The old publication forwards while the target awaits the new
publication's keyframe, requested at once. Keep the H.264 parameter sets and repair
rings of both sources available until the switch. If either publication ends, use the
survivor. Return `NoPublication` for an absent source down-track or destination
publication, `Exists` for a duplicate destination down-track, and
`Peer(Sdp(AnswerMismatch(section)))` for an incompatible codec.

### Redundant audio

On a publisher's negotiated RED PT, route the primary bytes and PT from
`red.primary`. Drop and count a malformed payload. Redundant blocks neither
repair the uplink nor pass through to subscribers. On each routing unit, Opus
retains up to RTP-13 `MAX_DISTANCE` earlier primaries, each bounded by `MAX_BLOCK`.
Other codecs keep none. A primary first becomes eligible for redundancy on a
later packet. Retention allocates nothing per forwarded packet.

- *Policy.* Each audio down-track keeps a `red.Policy`. Each RR block for the down-track's
  SSRC is one loss sample: the larger of its `fraction` and the leg's NACK rate since the
  previous block, `min(255, 256 · nacked / forwarded)`, where `nacked` counts the packets
  the leg's NACKs name (each FCI's PID and the set bits of its BLP) and `forwarded` the
  packets staged for it.
- *Egress.* A leg whose section agreed `Red` and whose policy is at distance `d > 0` is sent
  `red.write` of the primary with up to `d` past primaries, every block tagged the leg's own
  Opus payload type, in a packet on the leg's `Red` payload type. `since` is the leg's first
  packet from its current source (a change of source, or the first packet after the leg was
  held, starts it again), so no block crosses a switch whose timestamps the receiver cannot
  place. A write refused for room sends the primary alone. A leg that did not agree `Red`,
  or whose policy is `Off`, gets the primary alone on its Opus payload type, so a publisher's
  RED never reaches a leg that did not agree it.

### FlexFEC and RTCP

A leg with an accepted FEC pair uses its own loss reports for the media SSRC and
its session RTT to choose RTP-14 protection. Protect rewritten packets before
SRTP sealing. Classify all packets of a keyframe as `Key` from its first packet,
lowest-target frames as `Base` and other frames as unprotected `Upper`. Pace a
full group's repair as video directly after the packet that filled it. Use the
leg's FEC PT, FEC SSRC and sequence number, last protected timestamp, MID and
fresh transport number. The repair counts against that subscriber's estimate.

Subscriber RR, NACK and TWCC terminate at the router. Each session estimates its
own bandwidth and answers its own feedback (RTC-4). Only RTC-6 requests keyframes
upstream. Use RTP-11 `sr_timestamp` for SRs across a switch.

### Admission bounds

The caller sets `RoomLimits.participants` and `ids` per room, `publications` per
participant and `down_tracks` per subscriber. In a pool, admissions also consume
the session slots in RTC-10. The lower of the room's publication limit and
`session.sections` bounds publications per participant. The lower of the room's
down-track limit and `session.down_tracks` bounds down-tracks per subscriber.
Each publication has at most `ENCODINGS_MAX` encodings. `ids` must cover `participants`.
Admitting a new ID reserves a fence entry until `close_room`. Exceeding a bound
returns `Limit(bound)` atomically, including `Limit(ids)` when every fence entry
is reserved.

## RTC-6: Layers, dynacast and active speakers

### Layer targets and switch points

`Layer(e, s, t)` requests encoding `e` and all layers through spatial `s` and
temporal `t`. Temporal 255 requests all temporal layers. `Off` requests none.
The encoding is the position of the stream in `Agreed.streams`, including any
of that stream's alternative RIDs. An unlabelled encoding is zero. Layer IDs
come from the clear codec descriptor, or zero when the codec has no such ID.

Each down-track has an RTP-11 rewrite. Its source identifies the publication and
encoding. Its decode target index fits the 32-bit `needs` and `switches` masks,
or selection returns `Unrepresentable`. Newly observed layers cannot renumber
an active target.

- For VP8, the index is `min(t, 3)` (two-bit TID). A target includes every frame
  at or below its TID. A keyframe can switch any target. A layer-sync frame
  (`Y = 1`) can switch its own TID. Non-SVC H.264 uses index zero.
- For VP9, the index is `4 · s + t` for IDs through 3 in each dimension.
  A frame exceeding this profile has empty masks for every down-track. Count
  `unmapped` once, keep targets unchanged and leave no outbound sequence hole.
  A target includes a frame at or below both its coordinates. Keyframes switch
  any target. Within a spatial layer, a temporal up-switch from `T` can take
  the first higher-TID layer frame following a picture with `U = 1` and `TID ≤ T`.
  A spatial up-switch to `S` can take a picture whose layer frame at `S` has
  `P = 0`, including its same-picture lower layers. Either down-switch can take
  any picture start. Temporal eligibility depends on this leg's current TID.
- For AV1, each decode target corresponds to the highest spatial and highest
  temporal IDs among templates whose indication is present for that target.
  `media_bits.target_layers` exposes this pair. Select an exact match, otherwise
  the greatest pair at or below the request in both coordinates. Too many
  targets for the mask, duplicate pairs or a request without a single greatest
  eligible pair are unrepresentable. Count the refusal and keep the current
  target. Include a frame unless its indication is Not Present. Switch at
  `Switch` with an intact protecting chain, or a keyframe. Advance a chain
  only after forwarding its whole member frame with its predecessor intact.
  A zero chain difference starts a chain. A coded sequence starts fresh chains.
  Derive the map from the structure on its keyframe.
  Drop and count `unparsed` a structure-carrying repair or reordered packet
  older than the structure in force.

`Rewrite` sees both current and pending sources. A source change commits at the
first decodable frame start. Until then the old source forwards. The decision
holds for the whole frame. `Wait` with no current layer requests a keyframe.
`Off` takes effect immediately.

For VP8, a start needs `S = 1` and partition zero, and the first frame byte's
`P` bit identifies a keyframe. For VP9 use the descriptor (`B = 1`, `P = 0`,
SID zero or no `L`). H.264 uses IDR or SPS, the slice's `pic_parameter_set_id`
and the matching SPS and PPS. AV1 uses `N` with the Dependency Descriptor.
The descriptor or marker identifies frame boundaries. H.264's `after_end`
uses the newest index, timestamp and marker for that encoding, cleared on
restart. Before any packet of an encoding, a packet may start an access unit.
On another source, use only
the parameter sets it presents. The first packet forwarded from the new source
clears the prior source's sets.

### Encrypted payloads

Routing depends only on the following clear ranges in an encoded transform.

| Payload | Bytes the router may read |
| --- | --- |
| All | RTP header, extensions and padding |
| VP8 | Payload descriptor and, on the start packet, ten keyframe bytes or one interframe byte |
| VP9 | Payload descriptor including the scalability structure |
| H.264 | STAP-A/FU-A headers and sizes, entire SPS and PPS, slice NAL header through `pic_parameter_set_id` (three `ue(v)` with emulation prevention), other NAL headers |
| AV1 | Aggregation header, element lengths, OBU headers, extensions and sizes |
| RED and Opus | RFC 2198 block headers. RED bodies and Opus frames are opaque. |

### Subscriber headers and time

Use the leg's own negotiated IDs. Omit an unnegotiated extension or one that
does not fit, keeping the packet.

- The marker is set if the source set it or the packet ends a layer frame at
  the highest spatial ID of the leg's current target after the switch decision.
  Use VP9 `E` at the target SID, or AV1 last-packet-in-frame at the target's
  maximum spatial ID. Local and remote legs use the same rule.
- Every packet a leg sends with the marker carries the publication's current
  orientation: the latest byte received on a fresh packet of any of its encodings. This preserves rotation on receivers
  that take it from the last packet, even when the publisher sends orientation
  only on changes or keyframes. Repairs carry their original orientation.
- `set_playout` applies the requested fixed min/max delay to every media packet,
  in 10 ms wire units. `None` removes it. `min > max` or `max > 4095` gives
  `Limit(4095)`. Pass absolute capture time through with its original 8 or 16 bytes.
- Preserve the AV1 Dependency Descriptor, including its active-target mask,
  except for the leg's translated 16-bit `frame_number`. It starts at 1 on
  source change and is the same on every packet of a frame, including paced
  packets. Omit the descriptor for a missing ID, length above 255, or refused
  translation.

At a switch from A to B, keep the SSRC and sealer and advance the last outbound
index by one. When both SRs share a sender clock, project B's capture time
through A's RTP clock, subtract A's source-to-output offset, and clamp to at
least the previous output timestamp plus one. Use the resulting offset for B,
including all packets of the switch frame. Only SRs from the same publisher
qualify. Across publishers or without usable SRs, advance by elapsed arrival
time at the negotiated clock rate.

### Per-subscriber allocation

Allocate on target, estimate, rate or structure changes and on expiry, including
after unsubscribe, leave or revoke. Explicit `Off` stays off. Reserve audio
first. Audio admitted under RTC-5 is eligible at the next RTP-10 poll, including
the enqueue-time poll while video has pacing debt.

Start video legs off and visit them in ascending publication ID, one
upgrade per leg per round. Prefer higher encoding, then spatial ID, then
temporal ID, within both requested layer bounds. Skip dropped encodings if
a live step exists. With none available from off, use the lowest encoding.

For an AV1 descriptor structure, consider its active, uniquely mapped decode
targets. For VP9 use the spatial extent of the scalability structure and
the temporal extent of its picture group. Without a group, use observed TIDs
and keep the requested temporal filter at the highest observed TID. An unknown,
unrepresentable or stale structure costs a whole encoding step and preserves
the requested spatial and temporal IDs. A structure expires after
`SVC_STRUCTURE_WINDOWS` rate windows without fresh media confirming it.
After expiry, sublayer allocation needs a new structure declaration.

Each unit measures cumulative target rates over `RATE_NS` windows of the
current structure, starting on its declaration. Count advancing original
media through payload end. AV1 charges every target whose indication is
present. VP9 charges each target containing the packet's SID and TID. Use
the last closed window when it contains the target's own layer and is less
than one rate window old. A replacement structure starts new samples.

Otherwise split the planned encoding rate (or the measured encoding rate if
unplanned). A target's weight exponent is `SVC_SPATIAL_SHIFT × SID +
SVC_TEMPORAL_SHIFT × TID`. Divide the encoding rate by two to the power of
the difference between the structure's greatest exponent and the target's,
rounding up.

Charge the increase over the previous step. A cheaper decode target releases
up to the leg's budget reservation. Examine higher spatial targets even if a
lower spatial target at higher frame rate exceeds the budget. An unaffordable
whole-encoding step rules out higher whole-encoding steps in that round. With
`RoomLimits.pause` disabled, grant the first reachable step even if it
exhausts the budget. With pause enabled, leave the leg off when no first step
fits. End when a round grants nothing. The leg's effective target feeds the
codec switch rules above. Publisher demand remains the union of wanted encodings.

The home unit measures fresh media bytes through payload end, excluding
repairs, in `RATE_NS` windows aligned to the publication's first packet.
Convert the count to bits per second. A paused encoding retains its last
measured rate. Before its first sample it costs zero. On fresh packets, read
negotiated `video-layers-allocation00`. Ignore a nonempty allocation whose
stream index differs from the arrival encoding. Always accept an empty
allocation. An active stream's cumulative top-layer rate becomes its planned
rate (`stream_kbps`, RTP-3). Stopped streams retain their planned rate.
Reallocate on a changed planned rate.

An encoding enabled in the published mask is dropped when the newest allocation
marks it inactive, or other encodings sent while it missed
[`place.sfu.stream_stop_windows`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L54) closed rate windows (one window if never measured). A packet or active allocation ends
the drop. A router-paused encoding is distinct. Turning it on again clears its
drop until new evidence. Affected legs take the highest live encoding below,
otherwise the lowest live encoding above, keeping their spatial and temporal
targets. If none is live they stay. Reallocate on every affected unit at once
and request the new encoding's keyframe. Keep stopped encodings at or below the
requested target wanted so the publisher can resume them. Each cross-unit
`Media` supplies the dropped set and planned-or-measured rate.

### Probes and keyframe requests

A target's reach is its highest eligible target without a budget limit. If
any video leg is below reach, compute `needed` as all audio rates plus the
cumulative cost at reach for each video leg. The probe want adds the probe headroom to `needed`. Otherwise want is zero.
Poll requests a cluster through RTP-9 if want exceeds the estimate and a pad
track is available. A pad track is live video with TWCC and either RTX or a
media stream able to take RTP-11 `pad`. RTP-9 can refuse a cluster when one
is outstanding, loss is decreasing the estimate, or want is at or below target.

When the target has not risen since the last cluster, enforce
[`place.sfu.probe_retry_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L9) between starts. During
[`place.sfu.probe_initial_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L10) from the first cluster use
[`place.sfu.probe_initial_retry_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L11) instead. A rise
permits the next cluster immediately.

`PeerLimits.session_profile` carries these timers with the session's rewrite
widths, NACK list length, resend spacing, report interval and pacer queue
limit. `read_session` resolves it once from the Place's settings
(SPEC-RULE-1128). `peer.open` and the pool refuse
`SessionConfig(bound)` before any allocation when a value is zero, when
`nack_pairs` exceeds 288 or when the initial retry exceeds the retry. One
stream's NACK must fit the 1,200-byte feedback packet after an empty receiver
report (8 bytes), a 16-byte CNAME item (28) and its own header (12), which
leaves 288 four-byte pairs. `session_heap` prices the rewrite tables at the
profile's widths for every down-track, and one NACK list
(`peer_session_profile`, `pool_room_cost_is_exact`). The pacing factor stays
a build constant: the pacer takes it as a float and the profile carries
integers alone. The receive-history width (1,024) also stays a build
constant, because ingress takes the packet index modulo it.

The same profile carries the session's SDP and rate bounds. `sdp_limit` is
refused at zero and above `TEXT_LIMIT`, `rid_limit` at zero and above 16.
[`place.sfu.min_bps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L17) is refused at zero and above `max_bps`, and
[`place.sfu.max_bps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L18) above 352,547,473,663 bits/s, the greatest rate whose loss
decrease still fits the estimator's Q16 product. `PeerLimits.start_bps`
outside `[min_bps, max_bps]` is `SessionConfig(MinBps)` or
`SessionConfig(MaxBps)`. The estimator never clamps a start rate into range.

A session keeps the agreed description, each section's own copy and its MID
for its lifetime. `session_heap` reserves `SDP_RETAIN` (4) bytes for each
`sdp_limit` byte for them. Before it copies anything, `peer.open` and each
accepted re-offer sum the sequences the agreement would hold and refuse
`Capacity(requested, available)` when the sum exceeds that reservation
(`retained_sdp_is_priced`). Four is not a proven ceiling for every text under
the limit, because parsed records are wider than the attribute lines that
produce them. The check, and not the factor, is what keeps a session inside
its debit.

`read_repair` resolves [`place.sfu.repair_pps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L76), [`place.sfu.repair_history_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L81) and
[`place.sfu.repair_feedback_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L85) into `PeerLimits.repair_profile`. `repair_window`
refuses `RepairConfig(bound)` for a zero rate, a zero feedback interval or
one above the history, and a history that holds fewer than 4 or more than
32,768 packets. The BWE arrival history is one record per history packet, so
the estimator's four-record minimum is a refusal here and not a floor
(`peer_repair_profile`).
A subscriber paused by the budget can recover through probing.

Send padding on the first pad track. With RTX, use RFC 4588 padding-only RTP,
the next RTX sequence and the last media timestamp. Without RTX, use the sequence
and timestamp from RTP-11 `pad` and the most recent media PT. Count the media
padding packet in its SR with zero payload octets and omit it from history.
Each carries the section MID and a fresh session transport number. Register
`Probe(id, pad)` with `bwe.probe_sent(id, index)`. Media released at the cluster
rate also counts toward the cluster. A higher estimate feeds the next allocation.

Coalesce requests at the home per publication encoding (RTP-6). Subscriber PLI
or a loss reset selects `Loss`, requesting PLI. A switch, FIR or `Wait` selects
`Switch`, requesting FIR if `ccm fir` is agreed for that PT and PLI otherwise.
Send PLI only for agreed `nack pli`. Without the chosen feedback, count the wait
and await an independent frame. Throttle for the greater of
[`place.sfu.keyframe_min_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L10) and the publisher RTT.
An RTT change above the update threshold changes the interval while preserving
the outstanding request. Each FIR, including a repeat, takes the next command
sequence number. A keyframe received satisfies the outstanding request.

### Dynacast

Every encoding starts published. The wanted mask is the union over units of
encodings used by a leg's effective, current or pending layer and dropped
encodings at or below its requested target. A pending switch holds its old source
wanted. Explicit `Off` contributes nothing. A held audio leg keeps its mask bit.
A change in local demand replaces that unit's mask at the publisher's home.
Publish demand increases immediately. A decrease must persist for
[`place.sfu.pause_delay_ms`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/router_profile.hirsel#L4),
starting with the first empty-demand observation on `Wanted`, packet or poll.
Publish each change through `Event.Layers` to the publisher (RTC-8). Forward
no packet outside the published mask even if the publisher continues sending.

### Active speakers and audio forwarding

For each audio publication score the seven RFC 6464 level bits independently of
`V`. Compute `amp(l) = round(65536 · 10^(-l / 20))`. Durations use RTP ticks at
the publication clock rate. The first packet, and the first after silence expiry,
contribute no duration. A strictly newer timestamp contributes its step to
`observed`. Reordered packets change nothing. Missing level with audio payload
uses the fallback level, and an empty packet without a level uses 127 (silence).

When `level ≤ ACTIVE_LEVEL`, add the duration to `active` and keep its loudest
level. At `observed ≥ WINDOW_MS` the window closes. Compute the following with
signed integer arithmetic and all durations in the same units.

- If `active ≥ ACTIVE_MS`, `lin = floor(amp(loudest) · active / WINDOW_MS)`.
  Add `floor((lin − score) · smoothing weight)` to the score. Floor rounds
  toward negative infinity.
- Otherwise set the score to zero.
- In both cases start a fresh window with zero durations and loudest level 127.
- After `SILENT_NS` without a packet, reset the whole window and both scores.
- A publication is speaking when `score ≥ amp(ACTIVE_LEVEL)`. Compute its
  murmur by the same rules using `AUDIBLE_LEVEL`, the faintest nonzero Q16
  amplitude, in place of `ACTIVE_LEVEL`, with its own duration and loudest
  level. Only audio gate vacancies use the murmur.

`ACTIVE_LEVEL`, `AUDIBLE_LEVEL`, `WINDOW_MS`, `ACTIVE_MS` and `SILENT_NS` name
the pool's speaker profile, read once at pool open with its timing
(SPEC-RULE-1128) and set on every unit, because each unit compares posted
scores with the active level. The pool refuses a profile whose active level is
80 or more, whose audible level is below 80 or above 127, whose active time
exceeds its window, or whose window, active time, silence expiry or stop count
is zero. The fallback level 80 therefore always counts toward the murmur and
never toward the score (`pool_timing_refusals`, `speaker_profile_scores`). The
profile changes no reservation. The 400 ms notification grid, the 1 s rate
window and the ranking width of 8 stay build constants: units agree on the
grid and the rate window without exchanging them, and the ranking is an inline
array.

Rank speaking publications by descending score, then ascending participant ID and
publication ID. `Event.Speakers(room, top, count)` reports a changed top list on a
`TICK_NS` router-clock boundary following a score change. `top` holds up to its
declared width of entries. Each names the publication's participant. `count`
gives the populated length.

With `audio_forward = n > 0`, fill each subscriber's slots from its highest ranked
speakers, excluding itself. Fill vacancies from nonspeaking subscribed publications
with positive murmur, by descending murmur then ascending participant and publication
IDs. Hold the rest off. The Opus gate switches on the next packet without a keyframe.
Zero slots configured means unrestricted forwarding.

A negotiated outgoing audio-level extension keeps the seven level bits under the
subscriber's ID. With subscriber `vad=off`, write `V = 0`. With `vad` on, preserve
the publisher's `V` if its `vad` is on, otherwise use the publication's speaking
state for this packet. Remote units use the same state. An unnegotiated kind or
direction toward the subscriber carries no level. `Wanted`, `Layers` and `Score`
identify the publisher generation. Stale or fenced owners drop and count `stale`.
Score messages carry murmur so remote units apply the same gate. The state ends
with its publication or down-track.

## RTC-7: Revocation fence

`revoke(r, room, id, epoch)` stops both directions of forwarding involving this
identity at `epoch` or below, on every unit, before returning. Every admitted
ID has fence capacity (RTC-5). The room retains its highest revoked epoch per ID
through `close_room`. Repeated or older revokes cannot lower the fence. A rejoin
at or below it returns `Fenced`. A higher epoch starts with fresh ICE credentials,
DTLS association and SRTP schedule.

### Applying and acknowledging the fence

A unit applies the fence before routing at turn start and after the UDP receive
wait. The control unit wakes all units, including any with a subscription change
in flight. Each unit must establish the following together before acknowledgement.

- Close matching sessions without `close_notify`. Invalidate their 5-tuples, ICE
  credentials and DTLS/SRTP state. Their Binding requests receive no reply and
  their datagrams cannot reach routing.
- Cancel media, late and NACK RTX, and addressed RTCP whose source or destination
  generation is fenced. This includes the outbox, any uncommitted send suffix,
  paced packets and held repair requests and replies. A surviving down-track's
  paced entry is subject to the same check before sealing.
- Remove every affected publication's down-tracks and every subscription held
  by the participant. Close their rewrites (later packets drop) and clear ingress
  and egress repair histories under RTP-12.
- Drop fenced inter-unit `Media`, `RepairAsk` and `RepairReply`, including work
  posted before the revoke and taken after it. A writer has either handed a
  complete UDP datagram to the kernel or cancelled the uncommitted work.

`Ok(())` requires every unit's acknowledgement. Before every later send or retry,
both endpoints remain subject to the fence. Bytes handed to the kernel before
the fence may still arrive. After return `Event.Fenced` becomes the room's
`Fenced(peer, epoch)` acknowledgement (RTC-8). Completion depends on each unit
making progress through its current turn. A lost wake is bounded by the receive
poll deadline. No unit waits for another within its turn.

### Suspension and ordinary leave

`suspend(room, cause)` stops media and repair room-wide at the same fence points
and waits for all units. Cancel queued entries with a source. Source-less STUN,
DTLS and RTCP continue, including consent and receiver reports. The room tracks
`Signaling`, `Lease` and `Term` independently ([cascade CAS-5 and CAS-7](sfu_cascade.md)).
`resume(room, cause)` clears only that cause. Routing resumes only after all causes
clear. `join`, `subscribe` and `set_target` return `Suspended` while held.

Ordinary `leave` closes with `close_notify` and removes publications. It does
not drain already queued work. Withdrawal of authority requires `revoke`.

## RTC-8: Signaling through runner.room

The sans-IO adapter translates between router calls and events and the application's
typed `runner.room` messages. The service itself holds one `Join` membership per room.
The application's admission view grants each client `Join` or `Spoke`. The adapter
seats both alike.

```hirsel signatures webrtc_sfu/signal
pub type Request: key + codec + send = ForJoin | ForOffer(u64) | ForAnswer(u64) | ForSubscribe(u64) | ForTarget(u64) | ForUnsubscribe(u64) | ForPublish(u8) | OtherSignal
pub type Signal: codec + send =
    Offer(u64, Bytes)
    | Answer(u64, Bytes)
    | Candidate(Bytes)
    | EndOfCandidates
    | Glare(u64)
    | Subscribe(u64, router.Target)
    | Target(u64, router.Target)
    | Unsubscribe(u64)
    | Published(u64, u64, u8, u8)
    | Unpublished(u64)
    | Layers(u64, u8)
    | Speakers(List[u64], u8)
    | Fenced(u64, u64)
    | Refused(u32, Request)
    | Servers(String, Bytes, Bytes)
    | Subscribed(u64, u8, Bytes, u64, peer.BindingSource)
    | Unsubscribed(u64, peer.TrackStop)
    | Targeted(u64)
pub type PeerRights: key + send { publish: bool }
pub type PeerMember: key + send { peer: u32, caller: store.Caller, rights: PeerRights }
pub type PeerJoin: send { peer: u32, caller: store.Caller, roster: List[PeerMember] }
pub type Embed[M]: send { wrap: own[send] fn(take Signal) -> M, unwrap: own[send] fn(take M) -> Option[Signal], admit: own[send] fn(PeerJoin) -> PeerRights }
pub type Build: cross { who: peer.Participant, home: u16, peer: u32, version: u64, offer: Bytes, publish: bool, ice_ufrag: Bytes, ice_pwd: Bytes }

pub fn adapter[M: codec](room: peer.RoomId, limits: router.RoomLimits, take embed: Embed[M]) -> Adapter[M]
pub fn you[M](mut a: Adapter[M], peer: Option[u32])
pub fn room_in[S, M: codec](mut a: Adapter[M], take input: runner.room_client.RoomIn[S, M],
    mut out: Output[S, M])
pub fn step[S, M: codec](mut a: Adapter[M], mut l: Ledger[S, M], mut u: units.Unit, now: u64,
    mut out: Output[S, M]) -> Result[(), router.RouterError]
pub fn home_builds[S, M](mut a: Adapter[M], mut l: Ledger[S, M], mut out: Output[S, M]) -> List[
    Build]
pub fn built[S, M](mut a: Adapter[M], who: peer.Participant, take result: Result[peer.OfferAnswer,
    router.RouterError], mut out: Output[S, M])
pub fn peers[M](a: Adapter[M]) -> u64
pub fn rights[M](a: Adapter[M], number: u32) -> Option[PeerRights]
```

```hirsel signatures runner/room_client
pub type Incarnation: key + send = Incarnation(Inline[u8, 16])
pub type RoomIn[S, M]: send = Part(Incarnation, u64, runner.PartKind, bool) | PartEnd | Joined(u32, store.Caller) | State(u32, Option[S]) | Left(u32) | Message(u32, bool, M) | Gap(u32) | Dropped(u32) | Full(runner.RoomFullReason) | Lost
pub type RoomOut[S, M]: send = ToPeer(u32, M) | ToRoom(M) | Set(Option[S])
```

### Membership and authority

`Embed.wrap` and `unwrap` carry `Signal` within the application's message type.
`Embed.admit` receives the relay-stamped peer number, authenticated `store.Caller` and
the admitted roster with its callers and rights. It runs once per admission
`(incarnation, peer)`. Both offer and publication admission use the returned
`PeerRights`. Same-incarnation recovery preserves those rights for a continuing
seat. With `publish = false`, an offer with any non-rejected `sendonly` or
`sendrecv` audio or video section receives `Refused(12, ForOffer(version))`
before a build or ledger reservation.
The seat stays waiting and can offer receive-only sections.

The [Runner room protocol](../../core/programs/runner/RUNNER-SPEC.md) owns admission
identity, roster revision and relay permissions. A roster incarnation is a fresh
16-byte identity for the room lifetime, including after an empty interval. Peer
numbers are unique within it. Revision starts at one and counts admissions and
removals. `room_client.next` delivers a `Part(incarnation, revision, kind,
snapshot)` head, then `Joined`, `State`, `Message`, `Left` entries, then `PartEnd`. A gap
produces `Gap(count)` before the head. Session or membership end also produces `Lost`.
`Complete` starts a full roster image. `snapshot` means all members at the revision
have been delivered when the Part ends. `room_client.send` accepts one `RoomOut`.
The service itself is an [in-process member](../../core/programs/runner/RUNNER-SPEC.md#in-process-members)
of each room: it joins through the `RoomSeat` in its `Open` order with `room_local`,
which delivers the same Parts, and opens no session to its own Place.

In a local room each new admission gets the lowest free ID below `RoomLimits.ids`
and the next increasing room epoch. A cascaded room takes its canonical ID and
epoch from the serving home under [CAS-1](sfu_cascade.md#cas-1-topology-and-the-directory-contract).
A reused ID is above its fence. Signals identify peers
by their stamped room numbers. A sender cannot select another seat. The adapter
unicasts offer, answer, candidate, glare and layers. Only the receiving peer learns
its ICE password. `Published`, `Unpublished`, `Speakers` and `Fenced` are room
messages from the service. A `Join` or `Spoke` client signals the service with a
unicast. A `Spoke` client may also send to the room, which reaches only `Join`
members. A `Join` client's room send reaches every member, so it must unicast. A
`Watch` member has no peer number and sends nothing. The adapter never seats it, and
it receives the service's room messages only.

A `Spoke` client is told only `Join` members. It learns another client's peer number
from `Published`, `Speakers` and `Fenced`, and gets no Caller for it. An application
that shows publisher identity to `Spoke` clients carries it in its own message or in
the service's state. A room for many viewers gives the service's seats to
`RoomBounds.peers` and the viewers' to `RoomBounds.spokes`, so a waiting viewer never
holds the seat a reconnecting service needs.

### Joining, subscribing and replying

At admission, unicast `Servers(turn_uri, username, password)` to the peer before any offer
when the adapter mints TURN credentials for it. Without `Pool.relay`, the adapter
sends no `Servers` message and the home unit generates ICE credentials for the answer.
The adapter then unicasts `Published(peer, id, kind, encodings)` for every live publication.
Subsequent publications are announced to the room. Publication ID identifies a
single track even across repeated announcements.

Each offer fits in one room message. RTC-1's text limit is also `signal.OFFER_MAX`.
A room's adapter lowers its limit to the session's
[`place.sfu.sdp_limit`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L13) when the pool opens the room.
Refuse an oversized offer with `Refused(11, ForOffer(version))` before any build,
including on an occupied seat, where code 11 takes precedence over both `Glare`
and `Exists`.
A client may append receive sections during a live session. It adds the
transceiver, sends an offer at a higher client version and waits for
`Answer(version, sdp)` before subscribing on the new section. The home uses
the admission's SDP policy and session limits. Existing sections keep their
ordered MIDs, kinds and media contracts, including the publication's negotiated
formats, extension map and source pairs. New sending sections require the
admission's publish grant. The ICE/DTLS association stays in force under RTC-2.

An identical retry shares an in-flight build or live offer. The seat caches the
most recently accepted client version, its SHA-256 digest and the exact answer
bytes. Replaying that offer receives the cached answer. An older version,
different bytes at the same version or a second distinct client offer in flight
gets `Refused(Exists, ForOffer(version))`. An outstanding server proposal wins
glare under RTC-2. The client rolls back, answers `Glare(offered)`'s named
server offer and then retries its proposal. The home resolves collisions even
while its server offer is still traveling to the control unit.

`Subscribe` selects the first free send section of the publication's kind.
No available section gives `Limit`. A pending or active subscription to the same
publication gives `Exists`.

`Subscribe(publication, target)` succeeds with one private
`Subscribed(publication, section, mid, epoch, source)`. The mandatory source
record carries the outbound primary SSRC, the RTX SSRC when negotiated, and
the SFU's **local SDP origin version**. The version refers to the SDP carrying
this MID and binding. With an unsignaled primary the receiver demultiplexes by
MID and takes the primary SSRC from this answer. If the acknowledgment arrives
first, the receiver waits until it has installed the corresponding remote
description before using the binding. A reused MID takes the new source.

`Unsubscribe(publication)` succeeds with one private
`Unsubscribed(publication, stop)` after all units apply the removal. The
subscriber's home unit snapshots the primary, RTX and FlexFEC send streams
before ending the down-track and canceling paced packets. For each stream
present, the stop names the SSRC and the inclusive highest sealed SRTP packet
index, or no index if it sealed no RTP. The index is the rollover counter
times 65536 plus the 16-bit RTP sequence number. It covers payload, repair and
padding on that SSRC. A receiver compares the authenticated packet's extended
index on the matching SSRC. Queued and in-flight datagrams may arrive later
within the bound. A collision retires the earlier SSRCs before assigning the
replacement set. The SFU never reuses a retired SSRC in the session.

A request for an absent subscription receives only
`Refused(NoPublication, ForUnsubscribe(publication))`, including after
`Unpublished`. A successful `Target(publication, target)` receives one private
`Targeted(publication)`. Subscribe, target and unsubscribe failures identify
their operation and publication in `Refused`. ICE candidates and
`EndOfCandidates` are notifications. An SDP `Answer` replies to an offer.
Identical retries of an initial offer share the in-flight build.

For a refusal send `Refused(code, request)` to the stamped sender. `ForSubscribe`,
`ForTarget` and `ForUnsubscribe` carry the publication ID. `ForOffer` and `ForAnswer`
carry the version, `ForPublish` the offered section, and `ForJoin` identifies an
admission. Use `OtherSignal` for messages without a request identifier. Malformed
application messages fail the room codec check before the adapter.

| Code | Meaning |
| --- | --- |
| 0 | Client sent a server-only signal |
| 1 through 10 | `RouterError` in declaration order: `NoRoom`, `NoParticipant`, `NoPublication`, `Fenced`, `Suspended`, `Exists`, `Limit`, `Unrepresentable`, `Peer`, `Capacity` |
| 11 | Offer exceeds `OFFER_MAX` |
| 12 | Join-time rights deny publication |

### Renegotiation and departure

Collisions from one receive produce one re-offer. It names the current SSRCs of
every track the session sends, not only the changed ones, with their negotiated
pairings and the next origin version as the `Offer` version.
The home unit sends it through the control unit to the affected peer alone.
The control order returns the peer's answer to its home. A wrong version or
invalid SDP receives `Refused(code, ForAnswer(version))` and leaves the
server proposal available for a corrected answer. A valid answer installs
the agreement. An explicit `Refused(code, ForOffer(version))` abandons the
matching server proposal. Both refusals preserve the admission, prior agreement
and active media. The next local SDP origin version advances past any abandoned
proposal.

A home unable to construct a required offer raises `Shut`. An offer raised
during signaling loss also requires rejoin because the peer cannot receive it.
The adapter revokes the admission and emits `Fenced` after the fence. A full
media inbox may drop a server offer carry, leaving the offer outstanding.

`Left` or absence from a proven roster revokes that admission. The application
kicks by withdrawing the room grant. A seat being built admits and revokes when the build reports. In a local room,
send `Fenced(peer, epoch)` when RTC-7 completes, or immediately for a seat with
nothing to fence. In a cascaded room, report the original ticket at global
completion under [CAS-4](sfu_cascade.md#cas-4-the-cross-node-fence).

The publisher's departure, including rejoin after `Shut`, ends all its publications.
Emit `Unpublished(id)` once per publication. Free subscriber sections only with the
ordered revoke ahead of later subscriptions. `PeerLimits.down_tracks` bounds live
tracks. End the media, RTX and FlexFEC send streams and SRs on release. The session
SRTP stream bound is three per live down-track plus two. A later track may reuse
the section and slot. RTC-4 defines what the next offer signals.

`step` unicasts `Layers(publication, mask)` to the owner and sends
`Speakers(peers, count)` to the room, translating router IDs to seat peer numbers.

### Roster loss and recovery

On `Lost`, put `Suspend(Signaling)` ahead of waiting changes, discard any pending
resume and establish the RTC-7 suspension before processing further input. Until
resume, answer every message `Refused(Suspended, request)`. Other rooms continue.

Start from the pre-gap roster for exact membership diffs. A `Complete` Part starts
an empty scratch roster, so absence is meaningful. Treat a `Complete` Part or a
changed incarnation without a preceding `Lost` as loss first. Only the `PartEnd`
of a `snapshot` Part can establish continuity after all its entries are applied.

| Snapshot | Effect before `resume(Signaling)` |
| --- | --- |
| Same incarnation, revision behind the last applied revision | Discard the stale snapshot and remain suspended. |
| Same incarnation, current revision or later | Retain ID, epoch and rights for present pre-gap admissions. Revoke absent admissions and send `Fenced`. |
| Different incarnation, or entry without a Part head after loss | Continuity is unproved. Revoke every pre-gap admission. Each present peer needs a fresh admission and offer. |

Admit newly present identities. Complete all queued revokes on every unit before
resuming the room. [Roster identity law](../../core/programs/runner/runner_owner_laws.hirsel)

### Strict firewalls

The media unit listens only on UDP. A peer can reach it through the colocated TURN
relay using TCP or TLS on port 443.
The relay sends UDP to the unit, with the same ICE and DTLS checks. Signaling mints
the peer's TURN username and password beside its ICE credentials. The answer uses
those ICE credentials. The deployment supplies the TURN URLs. A revoke also reaches
the relay, outside the RTC-7 acknowledgement. [TURN-2, TURN-5 and TURN-7 through TURN-11](turn.md)
Passive ICE-TCP is outside the profile.

### Cascade partition reporting (not built)

When the home drops an edge under the [CAS-5 partition fence](sfu_cascade.md#cas-5-partitions-fail-closed),
the router emits `Event.Severed(room, node)` for that edge. The signaling adapter
reports the room name and the dropped edge's node ID to the application.

## RTC-9: Recording

`media_record` records the publications its virtual subscriber seats select.
The recorder has a unit home and follows the accepted control order through
`router.Observer`. It opens files for existing down-tracks on late attachment.
Home units supply subscribed plaintext and sender reports. The recorder sends
wanted masks and keyframe requests. It holds no peer transport keys or session
and sends no RTP.

Retarget discards buffered media for the old target. Unsubscribe finishes and
closes the file. Before acknowledging a revoke, discard affected buffered frames
and close affected files. Fenced or suspended media and sender reports cannot
enter the recording, including messages taken after the fence. After `revoke`
returns no frame from the fenced admission lands in a file. The first suspension
cause drops the room's buffered frames and recording waits until every cause clears.

Each encoding's jitter buffer places frames on the common sender-report timeline,
with zero at the recording's first frame and increasing file timestamps. A video
gap requests a coalesced upstream keyframe for `Loss` and drops non-key frames
until recovery. Each down-track produces one file without transcoding. Use Ogg
for Opus, WebM for VP8, VP9 and AV1, and fragmented MP4 (`avc3`) for H.264.
[Recording package and file checks](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/media_record/README.md)

## RTC-10: Pooled rooms

One pool serves all rooms on a fixed set of session-eligible units and UDP ports.
The application submits orders and reads reports through `signal.serve_pool`.
A single-room service uses the same entry point with one `Open` order.

```hirsel signatures webrtc_sfu/signal
// module signal
pub type PoolLimits {
    units: u16,
    unit_bytes: u64,
    rooms: u32,
    sessions: u32,
    funding: Funding,
    media_take: u32,
    room_pps: u32,
    open_pps: Option[u32]
}
pub type RoomName: key = RoomName(Inline[u8, 32])
pub type RoomSeat: send {
    handle: runner.RoomHandle,
    key: Bytes,
    arg: Bytes
}
pub type PoolOrder[M]: send =
    Open(name: RoomName, seat: RoomSeat, limits: router.RoomLimits, embed: Embed[M])
    | Close(name: RoomName, returned: Sender[Option[runner.RoomHandle]])
    | AttachBridge(name: RoomName, max_frame_bytes: u64)
    | DetachBridge(name: RoomName)
pub type PoolReport: send = Opened(name: RoomName, room: peer.RoomId) | Refused(name: RoomName, why: PoolRefusal) | Occupied(name: RoomName, room: peer.RoomId) | Empty(name: RoomName, room: peer.RoomId, idle_ns: u64) | Closed(name: RoomName, room: peer.RoomId, why: CloseWhy) | BridgeAttached(name: RoomName, room: peer.RoomId) | BridgeDetached(name: RoomName, room: peer.RoomId) | BridgeRefused(name: RoomName, why: PoolRefusal)
pub type PoolRefusal: send = Rooms | Bytes(unit: u16, need: u64, free: u64) | Exists | Limits(router.RouterError)
pub type CloseWhy: send = Asked | Fault(router.RouterError)
```

```hirsel signatures webrtc_sfu/signal
// module signal
pub type Pool[S, M] {
    tasks: Tasks,
    net: Net,
    clock: Clock,
    random: Random,
    endpoints: List[Endpoint],
    policy: sdp.Policy,
    session: peer.PeerLimits,
    limits: PoolLimits,
    timing: ServiceTiming,
    queues: units.MediaQueues,
    orders: Receiver[PoolOrder[M]],
    reports: Sender[PoolReport],
    until: u64,
    relay: Option[RelayLink],
    bridge: Option[bridge.BridgeLink],
    cascade: Option[cascade.CascadeLink]
}

pub type ServiceTiming: key {
    udp: units.Timing,
    active_tick_ns: u64,
    rejoin_initial_ns: u64,
    rejoin_max_ns: u64,
    empty_idle_ns: u64,
    speaker: router.SpeakerProfile,
    keyframe_min_ns: u64
}

pub fn read_timing(input: Bytes, envelope: std.data.Limits) -> Result[ServiceTiming, TimingReadError]
pub fn serve_pool[S: codec + send, M: codec + send](take p: Pool[S, M]) -> Result[(),
    ServeError] waits
pub type RoomCost {
    replicated: u64,
    per_session: u64,
    per_remote: u64,
    control: u64,
    bridge: u64,
    cascade: u64
}
pub fn room_cost[S, M](limits: router.RoomLimits, session: peer.PeerLimits,
    client: ClientReservation[S, M]) -> RoomCost
```

The application chooses an opaque 32-byte `RoomName`. Each open room has one
adapter and room membership on the control unit (unit 0). `relay` supplies TURN
credentials.

### Accepted changes and room identity

The router owns admission and routing policy. Unit 0 orders changes by sequence
within each room. A virtual unit applies only accepted changes, including the
publication shape returned by its home. `router.Observer` exposes its subscriptions
with subscriber generation and target, publication owner generation, home and shape,
and each room's fence, suspension causes and lease. Revoke, leave and close remove
matching down-tracks. A late attachment sees the projection through the latest
accepted sequence, then subsequent changes. Stale orders on a live room are
refused. An absent room is fenced.

```hirsel signatures webrtc_sfu/router
// module router
pub opaque type Observer
pub fn new_observer(home: u16) -> Observer
pub fn observer_sequence(o: Observer, room: peer.RoomId) -> Option[u64]
pub fn observer_apply(mut o: Observer, room: peer.RoomId, seq: u64, c: Change) -> Result[Answer, RouterError]
pub fn observer_downs(o: Observer, room: peer.RoomId) -> List[DownInfo]
pub fn observer_publication(o: Observer, room: peer.RoomId, p: PublicationId) -> Option[PublicationInfo]
pub fn observer_fenced(o: Observer, room: peer.RoomId, who: peer.Gen) -> bool
pub fn observer_routing_allowed(o: Observer, room: peer.RoomId, now: BootNs) -> bool
```

In the serving pool, the optional bridge door follows the session-eligible doors.
`UNITS_MAX` includes the control unit and the bridge door when configured. At
least one session-eligible unit is required. Only eligible units can home a
session. Unit 0 validates virtual subscriptions and remote publications
(`Change.PublishRemote`, `Origin.Remote(via)`) before accepting them. Virtual units
acknowledge at their own fence points. Their control inbox, media inbox and doorbell
carry ordered control and `router.Carried` media, layers, keyframes and sender reports.
They send `Carry.Wanted`, `Carry.Demand`, `Carry.Key`, `Carry.RemoteMedia` and `Carry.Sender`.

`Opened` reports a pool-wide, strictly increasing `RoomId`. Reopening the same name
gets a fresh ID. Cross-unit messages, tags, fence checks and path lookups identify
the room. Old queued datagrams or replies for closed rooms drop and count `stale`,
even if new admissions reuse the participant numbers. `Offer` and `Shut` identify
the `Participant` with its room. `Layers` identifies the publication's room.
Unit 0 dispatches events to the matching adapter. `PublicationId` is pool-wide.

### Attachments and occupancy

With `Pool.bridge` the bridge task and doors start with the pool. `AttachBridge`
reserves attachment bytes on the virtual unit and admits one virtual subscriber
against participant and ID limits. Install at the live room's latest sequence and
subscribe through the control order to the base encodings of existing and future
publications. The bridge offers only installed down-tracks. Duplicate attachment
gives `Exists`, and an excessive frame limit gives `Limit`. Installation failure
removes the seat and refunds the reservation. Detach waits for the bridge socket
fence, removes the seat and refunds attachment bytes. Close waits for the room
fence and refunds attachment and projection. Replies identify the room incarnation
and request serial. [MoQ bridge](moq.md)

If `Pool.cascade` is set, `serve_pool` returns `ServeError.CascadeUnavailable`
before it starts a cascade task, creates a door or charges the ledger.

On revoke, the cascade adapter applies the local fence, discards staged output
and queued room datagrams, and purges repair history for the fenced admission
before acknowledging the order. Revoke can fence an absent ID below
`RoomLimits.ids`. With leases enabled, each routing unit blocks room media in
`AwaitingLease`. `SetLease` installs the lease state and purges ineligible outbox entries. [Cascade fence and lease rules](sfu_cascade.md#cas-4-the-cross-node-fence)

Count non-service seats only (`room_peers` excludes the service's own `you` and
`former` numbers). Emit `Empty(name, room, idle_ns)` once after continuous
emptiness for `ServiceTiming.empty_idle_ns` (`signal.empty_idle` on sans-IO
`Rooms`). Emit `Occupied` for the first peer after open or a reported `Empty`.
A join inside the grace period cancels the timer without a redundant transition.
Pause transitions on signaling loss until the recovery snapshot proves occupancy.
The application reclaims the room by sending `Close(name, returned)` with a fresh
one-slot reply channel. The fence and Runner leave complete before the channel
returns the room handle. It returns `None` if the room is absent, a close is
pending, the client failed, or the pool stopped before the fence.

### Sizing and admission

Each open room debits its [client task grant](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L8),
including the MEM-24 task overhead. Its [output width](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L9)
funds both typed channels and one sequence of output slots. The adapter counts and
drops a message before appending it to a full buffer. Taking the output transfers
the sequence to its consumer.

Pool startup resolves the [inflight window](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L7)
and four CONC-17 content rooms. A worker reserves two connections with 64 inline
slots each, using the [roster](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L3)
and [build](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L4) byte allowances.
Unit zero reserves 64 [hello](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L5)
slots, 1,024 [finished](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_funding.hirsel#L6)
slots and the ready channel. Each connection costs 64 bytes plus slot count
times item size plus content allowance. Build content must fit one maximum
offer and its ICE credentials. Finished content must fit one maximum answer
and both section lists. Before binding a socket, the pool checks each unit's
control slot count, connection bounds and complete fixed byte price.

`room_cost(limits, session, client)` prices reservations from the allocation bounds.
`unit_bytes` is the grant per session-eligible unit. The ledger deducts fixed
cost before admitting rooms. An insufficient fixed grant refuses startup with
`Router(Capacity(..))`. The optional bridge unit deducts its sockets, inboxes, work
buffers and configured transport budget from its grant.

| RoomCost term | Reservation |
| --- | --- |
| `replicated` | Per eligible unit, room records and the room's share of fence IDs, roster, publication rows and wanted masks. Rows already reserved pool-wide are charged there. The additional room charge includes the fence table, top speakers, encodings and space for one RED ring per publication. Each eligible unit allocates the ring when it adds an Opus publication, before any subscription. |
| `per_session` | Home unit's `PeerSession` and DTLS handshake budget, publication ingress RTX rings, and down-track rewrites, histories, pacer and FEC groups. `member_bytes` prices the ingress RTX rings beyond pool rows. |
| `per_remote` | Per remote subscription, headroom on the subscriber's unit for shared plaintext up to its pacer bound. The originating unit retains the charge for a shared buffer until its final reference drops. |
| `control` | Adapter, room membership and client task grant, channels and pending builds within the room bounds. |
| `bridge` | Optional attached bridge's layer records, bounded RTP jitter windows, frame budget and depacketization scratch. |
| `cascade` | `signal.room_cost_cascade` prices the adapter's per-room, per-link state under [CAS-6](sfu_cascade.md#cas-6-memory-and-bounds). `reserve_cascade` and `release_cascade` charge and refund that amount on the cascade virtual unit. |

The ordinary `signal.room_cost` returns zero for the optional attachments.

`units.fixed_bytes` includes control and media inbox budgets, outbox, receive,
batch and slot buffers, socket slots and `router.pool_bytes`. `signal.serve_bytes`
adds worker roster and build inboxes, and the control unit's hello/finished inboxes
and ready channel. `MediaQueues` sizes packet and byte limits and the socket capture
envelope. Provision at least one receive batch per homed session. Charge NET-16
slot metadata in addition to admitted datagram width, and typed inline slots for
control messages. Shared Opus parameters stay charged to their allocating unit.

The pool reserves up to `rooms` rooms and `units × sessions` seats, subject to the
room's `u16` participant field. Each eligible unit has room for `sessions` members,
parked sessions and path rows. RTC-5 bounds publications and down-tracks per seat.
The DTLS transport sets MTU, timers, message width and
ahead window. Check MTU and message width against the unit grant before binding.
Repair packet rate and retention size the RTP history and TWCC log. Feedback
interval sizes the codec counters. The service sizes the ingress RTX ring from
the same packet count (RTC-4).

The session price includes the retained agreement and MIDs at `SDP_RETAIN`
bytes per `sdp_limit` byte. Input- or application-sized costs outside
`room_cost` include ICE credentials, outgoing DTLS flights, SRTP state and an outstanding
offer's text. They also include the RoomSeat, Embed, membership, variable message contents,
per-seat sends and subscriptions, adapter jobs, answers, former and
revoke queues, ledger held/room lists, served rooms and transient subscription
scratch. Each session remembers every SSRC it draws.

Unit 0 serializes reservations before posting allocating work. `Open` needs a
room slot and enough free bytes on every eligible unit for its room share plus
one participant. The room share is `replicated`, plus `control` on unit 0.
When a bridge is configured, its unit must also fit the room's observer
projection. `Open` reserves only the room shares and that projection. Failure
gives `Refused(Rooms)` or `Refused(Bytes(unit, need, free))` without a partial
allocation. Reserve a join when queuing its
`Build`. Refund on failure or discard. A remote subscription reserves its own
term. Concurrent requests cannot both consume the same free bytes. Admission
never evicts an existing reservation.

After open, the eligible unit with the most free bytes, lowest index on ties,
is the room's primary. Home a participant there while it has `per_session` bytes
and a free session slot. Otherwise choose the eligible unit with the most free
bytes that fits, using the same tie-break. Without one, return `Limit(sessions)`
and signal the refusal under RTC-8. Each home advertises its own bound port.

### Control scheduling

Each room's changes take effect in order on every unit. Orders and acknowledgements
identify `(room, seq)`. Different rooms may proceed independently. Ordinarily one
change per room and at most `inflight` changes pool-wide can be outstanding.

A room client's blocking join, rejoin, send or close leaves other rooms' control
turns free. Unit 0 serves only ready rooms. Admit them round-robin starting after
the room served first last turn, up to `inflight`. A backlog cannot take a second
slot while another ready room waits for one. The room schedule has no
setting. Round-robin from the room after the last one served is what makes
the one-slot guarantee hold, and `inflight` already sets its width. A weight
or an order would be a second fairness rule to prove and nothing reserves
memory by it.

Each worker's control inbox holds at least `inflight + rooms` messages. Unit 0
holds at least `(units − 1) × (inflight + 2 × rooms)` for acknowledgements and
room faults. Charge these at pool start. A full inbox leaves the change pending
in room order for retry on the next turn. Its fence waits. Pending revoke,
suspend and close take precedence in their own room and have a reserved slot
per room beyond the ordinary window. Only the room's own in-flight change
can delay its fence.

### Isolation

A room exceeding its reservation or limits is refused. Another room retains its
admitted memory. A signaling loss suspends only its room. Each room has its own
membership and rejoin backoff.

| Failure scope | Result |
| --- | --- |
| Peer input | In `router.deliver`, a `Peer` error or `NoParticipant` for a departed row drops the datagram. In `router.accept`, a `Peer` error drops the media message. A server unable to construct a required offer raises `Shut`. Invalid peer SDP receives the correlated RTC-8 refusal and preserves the admission. |
| Room | Other errors receiving or keeping a session row (including routing, allocation, restarted stream and row capacity), or accepting a taken or held media message, fault the room. The unit holds media from that turn under its own cause. Each unit reports the fault once, retrying with its acknowledgements if unit 0's inbox is full. Close through the room fence and report `Closed(name, room, Fault(e))`. |
| Pool | A socket or spawn failure, or lack of capacity for the unit's own receive slot, ends the pool. Full control inboxes retry. |

`Close(room)` applies at each unit's fence point. Remove live and parked sessions,
down-tracks and room rows. An absent room makes every tag ineligible for send, including queued
messages and partial-send suffixes. Discard queued builds and refund them. A
revoke or suspend in flight at a room fault completes successfully once the
close fence holds.

Each publisher session can deliver up to `room_pps` media datagrams per second,
with the burst depth in the settings table. Only authenticated SRTP media debits
that session. Over-budget authenticated packets drop before routing and count
`over_rate` per room. STUN, DTLS and RTCP do not spend a publisher's media budget.
The publication's fan-out scales that permitted input by its subscriber count.
Before authentication, `open_pps`, when set, limits SRTP opens per eligible unit,
shared across rooms. Excess packets drop before decryption and count `over_open`.

Take up to `media_take` messages per unit turn, sharing each round among ready
room queues. Leftovers precede new messages. Unit inbox or room queue overflow
drops and increments `full`. Before authentication all rooms on a unit share
NET-16 receive slots. Traffic to one port can slow every room homed there.
Unknown STUN ufrags receive nothing. Unknown 5-tuples allocate no DTLS state.
The TURN relay and host firewall own per-source limits.

Each fence point follows at most one UDP receive batch of `slots` datagrams,
`media_take` media messages and the control work of at most `inflight + rooms`
calls subject to RTC-5 admission bounds. The idle receive wait is bounded by
`idle_poll_ns`. RTC-7 defines what fence completion guarantees.

## Settings

Pass `signal.read_timing`'s result as `Pool.timing`. The pool checks the
effective intervals before opening sockets or starting units. An invalid
interval returns `Timers` with the failed range or relation.

Service and constructor settings name their fields. Uppercase names identify
package bounds. Other rows identify the policy quantity used in the rule.

| Setting or bound | Default or profile value |
| --- | --- |
| SDP `TEXT_LIMIT` (`signal.OFFER_MAX`), [`place.sfu.sdp_limit`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L13) | 32,000 bytes, within one Runner `MESSAGE_MAX` message. The setting lowers a room's offer limit and sizes the retained agreement. |
| SDP `SECTION_LIMIT`, `FORMAT_LIMIT`, `RID_LIMIT`, [`place.sfu.rid_limit`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L15) | 64 sections, 32 formats per section, 4 RIDs per section across both directions, 16 bytes per RID |
| `PeerLimits.start_bps`, [`place.sfu.min_bps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L17), [`max_bps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L18) | Service start 300 kbps, lower bound 30 kbps, upper bound 20 Mbps |
| `RoomLimits.participants`, `publications`, `down_tracks` | The service requires participant and down-track limits at launch and sets 8 publications per participant. |
| `router.ENCODINGS_MAX`, `router.UNITS_MAX` | 4 encodings per publication, 64 doors total |
| Ingress `RING_SLOT`, egress `peer.SLOT` | 1,500 bytes each |
| `PACE_FACTOR`, [`place.sfu.queue_limit_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L8) | 2.5 times the estimate, 2 s drain target |
| [`place.sfu.rewrite_ranges`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L3), [`rewrite_frames`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L4), [`nack_pairs`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L5) | 64 ranges and 64 frames per down-track, 16 pairs per feedback |
| [`place.sfu.min_resend_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L6), [`report_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L7) | 10 ms between resends of one packet, reports every 1 s |
| `RoomLimits.pause`, `pause_delay_ms`: [`place.sfu.pause`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/router_profile.hirsel#L3), [`pause_delay_ms`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/router_profile.hirsel#L4) | Off, 5,000 ms |
| Probe headroom | One quarter of `needed`, rounded down |
| [`place.sfu.probe_retry_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L9), [`probe_initial_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L10), [`probe_initial_retry_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_profile.hirsel#L11) | 5 s between clusters, 5 s initial window, 1 s initial spacing |
| [`place.sfu.keyframe_min_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L10), RTT update threshold | 100 ms, change greater than one quarter |
| `SVC_STRUCTURE_WINDOWS` | 2 rate windows |
| `SVC_SPATIAL_SHIFT`, `SVC_TEMPORAL_SHIFT` | 2, 1 |
| `RATE_NS`, [`place.sfu.stream_stop_windows`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L54) | 1 s, 2 missed windows for a measured stream |
| `ACTIVE_LEVEL`, `ACTIVE_MS`, `WINDOW_MS`: [`place.sfu.speaker_active_level`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L38), [`speaker_active_ms`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L47), [`speaker_window_ms`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L44) | Level 35, 160 ms active, 400 ms observed |
| `SILENT_NS`: [`place.sfu.speaker_silent_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L50); `TICK_NS` | 800 ms silence expiry, 400 ms speaker notification grid |
| Score smoothing weight, missing audio level | Two thirds, level 80 |
| `AUDIBLE_LEVEL`: [`place.sfu.speaker_audible_level`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L41) | Level 102, the greatest level with nonzero Q16 amplitude |
| [`place.sfu.idle_poll`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L21), [`place.sfu.active_tick`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L27) | Unit recovery poll and active pool tick |
| [`place.sfu.media_send`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L23), [`place.sfu.control_send`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L25) | Send timeouts |
| [`place.sfu.rejoin_min`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L29), [`place.sfu.rejoin_max`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L31) | Rejoin backoff |
| [`place.sfu.empty_idle`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/signal_timing.hirsel#L34) | Empty room reporting interval |
| `RepairProfile`: [`place.sfu.repair_pps`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L76), [`repair_history_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L81), [`repair_feedback_ns`](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/peer_repair.hirsel#L85) | 1,024 packets/s, 1 s retention, 50 ms feedback |
| Publisher ingress burst depth | One second of `room_pps` |

## Law sources

- [Room and pool laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_laws.hirsel)
- [Pool admission laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_admission_laws.hirsel)
- [Pool limits and costs](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_cost_laws.hirsel)
- [Pool fault laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_fault_laws.hirsel)
- [Pool authentication-rate laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_rate_laws.hirsel)
- [Pool signaling laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/pool_signal_laws.hirsel)

- [Nightly pool scenario](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/nightly/run.py)

- [WebRTC law declarations](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/hirsel.hcfg)
- [WebRTC browser qualification runner](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/service/run.py)
- [Browser fixtures and scenarios](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/service/n1.mjs)
- [SRTP ingress and path-move laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/ingress_laws.hirsel)
- [Probe and bandwidth laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/probe_laws.hirsel)
- [Clear-range routing laws](https://github.com/hirsel-lang/realtime/blob/5c4414489ad41d9d1fb6aeda08f9805eb5795c14/webrtc_sfu/e2ee_laws.hirsel)
