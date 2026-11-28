# WebRTC sessions and the SFU router

This chapter specifies three layers, each sans-IO:

- **SDP** (RTC-1, RTC-2): a minimal JSEP subset. One BUNDLE group, `rtcp-mux`, ICE-Lite on the
  server, DTLS-SRTP, MID and RID, simulcast and SVC.
- **PeerSession** (RTC-3, RTC-4): one remote endpoint's media transport. It uses the media
  libraries: `stun_ice` (ICE-Lite), `dtls` (DTLS 1.2 and the `use_srtp` export), `srtp`,
  `rtp` (headers, extensions, RTCP, the RTX ring, congestion control and the pacer) and
  `media_bits` (codec payload descriptors).
- **Router** (RTC-5, RTC-6, RTC-7): rooms of participants. It covers fan-out, generic
  dynacast, active-speaker forwarding and the synchronous revocation fence
  `revoke(room, participant, epoch)`.

**Using the shipped package.** The installed toolchain ships `webrtc_sfu@1` in
`core-packages/` with every package it binds: `turn@1`, `dtls@1`, `srtp@1`, `rtp@1`,
`stun_ice@1`, `media_bits@1`, `runner@1` and `store@1`
([building](../building.md#the-installation)). A service outside the repository binds it as
`webrtc_sfu = { major = 1 }`, with `turn = { major = 1 }` if it names TURN types itself, and
builds with the installed `hirsel` alone; it calls `webrtc_sfu.signal.serve_pool` (RTC-8, RTC-10). Inside
the repository the workspace binds it by path, `core/programs/webrtc_sfu`.

Signaling runs over the generic `runner.room` (RTC-8) through a sans-IO adapter.

Every name here is a general media-routing primitive. A room is a set of participants that
publish and subscribe to tracks. Nothing in this package knows what an application calls its
rooms, who its users are, or why a subscriber picks a layer.

**What the sibling specifications own.** This chapter uses their operations and does not
specify them again:

| Owner | Owns | Used here as |
| --- | --- | --- |
| [TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement) | key shares, the DTLS 1.2 and SRTP schedules, sealers, openers, `p256_key`, `sign`, `std.x509_build` | the only key material; sender ownership fixes RTC-4's SSRC rules |
| [NET-15 to NET-17](net.md#udp) | `UdpSocket`, `udp_recv`, `udp_send`, `UdpTx`, the `UdpBind` and `UdpSend` rules | the PeerSession's datagrams |
| `stun_ice` | STUN Binding, ICE-Lite `lite`, `lite_receive`, `lite_selected` | the server's ICE agent |
| [DTLS and SRTP](dtls.md) | the DTLS 1.2 server handshake, flights and retransmission, the record layer, the `use_srtp` export; the SRTP and SRTCP contexts, ROC estimation and the replay window | the DTLS endpoint and the SRTP contexts |
| [RTP and RTCP](rtp.md) | RTP header and extension parsing and writing, RTCP (SR, RR, SDES, BYE, NACK, PLI, FIR, TWCC), the retransmission `History` with RTX, delay-based BWE, the pacer, per-down-track sequence and timestamp rewriting (`Rewrite`, answering `Forward`, `Late`, `Drop` or `Wait`), the synchronous `close` operations of RTP-12, and RTP-13's RED reader, ring, writer and policy | every byte-level RTP and RTCP operation |
| `media_bits` | Opus TOC, H.264 NAL and FU-A, VP9 descriptor, AV1 Dependency Descriptor, keyframe detection | layer identity and switch points |

### Contract traceability

The table links each forwarding requirement to its rule.

| Requirement | Met by |
| --- | --- |
| A standalone, ephemeral media service with no store mount | RTC-5: all state is in units' memory, fixed per room at `open_room`, and gone at `close_room`; nothing is durable |
| SDP certificate fingerprint from `x509_build`, negotiated DTLS roles | RTC-3 DTLS (one certificate per unit, `expect` pinning); RTC-1 and RTC-2 (`setup:passive` in answers, `actpass` in server offers, `tls-id` names the association, roles never change) |
| Independent SRTP in and out keys, SSRC, ROC, replay window | dtls.md SRTP-2 and SRTP-3; RTC-3 authenticates before state (W19); RTC-4 keeps one SSRC per down-track and recovers from a collision |
| BUNDLE with RTP/RTCP demux | RTC-1 BUNDLE rules, RTC-3 prefix `classify`, then authenticated MID, SSRC and unique payload-type binding (W3, W4) |
| Negotiated MID, RID, extmap, payload types; Opus, VP8 and H.264 passed through, no server decode | RTC-1 and RTC-2 (offer's payload types and IDs kept, RIDs per direction, W1, W2); RTC-5 writes each subscriber's own PT, MID and extension IDs and forwards payloads as bytes (W8) |
| SR/RR, NACK/RTX, PLI/FIR coalescing, TWCC, pacing | rtp RTP-4 to RTP-10; RTC-4 (per-down-track SRs, NACK answered on RTX only from the egress history), RTC-5 (RTCP terminated, TWCC per outbound transport), RTC-6 negotiated keyframe requests (W6, W8, W10) |
| Per-subscriber sequence and timestamp continuity | rtp RTP-11 `Rewrite` per down-track; RTC-4 (one SSRC while collision-free, W7); RTC-6's switch timeline |
| Keyframe-safe simulcast and SVC switching | RTC-6 mapping onto RTP-11 (W9) |
| RFC 6464 audio level forwarded, for active speakers | RTC-6 active speakers (W12) and audio forwarding with the level bits kept and `V` per leg (W13) |
| Generic dynacast: per-subscriber `Off` or a layer per video publication; unselected publisher layers paused | RTC-6 `Target`, the cross-unit wanted mask and `Event.Layers` (W11) |
| `revoke(room_id, participant_id, epoch)`, one fence per participant | RTC-7, `revoke(r, room, participant, epoch)`, with fence capacity reserved at admission |
| Synchronously stops ingress and egress, cancels queued RTX, invalidates DTLS and ICE | RTC-7 steps 1 to 5, by session-generation tags on every queue (W14, W15) |
| Ack only once nothing more can be forwarded for the revoked epoch | RTC-7 acknowledgement: after every unit has applied the fence and every writer has handed off or cancelled its work, with both endpoints rechecked before any later send or retry (W14) |
| TURN over TLS for strict firewalls | [TURN-2](turn.md#turn-2-the-tcp-fallback) |
| runner.room: unicast, membership revision, targeted kick, expiry, SDK exposure | RTC-8 and the Runner room protocol |
| Idle lease | The service holds one room membership per routed room. The Runner room protocol defines the membership's effect on the Place lifetime. |

## Session shape

**One transport per participant.** A participant holds one PeerSession: one ICE-Lite agent,
one DTLS association and one SRTP schedule, with every m-section bundled on it. The session
carries both what the participant publishes and what it receives. Subscriptions are added by
renegotiation on the same session, so a participant pays one handshake and one 5-tuple.

**The server is ICE-Lite and DTLS passive.** The server has a public address and never sends
the first packet. It answers every DTLS setup offer with `a=setup:passive`, so the remote end
is always the DTLS client. One UDP port per media unit (RTC-5) is the only candidate.

**Units.** A media service runs `u` media units ([CONC-15](tasks.md#conc-15-units)), each with one
`udp_bind` socket on its own port. A participant's **home unit** is chosen when its first
offer is accepted, and its session never moves. Port-per-unit makes the home unit a
signaling decision, so no kernel steering is needed and no packet arrives at a unit that does
not own its session.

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

`parse` reads RFC 8866 SDP as JSEP ([RFC 9429](https://www.rfc-editor.org/rfc/rfc9429))
produces it, into a caller-owned `Description` whose lists it clears and refills, so a
session reuses one description's storage. It is a line parser over `CRLF` or bare `LF` lines,
with no backtracking.

**Bounds.** These are explicit refusals, never truncation. Each limit is accepted exactly
and refused one past it:

- `TooLarge`: the text is longer than 32,000 bytes. A room message is at most 32,768 bytes
  (`MESSAGE_MAX`, core/programs/runner/runner-room.hirsel), and RTC-8's envelope takes at
  most 768 of the rest. RTC-8 **Offer size** says how a browser's offer fits.
- `TooManySections`: more than 64 m-sections.
- `TooManyFormats(i)`: more than 32 formats in section `i`.
- `TooManyRids(i)`: more than 4 RIDs in section `i`, counted over both directions.

**Attributes read.** `v`, `o`, `s`, `t`, `c`, `m` and these `a=` attributes: `group:BUNDLE`,
`bundle-only`, `ice-ufrag`, `ice-pwd`, `ice-lite`, `ice-options`, `fingerprint`, `setup`,
`tls-id`, `mid`, `rtcp-mux`, `rtcp-rsize`, `extmap-allow-mixed`, `extmap` (with its optional
direction and its extension attributes), `sendrecv`, `sendonly`, `recvonly`, `inactive`,
`msid`, `ssrc` (only the `cname` and `msid` forms), `ssrc-group:FID` (into `rtx_pairs`),
`ssrc-group:FEC-FR` (media then FlexFEC SSRC, into `fec_pairs`), `rtpmap`, `fmtp`,
`rtcp-fb`, `rid`, `simulcast`, `candidate` and `end-of-candidates`. Session-level `ice-ufrag`, `ice-pwd`,
`fingerprint`, `setup` and `tls-id` apply to every section that lacks its own. `ice-lite` is
read and written only at session level. Any other attribute is skipped, as RFC 8866 §5.13
requires of an unknown attribute. An extension URI or codec name outside `Ext` or `Codec` is
skipped with its payload type or ID. The answer never accepts it, so skipping it changes no
negotiated behaviour.

**Codec names.** `opus/48000/2`, `VP8/90000`, `VP9/90000`, `H264/90000`, `AV1/90000`,
`rtx/90000`, `red/48000/2`, `ulpfec/90000` and `flexfec-03/90000`, compared ASCII case-insensitively
(RFC 8866 §6.6). The extension URIs are those of RFC 8843 (`mid`), RFC 8852 (`rtp-stream-id`,
`repaired-rtp-stream-id`), RFC 6464 (`ssrc-audio-level`), `abs-send-time`,
`transport-wide-cc-extensions-01`, the AV1 RTP specification's `dependency-descriptor`, and
the four of RTP-3's C4 kinds: libwebrtc's `video-layers-allocation00`, `playout-delay` and
`abs-capture-time` (`http://www.webrtc.org/experiments/rtp-hdrext/…`) and 3GPP TS 26.114's
`urn:3gpp:video-orientation`.
For `ssrc-audio-level`, the extension attribute `vad=on` or `vad=off` is kept in
`Extmap.vad`, `None` when absent ([RFC 6464](https://www.rfc-editor.org/rfc/rfc6464) §4).
An absent `vad` means `vad=on`, the RFC's default, everywhere this spec reads it.
Other extension attributes are skipped.

The negotiated extmap mode maps to `ext.Form` (RTP-3). `extmap-allow-mixed` gives `Mixed`.
Without it, any negotiated ID above 14 gives `TwoOnly`, and otherwise the form is `OneOnly`.

**Fingerprint.** Only `sha-256` is read. A description whose fingerprints are all of other
hashes is `NoFingerprint`. RFC 8122 §5 lets an endpoint offer several. Every browser offers
`sha-256`, and a weaker hash is not worth the second code path.

**Ports.** A section's port is one of three things, and they are never confused:
`Rejected` is port 0 without `a=bundle-only`, a section the other side declined or removed.
`BundleOnly` is port 0 with `a=bundle-only`, an offered section that is live on the BUNDLE
transport (RFC 9429 §§5.2.1, 5.3.1; RFC 9143 §7.3). `Port(n)` is any other port.

**The BUNDLE rules ([RFC 9143](https://www.rfc-editor.org/rfc/rfc9143)).** These are
checked at parse, because a description that breaks them cannot be answered:

- a `group:BUNDLE` line names every section that is not `Rejected` (`NoBundle` when there is
  no group, `NotBundled(i)` for a section outside it);
- the **tagged** section is the first one the group names (RFC 9143 §9.3.1). Transport
  attributes (`ice-ufrag`, `ice-pwd`, `fingerprint`, `setup`, `tls-id`, `rtcp-mux`,
  candidates) are resolved on it, and the description's top-level fields hold its values.
  `rtcp-mux` is required on the tagged section (`NoRtcpMux(i)`,
  [RFC 8858](https://www.rfc-editor.org/rfc/rfc8858)). A `BundleOnly` section carries no
  transport attributes of its own and is never refused for lacking them;
- every bundled section has a `mid` (`NoMid(i)`);
- one extension URI has one ID in every bundled section, and one ID one URI
  (`ExtmapConflict(id)`, RFC 8843 §9.2);
- a payload type reused across bundled sections must have the same media kind, codec,
  clock rate and channel count (`PayloadConflict(pt)`). RFC 9143 §9.1.1 and RFC 8859
  §4.7 specify additional restrictions on senders that reuse payload types. For browser
  interoperability the SFU accepts section-local `fmtp`, RTX `apt` and `rtcp-fb` values
  on a repeated payload type. For example, bundled mono microphone and stereo screen
  audio can share Opus PT 111. RTC-3 resolves a repeated payload type by MID or SSRC
  binding. Payload type alone can select a section only when it is unique among the
  receiving sections.
- with `rtcp-mux`, no RTP section uses payload types 64 to 95
  ([RFC 5761](https://www.rfc-editor.org/rfc/rfc5761) §4), because their marker-bit form
  collides with RTCP packet types 192 to 223 in the second octet (`PayloadConflict(pt)`).

**RID and simulcast ([RFC 8851](https://www.rfc-editor.org/rfc/rfc8851),
[RFC 8853](https://www.rfc-editor.org/rfc/rfc8853)).** A RID identifier is 1 to 16 ASCII
alphanumeric, `-` or `_` bytes (`BadRid(i)` otherwise). The characters are RFC 8851 §10's
grammar, which sets no length. The 16-byte cap is this spec's bound, the length browsers
accept for `sendEncodings[].rid`. Each `a=rid` line
keeps its direction, its `pt=` list, its `depend=` list (as indexes into `rids`) and the rest
of its restrictions as bytes, so nothing the offerer said about a RID is lost (RFC 8851
§§6.2.2 to 6.3). `a=simulcast` keeps its send list and its receive list separately. Each
list is a sequence of streams. A stream is one or more alternative RIDs separated by `,`,
each with its own `~` paused marker (RFC 8853 §5.1). Both forms are legal syntax and are
parsed. What the answer does with each is RTC-2's rule. A list that names a RID absent
from `rids`, or a RID in the wrong direction, is `BadRid(i)`. So is a section with RIDs and
no `a=simulcast` line.
A simulcast RID is negotiated only when it is ASCII alphanumeric (RFC 8852 §3 wire grammar).

**`tls-id`.** The `tls-id` attribute ([RFC 8842](https://www.rfc-editor.org/rfc/rfc8842)
§5.5) is kept as bytes. It names the DTLS association. RTC-2 compares it to decide whether a
re-offer continues the running association.

**Writing.** `write` emits the attributes above in RFC 9429 §5.2 order, one per line with
`CRLF`, and returns the bytes appended. `ice-lite` goes at session level only.
`parse(write(d))` gives back `d` for every `d` that `write` accepts. That is a property law of
the writer. It is not the oracle for what the writer must say (RTC-2).

## RTC-2: Offer and answer

```hirsel signatures webrtc_sfu/sdp
pub type Policy: cross { audio: List[Codec], video: List[Codec], exts: List[Ext], max_sections: u8, simulcast: bool }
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

`LocalEnd` is the server's half: its ICE ufrag and password (fresh per PeerSession,
RTC-3), the SHA-256 fingerprint of its home unit's certificate, its `tls-id` (fresh per
PeerSession), and the home unit's one host candidate. `SendSection` is a down-track the
server adds (RTC-5).

**`answer`.** The answer mirrors the offer's sections in order. For each section:

1. A `Rejected` offered section is answered `Rejected`. `Application` (SCTP data channels)
   is answered `Rejected`. Data channels are outside this profile, and
   RFC 9429 §5.3.1 rejects a section by port 0 without `bundle-only`. A `BundleOnly`
   offered section is live and is answered like any other section. Its answer carries the
   BUNDLE transport's port, since the answerer does not use `bundle-only` (RFC 9143 §7.3).
2. The direction is the offer's mirror, restricted by what the server does: it receives on an
   offered `sendrecv` or `sendonly` section and sends on an offered `recvonly` section, or on
   one it created with `offer`. A `sendrecv` the client opens is answered `recvonly`.
3. Formats are the offer's formats whose codec the policy lists, in the offer's order, with
   their payload types, `fmtp` and `rtcp-fb` kept as offered. The answerer keeps the
   offerer's payload types (RFC 9429 §5.3.1). H.264 formats are kept only with
   `packetization-mode=1`, since FU-A and STAP-A are what `media_bits` reads. An `Rtx`
   format is kept when its `apt` format is kept. A `Red` format is kept on an audio section when
   the policy lists `Red` and its `fmtp` names one payload type for every block
   (`111/111`), that of a format kept here; the answer keeps the offerer's mapping as
   offered. `default_policy` lists `Opus` and `Red` for audio. A `Flexfec` format is kept
   only on a video section offered `recvonly` (the server sends there and never receives
   FEC) when the policy lists `Flexfec` and the section keeps a media format;
   `default_policy` lists it for video. Chromium offers `flexfec-03` on every video
   section; Firefox offers none, so its legs carry no FEC and are repaired by NACK and RTX
   alone. `Flexfec` is never a section's media format. A section left with no media format is
   answered `Rejected`.
4. Extmaps are the offer's for extensions the policy lists, with the offer's IDs (RFC 8285
   §7). An extmap with a direction is answered with the complementary direction, and one
   whose direction does not overlap the section's answered direction is not kept (RFC 8285
   §7). For `AudioLevel` the answer repeats the offer's `vad` value, so each leg's `V` bit
   has the meaning that leg negotiated (RTC-6). `Mid` is required, and a section without it
   was refused at parse. `DependencyDescriptor` is kept only on a section that describes
   AV1 and allows mixed extmaps (session or section `extmap-allow-mixed`), since a
   descriptor carrying its structure passes the one-byte form's 16 bytes (RFC 8285 §4.2).
   On a section the server receives on, the first agreed media format must be AV1, since
   the browser sends that codec: Chromium, answered the descriptor on VP8, sends VP8
   without `TID`. On a section the server only sends on, AV1 must be among the agreed
   formats. `offer` applies the same rule to the sections it creates.
   `VideoLayersAllocation`, `PlayoutDelay`, `VideoOrientation` and `AbsCaptureTime` follow
   the general rule: kept with the offer's ID and the complementary direction. Chromium
   offers `playout-delay` without a direction and Firefox as `recvonly`, so a
   recvonly section's answer carries it `sendonly` (W1's vectors).
5. **RIDs and simulcast, one direction at a time** (RFC 8853 §5.3.2). The server receives
   simulcast and never sends it. So the offer's `send` list is processed and its `recv`
   list is declined: the answer carries no `send` list, and every `RidRecv` RID is left out.
   For the `send` list, each RID is kept only when the intersection of its `pt=` list with
   the formats kept in step 3 is not empty (an absent `pt=` means every kept format), and
   when it meets RTC-1's wire grammar and every RID in its `depend=` list is also kept.
   A kept RID is answered `recv` with its restrictions narrowed to that intersection and
   otherwise as offered. A RID is never broadened. Each stream of the list keeps the
   alternatives whose RID was kept, and a
   stream left with none is removed. A paused alternative (`~`) is removed from the
   answer: the server does not track a stream it was told not to expect. The answer's
   `a=simulcast:recv` lists the remaining streams in the offer's order, which is a subset
   the RFC allows. `Agreed.streams` records them, and the encoding index of RTC-6 is the
   position in that list, whichever alternative's RID a packet carries. With
   `policy.simulcast` false, or nothing left, the RID and simulcast lines are dropped and
   the section takes only its unlabelled encoding. Every removal is counted per reason, so
   none is silent.
6. Every kept section names the server's ICE credentials, `setup:passive`, the fingerprint
   and `tls-id`, and, in the tagged section, the candidate and `end-of-candidates`.
   `ice-lite` is a session-level line. A section offered with `rtcp-rsize` is answered with
   it ([RFC 5506 §5](https://www.rfc-editor.org/rfc/rfc5506#section-5); libwebrtc's answer
   copies the offer's `rtcp_reduced_size`), and RTC-3 then reads RTCP as `Reduced`
   (rtp.md). Chromium and Firefox both offer it and send transport-cc feedback alone in its
   datagram, which `Compound` refuses as `NotCompound`.

The BUNDLE group lists the MIDs of the sections that are not `Rejected`, in the offer's
order. A `Rejected` section's MID is left out of the group (RFC 9143 §7.3). `agreed` records
the result and is what RTC-3 and RTC-5 read.

**A re-offer on a running session.** When `current` is `Some`, the offer continues the
association only if its ICE ufrag and password, its fingerprint and its `tls-id` are
unchanged and its `setup` keeps the client's role (`active` or `actpass`, answered
`passive`). Anything else is `AssociationChanged`, the running session is left exactly as
it was, and the participant rejoins (RTC-7) to restart ICE or DTLS. The offer's sections
must keep the running sections' count prefix, order, MIDs and media kinds (RFC 9429
§5.8.3), or the offer is `AnswerMismatch(i)` for the first section that differs.

**`offer`.** After the first exchange the server offers to add or remove down-tracks
(RTC-5). It reuses every existing section in place (RFC 9429 §5.2.2) and appends one
`recvonly`-for-the-client section per added down-track, with a new MID drawn from the
session's counter (`"s0"`, `"s1"`, ...), the first matching format from the publication's
agreed formats (with the publication's agreed `Red` format whose blocks name it, when the
policy lists `Red`), `rtcp-rsize` as libwebrtc offers it, and one SSRC and one RTX SSRC (RTC-4).
A re-offer writes, per down-track that has a FlexFEC SSRC on a section that agreed `Flexfec`,
an `a=ssrc-group:FEC-FR <media> <fec>` line and the FEC SSRC's `a=ssrc` lines; libwebrtc
creates its FlexFEC receive stream only from that line. One server offer is in flight at a
time: an offer asked for while one is outstanding is made when its answer is taken.
When a subscription or rebind changes the Opus `fmtp` on a subscriber's sending section,
the router re-offers that section with the publication's parameters and the subscriber's
negotiated payload type. Each publication takes its Opus parameters from its own receiving
section, including when the two sessions live on different units.
A down-track that takes a section whose offer in flight, or else whose agreement in force,
announces another track's SSRCs is re-offered too, since a browser does not hand an
unsignaled SSRC to a MID that has signaled ones.
`accept_answer` keeps `rtcp-rsize` on a section only when the answer repeats it. It marks a removed down-track's section
`inactive` and reuses it for a later down-track of the same media kind, keeping its MID.
A server offer carries `a=setup:actpass` as RFC 8842 §5.5 requires of every offer. Its ICE
credentials, fingerprint, `tls-id` and candidate are those of the current session, and none
of them changes. A server offer never restarts ICE or DTLS. A participant that needs either
rejoins (RTC-7).

**`accept_answer`.** Before it installs anything, it validates the answer against the
offer it answers (`sent`), and refuses with nothing changed:

- the same number of sections in the same order, each with the offered MID and media kind
  (`AnswerMismatch(i)`);
- the same protocol line as offered (`AnswerMismatch(i)`);
- a direction that is a valid answer to the offered one (`AnswerMismatch(i)`);
- only formats the offer listed, with the offered payload types (`AnswerMismatch(i)`);
  Opus offer and answer parameters describe their respective endpoints (RFC 7587 §7.1).
  The server keeps its offered Opus `fmtp` for future offers. If the section also receives,
  its incoming Opus parameters come from the answer.
- the remote ICE credentials, fingerprint and `tls-id` of the running association, and
  `a=setup:active` (`AssociationChanged`).

Only after all of these pass is `agreed` replaced. A refused answer leaves the running
session, its agreed sections and its `Signaling` state unchanged.

**Receive-only participants.** A first offer may contain only `recvonly` sections, or none
that send, for example from a client that only watches. It is answered like any other.
Each such section is answered `sendonly` and gets a down-track when the participant
subscribes. A section the client sends on is a **publication** only when the seat's join-time
capability (`PeerRights.publish`) permits publishing (RTC-8). A peer without publish rights
that offers a sending audio or video section is refused with `Refused(12, ForOffer(version))`
(`REFUSED_PUBLISH_DENIED`) before any build or ledger reservation, rather than silently
downgraded to `inactive`.

**Glare.** Both ends may offer. `Signaling` tracks the server's side, and the server never
rolls back. When a client offer arrives while the server is `HaveLocalOffer(v)`, the server
refuses it with `Signal.Glare(v)` (RTC-8). The client rolls back and answers the server's
offer first. This is the "perfect negotiation" split of
[W3C WebRTC §10.7](https://www.w3.org/TR/webrtc/#perfect-negotiation-example) with the
server as the impolite peer. One side never rolls back, so two offers in flight always settle
in one round trip. An answer whose version is not the outstanding `v` is stale and is
refused as `AnswerMismatch(0)` with nothing changed.

[SDP offer and answer laws](../../core/programs/webrtc_sfu/sdp_wire_laws.hirsel)

## RTC-3: PeerSession

```hirsel signatures webrtc_sfu/peer
pub opaque type PeerSession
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
    repair_profile: RepairProfile
}
pub type PeerError = Sdp(sdp.SdpError) | Fenced | Closed | Ice(stun_ice.IceError) | Dtls(dtls.DtlsError) | Srtp(srtp.SrtpError) | Rtp(rtp.header.WriteError) | Capacity(Capacity) | RepairConfig
pub type Class: key = Stun | Dtls | Rtp | Rtcp | Drop
pub type Input = Nothing | Replied | Media(MediaIn) | Repair(MediaIn) | Control(ControlIn)
pub type Poll = Transmit | WakeAt(u64) | Idle
pub type Gen: key = Gen(id: u64, epoch: u64)
pub type Tag { src: Option[Gen], dst: Gen, room: RoomId }
pub type Outbox { data: Bytes, pkts: List[UdpTx], tags: List[Tag] }

pub fn classify(prefix: Bytes) -> Class
pub fn open(take local: sdp.LocalEnd, take cert: dtls.Identity, r: Random, base: Addr, limits: PeerLimits, agreed: sdp.Negotiated, participant: Participant) -> Result[PeerSession, PeerError]
pub fn receive(mut p: PeerSession, now: u64, from: Addr, mut slot: Bytes, mut out: Outbox) -> Result[Input, PeerError]
pub fn poll(mut p: PeerSession, now: u64, mut out: Outbox) -> Poll
pub fn renegotiated(mut p: PeerSession, agreed: sdp.Negotiated) -> Result[(), PeerError]
pub fn close(take p: PeerSession, notify: bool, mut out: Outbox)
```

A PeerSession is a sans-IO state machine over `(now, datagram)`. It never calls the network
or reads a clock. Its estimate (RTP-9) starts at `PeerLimits.start_bps` before any feedback
moves it, between a floor of 30 kbps and a ceiling of 20 Mbps; the service starts at
300 kbps. A deployment whose subscribers' links are known
to be fast raises it, so RTC-6's first allocation already reaches a higher encoding. The home unit (RTC-5) owns it, receives into `slot`, and passes `out` to
`udp_send` as one batch. `out.data` is a TX staging buffer and each `UdpTx` names a span of
it, so one `udp_send` sends every packet a turn produced.

**Session generations on every output.** `UdpTx` (NET-16) carries no owner, so the outbox
keeps one `Tag` beside each `UdpTx`, at the same position in `out.tags`. A tag names the
destination session's generation `dst` (the subscriber's ID and participant epoch, RTC-5) and, for
media and repair, the source publisher's generation `src`. Every other queue of this
package carries the same pair: pacer entries, the cross-unit `Media` and `RepairReply`
messages (RTC-5), and the uncommitted suffix of a partial `udp_send`. RTC-7 fences by these tags, so it never has to infer an owner from
an SSRC or an address.

**UDP prefix classifier ([RFC 9443](https://www.rfc-editor.org/rfc/rfc9443) §3, which updates
[RFC 7983](https://www.rfc-editor.org/rfc/rfc7983) §7).** `classify` reads a bounded prefix
of the datagram, at most its first two bytes:

| First byte | Class |
| --- | --- |
| 0 to 3 | `Stun` |
| 16 to 19 (ZRTP) | `Drop` |
| 20 to 63 | `Dtls` |
| 64 to 79 (TURN channel or QUIC) | `Drop` |
| 80 to 127 (QUIC) | `Drop` |
| 128 to 191 | `Rtp` or `Rtcp`, split by the second octet: 192 to 223 is `Rtcp` (RFC 5761 §4), any other value is `Rtp` |
| 192 to 255 (QUIC) | `Drop` |
| any other | `Drop` |

An empty datagram is `Drop`. A datagram in the 128 to 191 range with fewer than two bytes
is `Drop`, because its second octet cannot be read. The class only routes. Each reader
then checks its own minimum (12 bytes for RTP, 8 for RTCP, 20 for STUN, 13 for a DTLS
record) and drops and counts a shorter datagram. The server speaks no TURN, ZRTP or QUIC,
so those ranges are the local drop policy, counted. RTC-1 forbids RTP payload types 64 to
95 under `rtcp-mux`, which is what makes the second octet unambiguous.

**Ingress authority.** A datagram reaches a PeerSession only from its **selected path**,
except STUN. A STUN Binding request goes to `stun_ice.lite_receive`, which checks
`MESSAGE-INTEGRITY` under this session's password and the `USERNAME` against its ufrag. A
request that fails is answered with nothing and changes nothing, the selected path
included. One that passes may move the selected path (`lite_selected`, NAT rebinding). The
home unit keeps a table from remote 5-tuple to session, which only that move changes. A
DTLS, RTP or RTCP datagram from a 5-tuple outside the table reaches no session and is
dropped and counted. A source address is unauthenticated (NET-15). The ICE password is what
binds a path to the participant who received it in the answer.

**DTLS.** The session runs the DTLS endpoint (docs/spec/dtls.md, DTLS-2 to DTLS-9)
as `server`, the passive side `negotiate_setup` gives for the offer's `actpass` or `active`.
It passes the offer's fingerprint to `expect`, so the dtls endpoint does the pinning (RFC
8122, DTLS-7) and a mismatch fails the handshake as `Fingerprint`. The server's
`Config.srtp` lists `AeadAes128Gcm`, `AeadAes256Gcm`, `Aes128CmHmacSha1_80` in that order,
and DTLS-5's server choice takes the first the client offers. Once `Connected`, the session
calls `take_srtp` and builds one SRTP `session` (SRTP-2), which issues each SSRC's sealers at
its first packet. Media before completion is dropped and counted. The certificate is the
home unit's, made once at start with `std.x509_build.self_signed_p256` and paired by
`identity`. Each session gets its own `Endpoint`, so the per-unit certificate is shared and
no key is.

**Media in.** An `Rtp` datagram is unprotected in place in `slot` by the SRTP context
for its SSRC, under the replay window that context keeps. The session then parses the header
and extensions in place (RTP-3) and binds the packet to an agreed section, only after
authentication:

1. If the packet carries the MID extension and the MID names a receiving section, the
   packet's SSRC is bound to that section, or rebound when the MID differs from the SSRC's
   current binding and this packet is newer than the one that made it. Newer means a
   higher extended index on that SSRC (RFC 8843 §9.2). An older packet carrying an earlier
   MID does not rebind it. A MID that names no receiving section drops and counts the
   packet.
2. Otherwise, if the SSRC is bound, the packet goes to its bound section.
3. Otherwise, if the payload type names exactly one receiving section, the packet goes there
   and binds its SSRC. A payload type that names two or more sections, or none, drops and
   counts the packet.

The payload type is then checked against the bound section's agreed formats, and a type
outside them drops and counts the packet. The encoding is found by RID (or repaired RID)
through `Agreed.streams`, or by the RTX pairing. The session returns
`Media(MediaIn(section, encoding, header, payload_at, payload_len, audio_level, layer))`,
with views into `slot`. `layer` is the codec's layer and keyframe facts from `media_bits`.

**Repair in.** A publisher's RTX packet is authenticated the same way, under the RTX SSRC's
own SRTP context. Its payload type must be an agreed `Rtx` format, whose `apt` names the
media format. The media stream it repairs is found by the `ssrc-group:FID` pairing, or by
the `repaired-rtp-stream-id` extension's RID ([RFC 8852](https://www.rfc-editor.org/rfc/rfc8852)
§3) mapped to its encoding. `rtx.unwrap` (RTP-7) reads the OSN, and the OSN is extended
against the **media** stream's highest index. A repair whose OSN extends to `None`, or to an
index the media stream has already received, is dropped and counted, so a duplicate never
reaches routing. Otherwise it returns `Repair(MediaIn(...))` with the media stream's
section, encoding, extended index and the original payload's view, and routing treats it
as that media packet arriving late.

**RTCP** is unprotected the same way. The session walks it with `rtcp.next(pkt, mut at)`
after `rtcp.check(pkt, mode)` accepts the datagram, and its feedback returns as `Control`.

**Authentication comes before state.** Before SRTP's `open` succeeds, the session may run
only the RTP package's stateless readers (`header.parse`, `ext.find`, `rtcp.check`, `rtcp.next`
and the value readers), because SRTP needs them to find the header and estimate the index.
Every stateful operation waits for the authenticated extended RTP index
([SRTP-4](dtls.md#srtp-4-receiving-roc-estimation-and-replay)). This includes
statistics, loss tracking, NACK, TWCC, `History`, `Rewrite`, BWE, active-speaker
scores and SSRC bindings. A packet discarded by SRTP changes only drop counters.
The 5-tuple table uses its own authentication gate: only a STUN request that
passed `MESSAGE-INTEGRITY` under the session's ICE password changes it.

**Time.** `poll` drives every timer of the stack: DTLS retransmission, ICE consent (as
`stun_ice` keeps it), RTCP report intervals, TWCC feedback, NACK generation, the pacer and
keyframe-request throttles. It returns the earliest deadline as `WakeAt`. The home unit
sleeps to the minimum over its sessions with one timer.

**Lifetimes and fences.** `close` erases the session: the ICE credentials stop matching, the
DTLS state, every sealer and opener drop (TLS-8 erases them), pacer entries and the RTX ring's
down-track entries are freed, and the 5-tuple rows go. A closed session produces no datagram,
except that `close` may append a DTLS `close_notify` alert to `out`. RTC-7 sends that alert
only for an ordinary leave, never for a revoke.

## RTC-4: Outbound SSRCs, sequence numbers and repair

TLS-8 fixes three rules for every sealer. These rules decide the egress design:

1. A domain (here, the SSRC) is issued at most once per send epoch, so a sealer cannot be
   re-made for an SSRC already used in the session.
2. A sealer refuses any counter not above every counter it has sealed. For SRTP the counter
   is the 48-bit packet index, `ROC · 2^16 + SEQ`.
3. A packet is never sealed twice. A resend repeats the protected bytes.

So:

- **One SSRC per down-track while the session has no collision.** When a down-track is
  created (RTC-5), the session draws its media SSRC and, for video, its RTX SSRC from a
  per-session generator. The generator never repeats a value in the session and never
  returns an SSRC that the remote end has used so far, and it issues one sealer for each.
  Switching layers, going `Off` and back to a layer, and rebinding the down-track to another
  publication all keep the SSRC and its sealer. The RTP package's rewriting keeps the sequence
  number and timestamp continuous across each, so the index keeps rising. A participant
  that rejoins after a revoke gets a new session with a new DTLS association, so the epoch
  is new and every SSRC is free again.
- **SSRC collision ([RFC 3550](https://www.rfc-editor.org/rfc/rfc3550) §8.2).** The
  generator cannot predict an SSRC the remote end first uses later. A collision is
  confirmed when an authenticated packet or RTCP report from the remote end uses an SSRC
  that this session sends on. The session then retires the affected local SSRC: it sends
  an RTCP BYE for it, calls `end_send` on it (SRTP-3, so its sealers drop and the SSRC
  stays marked used), draws a fresh SSRC (and RTX SSRC, if the colliding one was either)
  from the generator, issues new sealers for them, makes a fresh `Rewrite` for the
  down-track at a new random first index, asks the publisher for a keyframe (RTC-6), and
  re-offers the section with the new `a=ssrc` and `a=ssrc-group:FID` lines (RTC-2). If the
  re-offer is refused, the session is closed and the participant renegotiates by rejoining.
  A retired SSRC is never drawn again in the session, so its sealer is never reissued. The
  RTX SSRC follows its media SSRC in this, as RFC 4588 §4 pairs them.
- **Late packets go out as repair, never on the media SSRC.** The rewriter assigns outbound
  sequence numbers in source order and leaves a gap for a source packet that has not arrived.
  When that packet then arrives late, its outbound number is below the sealer's highest, and
  the RTP package's `Rewrite.on_packet` answers `Late(index, ts)` (RTP-11). If RTX was
  negotiated for the down-track's format, it is sent at once on the down-track's RTX SSRC as
  an RFC 4588 retransmission: the low 16 bits of `index` as its OSN, the mapped timestamp
  and marker, the RTX payload type, and the RTX stream's next sequence number, sealed under
  the RTX sealer. Otherwise it is dropped and counted. A late packet is never given a new
  media sequence number. Audio sections never negotiate RTX, and Opus concealment covers
  the loss. On a leg that agreed `Red`, the redundant blocks of later packets cover it
  as well (RTC-5).
- **NACK repair is RTX only, from a per-down-track history.** Each video down-track keeps an
  egress `History` (RTP-7) keyed by its extended outbound index. Each entry holds the source
  generation (RTC-3 `Gen`), a handle to the plaintext in the publisher's ingress ring, and
  the **original output rewrite** of that packet: its outbound sequence number, timestamp,
  marker, payload type, MID value, extension IDs and the rewritten codec descriptor
  counters. A NACK from a subscriber is looked up there. A hit whose source generation is
  still current and whose plaintext is still in the ingress ring is rebuilt from the
  recorded rewrite, never re-derived from the current state, and sent on the RTX SSRC with
  the recorded sequence number as OSN and a fresh transport sequence number. The history is
  gated at every source switch (`History.gate` with `Rewrite.switch_index`), so a NACK for a
  packet from before a switch answers nothing. A subscriber that negotiated no RTX for the
  format gets no answer, and the NACK is counted. Audio negotiates no RTX, so no audio
  down-track keeps an egress history and a NACK on an audio leg is answered by nothing; it
  feeds that leg's RED policy (RTC-5). When audio RTX is taken, a RED leg's history records
  the RED payload type and payload as written, and a repair resends that payload, never a
  RED payload rebuilt from the ring's later state. Its loss is covered by a keyframe request
  when the RTP package's rules call for one. Caching sealed media bytes per subscriber to resend
  them would cost a copy of every packet for every subscriber, so it is not done.
- **Sender reports are per down-track.** An SR describes the RTP packets that its SSRC sent
  ([RFC 3550](https://www.rfc-editor.org/rfc/rfc3550) §6.4.1), and `protect_rtcp` picks the
  sealer by the clear sender SSRC (SRTP-3). So each down-track's SR is sent with that
  down-track's media SSRC as its sender SSRC, sealed under that SSRC's `Rtcp` sealer and
  SRTCP index. It carries the down-track's own outgoing NTP-to-RTP mapping (RTC-5) and its
  own sent packet and octet counts (`stats.Sent`, RTP-5). Its report blocks are left empty,
  since the server's reception reports go under the control SSRC.
- **The server's own feedback.** Each session issues one `Rtcp` sealer for its control SSRC,
  drawn from the same generator. Standalone receiver feedback (RR, NACK, PLI, FIR and TWCC)
  uses it. SRTCP's 31-bit index rises once per packet on each sender SSRC.

`offer` (RTC-2) signals each down-track's two SSRCs with `a=ssrc` and `a=ssrc-group:FID`.
A browser also accepts unsignaled SSRCs by MID, but signaling them pins the RTX pairing
([RFC 4588](https://www.rfc-editor.org/rfc/rfc4588) §8.1), as libwebrtc, LiveKit and
mediasoup do. The answer to the participant's one offer, at join, names no SSRC, since no
down-track exists yet. A down-track whose RTX or FlexFEC SSRC the agreement in force does
not pair with its media SSRC (`a=ssrc-group:FID` or `FEC-FR`) therefore re-offers the
session when it is added, as a subscribe and a re-subscribe do. A down-track with neither,
audio or video without RTX, raises no re-offer: its media goes by MID. An unsubscribe
raises none either; the next re-offer names no SSRC for the ended track.

- **FlexFEC SSRC ([RTP-14](rtp.md#rtp-14-flexfec-03)).** A video down-track on a section
  that agreed `Flexfec` draws a third SSRC from the generator, with its own sealer and its
  own sequence numbers from a random start. The browser learns it only from a server offer,
  so adding such a down-track re-offers the session with its `FEC-FR` pair, and the leg
  sends FEC only once an answer in force carries that pair. A collision on the FEC SSRC
  retires and redraws it like the RTX SSRC, clears its group and re-offers. Repair packets
  are never kept in the history: a NACK or report block naming the FEC SSRC answers nothing.

## RTC-5: Router, rooms and fan-out

```hirsel signatures webrtc_sfu/router
pub opaque type Router
pub type PublicationId: key = PublicationId(u64)
pub type Target: key + codec = Off | Layer(encoding: u8, spatial: u8, temporal: u8)
pub type RoomLimits { participants: u16, ids: u16, publications: u16, down_tracks: u32, audio_forward: u8, pause_delay_ms: u32, pause: bool }
pub type Cause = Signaling | Lease | Term
pub type RouterError = NoRoom | NoParticipant | NoPublication | Fenced | Suspended | Exists | Limit(u32) | Unrepresentable | Peer(peer.PeerError) | Capacity(Capacity)

pub fn router(r: Random) -> Router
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
pub fn unit(r: Random, index: u16, doors: List[Doors], take control: Inbox[ControlMessage], take media: Inbox[router.Carried], out_bytes: u64, out_packets: u64, plane: Plane) -> Result[Unit, router.RouterError]
pub fn begin(mut u: Unit, now: u64, take c: router.Change) -> Result[(), router.RouterError]
pub fn finished(mut u: Unit, room: peer.RoomId) -> Option[Result[router.Answer, router.RouterError]]
pub fn call(mut u: Unit, clock: Clock, mut sock: UdpSocket, take c: router.Change) -> Result[router.Answer, router.RouterError] waits
pub fn turn(mut u: Unit, clock: Clock, mut sock: UdpSocket, until: u64) -> Result[Option[u64], router.RouterError] waits
pub fn take_events(mut u: Unit) -> List[Event]
```

**Identity.** A participant is `(room, id, epoch)`. `id` is the caller's, a number below
`RoomLimits.ids`. RTC-8 gives it a dense local id that it reuses (RTC-8, Identity).
`epoch` is a value the caller raises each time `id` is admitted again. The router never
compares `epoch` with anything but itself (RTC-7). A publication is one track a participant
sends: one agreed receiving section with its encodings. A **down-track** is one subscriber's
copy of one publication, bound to one sending section of the subscriber's session. A
session's **generation** is its participant's `Gen(id, epoch)` (RTC-3), the tag every queue
entry carries.

**Units and the control order.** Every media unit runs one `Router` over its own socket. The
unit that runs the signaling adapter (RTC-8) is the **control unit**. It submits a
`router.Change` through `units.call` or the `units.begin` and `units.finished` pair. The unit
that owns the affected session applies the change first. After it acknowledges success,
the control unit sends the change to the other units. The call completes when those units
acknowledge it.

**Waking a unit.** A unit waits in `udp_recv` (NET-16), which no inbox message interrupts.
So whenever a unit posts one or more messages to another unit's inbox in a turn, it ends
the turn by sending that unit one zero-length **doorbell** datagram from its own socket to
the other unit's port, at most one per destination per turn. Each unit's service rules
allow `UdpSend` to the sibling units' ports. A zero-length datagram from a sibling unit's
address only wakes the unit, and from any other address it is dropped and counted. A
forged doorbell costs one turn and nothing else, because it carries no data. The unit sends
doorbells before media with an independently measured deadline. It retries the unsent
suffix on the next media-unit turn. The configured receive poll deadline recovers a lost
doorbell. The default idle fallback is 50 ms and the default pool tick is 5 ms.
**A media-unit turn.** `turn` drains the control inbox, then the cross-unit media inbox (below). It then
takes one `udp_recv` batch, and **drains the control inbox again before it routes any
datagram of that batch**, so a fence that arrived while the unit waited is in force for
every datagram the wait returned. It runs each datagram through its session (RTC-3), routes
each `Media` and `Repair` (below), drives `poll` for sessions whose deadline has passed, and
ends with the send step: it drops every entry of `out` and of the uncommitted suffix whose
tag names a fenced generation, or a suspended room with a `src`, then calls `udp_send`. A partial send (NET-16:
`Ok(k)` with `k` below the count) keeps entries `k` onward as the **uncommitted suffix**,
which the next turn's send step rechecks against the fences before it retries it. It
queues signaling and dynacast events, which the adapter takes with `units.take_events`
(RTC-8). It returns the earliest deadline, if any. The unit passes the earlier of that
deadline and the configured poll deadline as the next turn's `until`.

**Fan-out.** For a `Media` packet of publication `P`, encoding `e`:

1. The home unit decrypts once, in its receive slot (RTC-3).
2. For each local down-track of `P` whose current or pending layer (RTC-6) is on encoding
   `e`, the router calls the down-track's `Rewrite.on_packet` (RTP-11), which takes a
   signed `ts: i64` extended by RTP-2 and decides whether the packet is forwarded, and under
   which layer. `Forward` and `Late` carry the `u32` wire timestamp. For a `Forward`, the
   RTP package writes a scratch copy of the header in the subscriber's wire identity: the
   down-track's SSRC, the rewritten sequence number and timestamp, the subscriber's negotiated payload
   type for that codec configuration, the subscriber section's MID value in the MID
   extension, the subscriber's negotiated extension IDs for every extension it keeps, no
   RID (a down-track is one unlabelled stream), and the codec descriptor's picture ID or
   frame number through `media_bits`. The publisher's MID, RID, payload type and
   transport sequence number never reach a subscriber. The packet is then queued, with
   its `Tag`, for the subscriber's pacer, or straight to `out` when the RTP package does not
   pace that down-track. A pacer entry (RTP-10's `Q`) is unsealed: the scratch header, the
   tag and a `Shared[Bytes]` of the plaintext. When any down-track queues the packet, the
   home unit first copies the payload out of its receive slot into that one `Shared[Bytes]`
   (the copy step 3 makes for a remote unit), so the slot can be reused at the next
   `udp_recv` while the entry waits. At send, it takes the next transport-wide sequence number of the
   subscriber's own transport (`twcc.assign`, RTP-8). When the payload is unchanged, the
   router calls TLS-8 `seal_into` with the scratch header in the subscriber's span of
   `out.data` and the shared payload as source: one copy, made by the cipher. When the
   codec descriptor was rewritten, it writes header, rewritten descriptor and the rest
   of the payload into the span and calls `seal` in place from the header's end, so the
   descriptor is encrypted (rtp RTP-11). The egress history records the original output
   rewrite (RTC-4).
3. For each other unit with at least one down-track of `P`, the home unit posts one
   `Media(P, src, speaking, Shared[Bytes])` message, where `src` is the publisher's
   generation and `speaking` is the publication's speaking state (RTC-6) after this packet. The
   `Shared[Bytes]` holds the plaintext packet, and every remote unit runs step 2 from it.
   One plaintext copy per remote unit, whatever its number of subscribers.

A `Repair` from the publisher (RTC-3) is routed the same way as the media packet whose
index it carries. Each down-track's `Rewrite` answers it as it answers any packet arriving
late. For an outbound RTX repair, `rtx.write` takes `pre` (the rewritten descriptor)
before the shared remainder.

The home unit keeps, per publication, the set of units with down-tracks (a `u64` bitmap, so
at most 64 units). The ingress RTX ring keeps the plaintext packet as the RTP package specifies,
and only on the home unit. A remote unit's NACK is looked up in that down-track's egress
history on the remote unit. A hit sends `RepairAsk(P, src, dst, ingress index)` to the home
unit. The home unit replies `RepairReply(P, src, dst, Shared[Bytes])` if `src` is not fenced
there, and the remote unit rechecks both `src` and `dst` against its own fences when it
takes the reply. Only units with a subscriber pay anything for a publication.

**Redundant audio (RED, [RTP-13](rtp.md#rtp-13-redundant-audio-red)).** RED is decided per
down-track, never forwarded as the publisher sent it.

- *Ingress.* A packet on a publisher's agreed `Red` payload type is read with `red.primary`;
  the primary's bytes and payload type are the `Media` that is routed, and a payload
  `red.primary` refuses is dropped and counted malformed. The publisher's redundant blocks
  are not forwarded and do not repair the uplink: recovering a lost uplink packet from a
  later packet's blocks is not taken.
- *Ring.* Each Opus publication keeps a `red.Ring` of depth `MAX_DISTANCE` (2) on every
  unit that routes it; other codecs keep a ring of depth 0. In step 2, after every local
  down-track has been written, the unit keeps the packet's primary under its ingress index
  and timestamp, so the ring holds only earlier packets while legs read it. **Deviation**
  from the `Shared[Bytes]` handle the rest of fan-out uses: the ring copies each primary (at
  most `MAX_BLOCK` bytes) into slots reserved when the publication is made, because W18
  allows no allocation per forwarded packet and a held handle per primary would be one.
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

**FlexFEC per leg (RTP-14).** Each video down-track whose FEC pair is in force keeps one
`fec.Group` and one `fec.Policy`, set by each RR block for its media SSRC and the session's
round trip. Each media packet, as rewritten and before it is sealed, is put in the group with
the size its frame's class gives: every packet of a keyframe (the class is taken at the
frame's first packet, whose descriptor says so) is `Key`, a frame in the lowest target's mask
is `Base`, and the rest are `Upper` and go unprotected. When the group is full its repair is
staged in the pacer as video right behind the packet that filled it, on the leg's `Flexfec`
payload type and FEC SSRC, with its own next sequence number, the last protected packet's
timestamp, the section's MID and a transport-wide number, so the repair is charged to the
leg's estimate and reaches the browser before it NACKs the gap. A browser that rebuilds a
packet from FEC does not NACK it; only a group with two losses leaves NACKs for RTX.

**RTCP is terminated.** The session walks feedback with `rtcp.next(pkt, mut at)` after
`rtcp.check(pkt, mode)` accepts the datagram (RTC-3). The router never forwards a subscriber's
RR, NACK or TWCC to a publisher. Each session answers its own feedback (RTC-4) and estimates
its own bandwidth (RTP-3). Publisher keyframe requests are the router's (RTC-6). A subscriber's sender
reports are generated per down-track (RTC-4) from the down-track's own outgoing timeline.
The router relies on RTP-11's `sr_timestamp` to answer that timeline's RTP timestamp for an
NTP time, which is correct across a source switch only under RTC-6's switch rule.

**Bounds.** `RoomLimits` fixes every table's size when the room opens, so routing allocates
nothing:

- `participants` is at most 256, the `runner.room` peer limit (`PEERS_MAX`);
- `ids` is the fence capacity (RTC-7), at least `participants`. One entry is reserved when a
  participant id is first admitted and kept until `close_room`;
- `publications` is at most 8 per participant;
- `down_tracks` is at most 64 per subscriber;
- encodings are at most 4 per publication (RTC-1).

A call that would pass a bound is `Limit(bound)`, and nothing changes. A `join` with an id
the room has never admitted, when all `ids` entries are reserved, is `Limit(ids)`: the
identity is refused explicitly rather than admitted without a fence entry.

## RTC-6: Layers, dynacast and active speakers

**Layer identity.** A packet's layer is `(encoding, spatial, temporal)`:

- `encoding` is the position of its stream in the publication's agreed simulcast list
  (`Agreed.streams`, RTC-2), found from its RID or any of the stream's alternatives (0
  without simulcast);
- `spatial` and `temporal` come from the AV1 Dependency Descriptor, the VP9 payload
  descriptor or the VP8 `TID` (`media_bits`), and are 0 when the codec carries none.

`Target = Off | Layer(e, s, t)` asks for encoding `e` with every spatial layer up to `s` and
every temporal layer up to `t`. `t = 255` means every temporal layer. This is the
generic dynacast selector. The subscriber's application decides why it wants a layer. The
router never knows.

**Mapping onto `rtp`'s rewrite.** The switching itself is the RTP package's `Rewrite`
(RTP-11), one per down-track, whose masks hold 32 decode targets. The router translates each
`Layer(e, s, t)` to `rewrite.target(Layer(source, i))`, which refuses `i > 31`
(`Unrepresentable`). `source` is the router's key for encoding `e` of the publication and
`i` comes from a **stable** per-codec map. The map never depends on how many layers a stream
has shown so far, so a newly observed layer never
renumbers a target that is in use. `Off` is `rewrite.target(Off)`.

- **VP8 and H.264.** `i = t`, clamped to 3 (VP8's `TID` has two bits). H.264 without SVC
  carries no layer, so `i = 0`. `needs` bit `j` is set for a frame of temporal id `t'` when
  `t' ≤ j`. `switches` has every bit at a keyframe, and, for VP8, bit `t'` at a frame with
  `Y = 1` (a layer sync frame, which depends only on the base layer,
  [RFC 7741](https://www.rfc-editor.org/rfc/rfc7741) §4.2).
- **VP9** ([RFC 9628](https://www.rfc-editor.org/rfc/rfc9628) §4.2). `i = 4 · s + t`, with
  `s` and `t` each at most 3, so 16 targets cover every structure the map accepts. A layer
  frame whose `SID` or `TID` passes 3 is in no target, so no switch can reach it. Every
  down-track keeps its current target, and the frame goes to each `Rewrite` with empty
  `needs` and `switches`, so each leg closes it up and its numbering has no hole. The frame
  is counted once (`unmapped`). Forwarding it is unsound: it may reference earlier frames
  above 3, which the map never tracked, so no switch point for it can be computed. A lower
  layer never references it, so the legs stay decodable. `needs` bit `4 · S + T` is set for a
  layer frame `(s', t')` when `s' ≤ S` and `t' ≤ T`. `switches` follows VP9's own switch
  facts. Every bit is set at a keyframe. A **temporal** up-switch from `T` to `T'` within
  spatial `S` is allowed at the first layer frame with `TID` above `T` that follows a
  picture with `U = 1` and `TID ≤ T`. `U` is the switching-up point, after which no frame
  of a higher temporal layer references an earlier picture of a layer above it. A
  **spatial** up-switch to `S'` is allowed at a picture whose layer frame at `S'` has
  `P = 0` (not inter-picture predicted). Its only references are lower spatial layers of
  the same picture (`D = 1`), and the target forwards all of those. A down-switch, temporal
  or spatial, is allowed at any picture start, since a lower layer never references a
  higher one. The temporal rule depends on the down-track's current `T`, so for VP9 the router
  fills `switches` per down-track, once for each `on_packet` call, not once per packet.
- **AV1** (Dependency Descriptor, [AV1 RTP §A.8](https://aomediacodec.github.io/av1-rtp-spec/#a8-dependency-descriptor-rtp-header-extension)).
  `media_bits` `decode_target` answers the indication for a frame and a decode-target
  index, and the router needs the inverse. `Structure` is opaque, so S2 adds
  `media_bits.target_layers(View[Structure], d) -> Option[(u8, u8)]`, which reads the
  templates' spatial and temporal ids and indications. At each new template structure it derives,
  for every decode target `d`, the pair `(S_d, T_d)`: the highest spatial id and the highest
  temporal id over the templates whose indication for `d` is not Not Present. `Layer(e, s,
  t)` then maps to the `d` with `(S_d, T_d) = (s, t)`. With no such `d`, it maps to the `d`
  whose pair is the greatest at or below `(s, t)` in both coordinates. A structure is
  **unrepresentable**, and refused explicitly with the encoding kept at its current target
  and the refusal counted, when it has more than 32 decode targets, or when two decode
  targets share one pair, or when no single greatest pair exists at or below some request.
  `needs` bit `d` is set unless the indication is Not Present, and `switches` bit `d` is set
  for `Switch` and at every keyframe (RTP-11). The map is rebuilt only when the structure
  changes, which happens only at a keyframe.

**Video header extensions on egress (C4).** Each leg writes, with its own negotiated IDs
(RTP-3), three values the publisher's header carried or the subscription set:

- **CVO.** The home unit keeps the publication's current orientation: the last CVO byte any
  fresh media packet of any encoding carried. Every packet a leg forwards with the marker
  bit set (the frame's last packet, or a sub-layer leg's frame end above) carries that byte,
  whether or not its own source packet had it. libwebrtc's receiver
  (`rtp_video_stream_receiver2.cc`) takes a frame's rotation from its last packet and reads
  a packet without CVO as 0°, while a sender is only required to send CVO on keyframes and
  on a change (3GPP TS 26.114 §7.4.5; libwebrtc's sender adds it on every frame end while
  the rotation is nonzero). Forwarding only the source's byte would render every delta
  frame after a switch, and after a minimal sender's change, unrotated. Repairs carry the
  byte their original packet was sent with (RTC-4's per-leg send record).
- **Playout delay.** `set_playout(who, p, Some(Delay(min, max)))`, both in 10 ms units,
  sets a static delay on that down-track: every media packet of the leg carries it, so a
  viewer-class subscriber can buffer more and an interactive one can pin a low delay.
  `None` stops writing it. `max` above 4095 or `min` above `max` is `Limit(4095)`. The
  router does not adapt it; LiveKit's jitter-driven controller is a follow-up.
- **Abs-capture-time.** Passed through unchanged: the leg writes the value the source
  packet carried, 8 or 16 bytes, and estimates nothing. A cascade keeps lip-sync across
  hops only when the original capture time survives each one.

A leg whose section did not negotiate a kind skips it (RTP-3), and an extension that does
not fit costs the packet only that extension.

**Marker bit and descriptor on egress.** A forwarded packet carries the marker bit when its
source packet does, or when it is the last packet of a layer frame whose spatial id is the
highest of the down-track's current target: VP9's `E = 1` at `SID = s` for target
`4 · s + t`, AV1's last packet in frame at `S_d`. So a sub-layer leg's decoder sees each
picture end. The current target is the rewrite's after this packet's decision. Every unit
computes this from its own copy of the encoding's state, so a leg on a unit other than the
publication's home gets the same markers. An AV1 down-track writes each packet's
Dependency Descriptor on the ID the subscriber negotiated, with the source's bytes except
`frame_number`, which goes through an RTP-11 `Translate` counter per down-track: 16 bits,
restarted at 1 when the down-track's source changes, so the leg's first frame is 1 and a
frame keeps its number across its packets. A paced packet keeps its descriptor in its slab
slot and writes it when the pacer lets it out. A packet whose descriptor cannot be written
(no ID negotiated, longer than 255 bytes, or a frame number the counter refuses) is sent
without one rather than dropped. The active-decode-targets bitmask is passed through as
the source wrote it, not narrowed to the leg's target.

**Presenting packets.** Each packet of the down-track's **current** source and of its
**pending** source (the source of a target that has not yet taken effect) goes to
`Rewrite.on_packet` (RTC-5 step 2). A filter that passed only the current layer would never
show `Rewrite` the pending layer's keyframe. The router fills rtp's `Unit` per packet from
`media_bits`: `start` and `end` from the descriptor or the marker bit (a VP8 packet with
`S = 1` and partition index 0 starts a frame; a nonzero partition with `S = 1` does not),
and `keyframe` from the codec's keyframe test, which reads only the bytes an end-to-end
encrypted sender leaves clear (W25): VP8's `P` bit in the first frame byte (RFC 7741 §4.3),
VP9's descriptor alone (`B = 1`, `P = 0`, SID 0 or no `L`; RFC 9628 §4.2, as libwebrtc's
depacketizer, never the uncompressed header), an H.264 IDR slice or SPS by NAL type, with
the slice's `pic_parameter_set_id` and the SPS and PPS it names, and AV1's `N` bit with the dependency descriptor. The
RTP S9 unit adapter fills the 32-bit `needs` and `switches` masks from the map above.

**End-to-end encrypted media.** A publisher using an encoded transform (SFrame, DAVE)
encrypts every frame byte past a codec's clear range, and the router routes on that range
alone. The ranges, the bytes libdave's `codec_utils.cpp` and the sframe package both keep
clear: the RTP header, extensions and padding; VP8's payload descriptor, then 10 frame bytes
of a keyframe and 1 of an interframe on the packet that starts the frame; VP9's payload
descriptor with its scalability structure; H.264's STAP-A and FU-A headers and sizes, SPS and
PPS whole, a slice's NAL header through `pic_parameter_set_id` (three `ue(v)`, read through
emulation prevention), and any other NAL's header; AV1's aggregation header, element
lengths, and each OBU's header, extension and size; RFC 2198's block headers. Opus frames
and RED block bodies are opaque. LiveKit's client turns RED off under E2EE
(`LocalParticipant.ts`, `disableRed: isE2EEEnabled`); the router does not depend on it.
`Rewrite` commits a switch only at a decodable frame start. It forwards the rest of that
frame under the same decision, and it keeps forwarding the old source until then.
`Rewrite` answers `Wait` while it has no current layer, and the router then asks for a
keyframe.

**The timeline at a switch.** At the RTP-11 switch point for source B after source A,
the down-track keeps its SSRC and sealer, and the first new outbound index is the last
outbound index plus 1. The new timestamp offset is found by projecting the B packet's
capture time (from B's SR) into A's RTP clock, subtracting A's current source-to-output
offset, and clamping the result to at least the last outbound timestamp plus 1. That fixes
B's offset. Every packet of that frame, including a second packet with the same source
timestamp, takes the same output timestamp. When either source has no usable SR, the new
output timestamp is the last outbound timestamp advanced by the elapsed arrival time at the
negotiated clock rate.

**Selection per down-track.** Each down-track keeps `target`, the layer the subscriber asked
for, `current`, the layer it forwards, and `pending`, a layer awaiting its switch point. The
**effective target** is the target lowered to what the subscriber's RTP-9 bandwidth estimate can carry. Each turn that the estimate or a target changes, the router recomputes it
for that subscriber:

1. Explicit `Off` targets stay `Off`.
2. The budget is the estimate minus the measured rate of every audio down-track, which is
   never lowered.
3. Every other video down-track starts at `Off`.
4. In ascending publication ID, round after round, each down-track is raised one step if
   the step fits in the remaining budget. A step goes to the next encoding at or below its
   target that is not dropped (below), lowest first, starting from `Off`; from `Off` with
   none, to the lowest encoding. It costs that encoding's ingress rate (its planned rate
   from the publisher's layers allocation where known, else its measured rate) minus the
   rate of the level it leaves, and never less than 0, so no step pays for another. A
   down-track with no next step stays where it is. The first step is always taken unless
   the room declares `pause`; when it does not fit, the
   remaining budget becomes 0. With `pause`, a first step that does not fit is not taken,
   and the down-track stays `Off`. A
   down-track whose later step does not fit stays where it is for the rest of the
   computation. The others go on.
5. The computation ends when a full round raises nothing.

Without `pause` (the default) the budget therefore never pauses a video down-track: one
the estimate cannot carry forwards its lowest encoding, at its target's own spatial and
temporal layers, as LiveKit's allocator does with pause disallowed (its default). A leg
that goes `Off` on a budget sends no media, so only a probe can raise its estimate (2651).
The result is deterministic and computable by hand.

**Probing.** When the computation leaves any video down-track of the subscriber below its
target's reach (`Off` included), the subscriber's **want** is `needed + needed / 4`,
where `needed` is the rate of every audio down-track plus, for each video down-track with a
`Layer` target, the rate of its target's **reach**, the highest encoding at or below the
target that is not dropped (else the lowest); a down-track below its reach is short.
Otherwise the want is 0. The
quarter is headroom for the measurement (TWCC's 250 µs arrival quantum). Each poll, a
subscriber whose want exceeds its estimate asks its session to probe. The session asks
rtp's `bwe.probe(want, now)` (RTP-9) and hands any cluster to its pacer (RTP-10), and
starts none when:

- it has no **pad track**, a live video down-track whose section negotiated TWCC and either
  agreed RTX or, without RTX, can take RTP-11's `pad` now;
- `bwe.probe` answers none (a cluster outstanding, the loss estimate decreasing, or the
  want at or below the target);
- the target has not risen since the last cluster started, and that was less than 5 s
  ago (libwebrtc's `kAlrPeriodicProbingInterval`, so a link that cannot carry more is not
  probed at every poll), or less than 1 s ago while within 5 s of the session's first
  cluster, so a first cluster that got no result, with feedback not yet flowing, does
  not hold the leg on its lowest layer for 5 s. The window and the spacing are those of
  libwebrtc's repeated initial probing (`initial_probing` 5 s,
  `kMaxWaitingTimeForProbingResult` 1 s). There it is opt-in, runs only while no
  allocation is known and repeats at 3 times the estimate; here it always runs, a want
  is always known, and each retry asks what any cluster asks. libwebrtc's paired start
  clusters at 3 and 6 times the start rate are not adopted: `bwe` keeps one cluster
  outstanding, and each round already doubles. A cluster that raised the target lets the
  next start at once.

Each `Probe(id, pad)` the pacer answers goes out on the first pad track: on an RTX track an
RFC 4588 padding-only packet (`rtx.write_probe`) at the track's next RTX sequence number and
its last media timestamp; on a media track, at the number and timestamp RTP-11's `pad`
answers, with the payload type of its last media packet, counted in the SR as a packet of
no payload octets ([RFC 3550](https://www.rfc-editor.org/rfc/rfc3550) §6.4.1) and kept out
of the egress history. Each carries the section's MID and the session's next transport
number, and the session reports it with `bwe.probe_sent(id, index)`. A media packet the
pacer lets out while the cluster runs is reported as a member too, as libwebrtc's
`PacingController` tags it, since it goes at the cluster's rate. A result that raises the
estimate moves it, and the next poll's allocation takes the next step.

**The publisher's layers allocation.** When the publication negotiated
`video-layers-allocation00`, its home unit reads the allocation on each fresh media packet
(RTP-3 `Allocation`). Chromium sends the same allocation on every simulcast stream, each
with that stream's index; one whose index is not the encoding it arrived on does not follow
the section's encoding order and is ignored. The empty allocation is always read.

- **Planned rates.** An active stream's cumulative target at its top layer (RTP-3
  `stream_kbps`) becomes the encoding's **planned rate**, and allocation (below) costs a
  step at the planned rate where one is known, else at the measured rate (step 4 of the
selection below). A stream the
  publisher stops keeps its last planned rate, so un-pausing it is priced before any packet
  is measured. A changed planned rate reallocates the publication's down-tracks.
- **Dropped streams.** An encoding is **dropped** when the publication's published mask
  has it on and the publisher stopped it on its own: the newest allocation leaves it
  inactive, or it sent nothing in the last two closed rate windows (one, for an encoding
  never measured) while the publication sent, as LiveKit's stream tracker marks a layer
  stopped. Its next packet, or an allocation that makes it active, ends the drop. An
  encoding the mask turned off is paused by the router, not dropped. Turning an encoding on
  again clears its drop until its next allocation or rate windows say otherwise.
- **Moving away.** A down-track whose effective encoding is dropped forwards the highest
  live encoding below it, else the lowest live one above it, at its own spatial and
  temporal layers; with none live it stays. When the dropped set changes, the home unit
  reallocates its local subscribers of the publication and points each affected local
  down-track again at once, which asks for the new encoding's keyframe, so it switches at
  the next switch point with no freeze or pause-delay wait. Each `Media` message carries
  the dropped set and the planned-or-measured rate to the remote units, which do the same
  with their own down-tracks when the set changes.
- **Demand stays on the target.** Allocation never gives a dropped encoding while a step to
  a live one exists, and never prices one, so a stale or unmeasured rate can neither pay
  for another down-track's step nor leave a leg waiting on a stream that is not coming. A
  local mask still holds every dropped encoding at or below a down-track's target, so a
  stopped encoding stays wanted and the publisher can resume it; on its resume the
  allocation takes the step again at its known rate.

`current` moves to the effective target only at a switch point, by the rules of the map
above, and only through `Rewrite`. A simulcast change (another encoding) happens at the
first keyframe of the new encoding. On a change of effective target, the router asks the
publisher for a keyframe of the new encoding (below) and keeps forwarding the old encoding
until one arrives. Going to `Off` takes effect at once. A frame is forwarded whole or not at
all.

**Keyframe requests.** A down-track that needs a keyframe calls `Keyframes.want(Loss|Switch, now)`
(RTP-6). The home unit keeps one `Keyframes` per publication encoding. Picture loss, such
as a subscriber's PLI or rtp's `Losses` answering `Reset`, is `Loss` and always requests
PLI. A layer switch, a subscriber's FIR for a fresh decoder, or a `Wait` from the rewrite is
`Switch`, which requests FIR when the publisher negotiated `ccm fir` for the encoding's
payload type ([RFC 5104](https://www.rfc-editor.org/rfc/rfc5104) §4.3.1), and PLI otherwise.
A PLI is sent only when the publisher negotiated `nack pli` for that payload type
([RFC 4585](https://www.rfc-editor.org/rfc/rfc4585) §§4.2, 6.3.1). If the selected feedback
was not negotiated, the down-track waits for the next independent frame and counts the wait.
The throttle interval is `max(100 ms, rtt)`, where `rtt` is the publisher session's round-trip
estimate. When the estimate moves by more than a quarter, the router updates the interval **in place** on the
same `Keyframes`, keeping its outstanding request. It never makes a new one. Every FIR
sent, a repeat too, takes the next command sequence number (RTP-6): Chromium answers a
number once, so a repeat at the old number after a lost keyframe would hold a layer switch
forever (N1, 2779). `Keyframes` coalesces, so N subscribers asking
at once cost one request. The router calls `keyframe_seen` at each keyframe it reads.

**Publisher pause (dynacast).** For each publication, each unit computes its **local
wanted mask**: bit `e` is set when one of its down-tracks of the publication has an
effective target, a current layer or a pending layer on encoding `e`, or a target at or
above a dropped encoding `e` (below), so the publisher can resume it. An old encoding still
held during a pending switch keeps its bit, and an explicit `Off` sets none. A unit sends its
local mask to the publication's home unit whenever the mask changes (`Wanted(P, unit,
mask)`). The home unit keeps the latest mask from every unit, and the **wanted mask** is
their union. A bit that turns on is published at once. A bit that turns off is published
only after it has stayed off for `pause_delay_ms` (default 5,000). A target that comes back
inside the delay costs no restart. Each published change is `Event.Layers(publication,
mask)`, which the control unit's adapter sends to the publisher (RTC-8), so its encoder stops
the unwanted encodings. Packets of an encoding outside the mask are never forwarded, whether
or not the publisher has stopped it yet.

**Active speakers.** For each audio publication that negotiated the RFC 6464 extension, the
home unit keeps a score in integer arithmetic. This is LiveKit's algorithm
(`pkg/sfu/audio/audiolevel.go`) expressed in integer arithmetic.
It reads only the seven level bits. The `V` bit is ignored when the publisher's leg
negotiated `vad=off`, and the score never reads it in any case.

- `amp(l) = round(65536 · 10^(-l / 20))` for levels `l` 0 to 127, a fixed table of 128 Q16 values;
- each packet whose extended RTP timestamp is above the highest seen adds its duration `d`
  (the timestamp step, at the clock rate) to `observed`. When its level `l ≤ 35` (-35 dBov),
  it adds `d` to `active` and lowers `loudest` to `l`. A reordered packet, whose timestamp is
  not above the highest, adds no duration and changes nothing;
- when `observed ≥ 400` ms, the window closes. If `active ≥ 160` ms (40 %), then
  `lin = floor(amp(loudest) · active / 400)` and
  `score = score + floor_div((lin − score) · 2, 3)`, which is the smoothing of two intervals.
  All of this is signed 64-bit arithmetic, and `floor_div` rounds toward negative infinity,
  so a falling score drops by at least one each window until it reaches `lin`. Otherwise
  `score = 0`, as LiveKit's `observeLocked` does. Then `observed`, `active` and `loudest`
  reset (`loudest` to 127). LiveKit computes
  `10^(-(loudest - 20·log10(active / interval)) / 20)` with `interval` 400 ms, which equals
  `amp(loudest) · active / interval`;
- a publication with no packet for 800 ms has score 0;
- a publication is **speaking** when `score ≥ amp(35)`;
- beside the score, the home unit keeps a **murmur** by the same steps over every audible
  level, `l ≤ 102` (the faintest level whose `amp` is not 0), in place of `l ≤ 35`: its
  own counted duration and loudest level, the same 160 ms floor and the same smoothing.
  It reads no `V` bit either, and an 800 ms expiry sets it to 0 with the score. A measured
  level of 127 contributes no audible duration. A packet with audio payload and no level
  contributes at level 80, below the speaking threshold. The murmur ranks only the
  audio gate's free slots (below); speakers, `Event.Speakers` and `V` read the score
  alone.

The speakers are the speaking publications ranked by these integer scores, then by lower
participant ID. Q16 quantization can tie two scores that LiveKit's floats would order, and
the tie-break then decides. That is the specified rank. Each 400 ms in which the top 8
changed, the control unit emits `Event.Speakers(room, top, count)`.

**Audio forwarding.** With `audio_forward = n > 0`, each subscriber has `n` slots. The
highest-ranked speakers, excluding the subscriber itself, take them first. When fewer than
`n` speak, the slots left free go to the subscriber's other audio publications that are not
speaking and have a murmur above 0, by murmur, then lower participant ID, then lower
publication ID, as Jitsi's loudest-N routing ranks every endpoint by its smoothed energy
with no speaking threshold. So a quiet talker under −35 dBov is heard while a slot is free,
and a muted one never is. No subscriber hears more than `n`. Other audio down-tracks are
held at `Off` until they take a slot again. Opus needs no keyframe, so the gate
switches at the next packet. The RFC 6464 extension is forwarded with the subscriber's ID and
the seven level bits unchanged ([RFC 6464](https://www.rfc-editor.org/rfc/rfc6464) §3).
The `V` bit follows each leg's negotiated `vad` (RTC-2 step 4). On a subscriber leg with
`vad=off`, `V` is written 0 and means nothing. On a leg with `vad` on, `V` is the
publisher's `V` when the publisher's leg also negotiated it on, and otherwise whether the
publication is speaking by the score above. A remote unit takes that state from the
`Media` message that carried the packet (RTC-5), so it never needs the home unit's score. So a bit that had no meaning on the way in is
never given one on the way out. A leg on which the extension was not negotiated, or not in
a direction toward the subscriber, carries no extension. With `n = 0`, all audio is
forwarded. A voice room of N speakers then costs `N · n` audio packets per frame interval
instead of `N · (N − 1)`.

## RTC-7: Revocation fence

`revoke(r, room, participant, epoch)` stops every forwarding that involves `participant` at
`epoch` or any lower epoch, on every unit, in both directions, before it returns.

**Fence state.** Each unit keeps, per room, `fenced[participant]`: the highest revoked participant epoch,
initially absent. The table has `RoomLimits.ids` entries, fixed at `open_room`. An entry is
reserved when `join` first admits an id (RTC-5 Bounds), so an admitted identity can always
be revoked. A unit that applies a revoke sets the entry to `max(fenced[participant],
epoch)`, so a repeated or older revoke changes nothing. An entry keeps its high-water mark
until `close_room`. Nothing evicts it, because an evicted entry would let a stale epoch
rejoin. A caller that churns through ids reuses them with rising epochs, as RTC-8 does, or
gets `Limit(ids)` for an id beyond the table.

**What a unit does when it applies a revoke.** A unit applies a revoke at its next fence
point: the start of its turn, or right after `udp_recv` returns (RTC-5, A turn). The control
unit's message rings the unit's doorbell, so a waiting unit wakes for it. In control order,
the unit does each of these before it routes any datagram or media message:

1. **Ingress.** The participant's PeerSessions with epoch at or below the fence are closed
   (RTC-3) without the `close_notify` alert. Their 5-tuple rows go, so their datagrams reach no
   session. Their ICE credentials stop matching, so a Binding request under them gets no
   answer, and their DTLS and SRTP state is erased, so nothing they hold can be unprotected.
2. **Every queue, by tag.** Every entry whose `Tag` (RTC-3) has a fenced `src` or a fenced
   `dst` is removed: in `out`, in the uncommitted suffix of a partial `udp_send`, in every
   pacer (`Pacer.remove(stream)` for each removed down-track; for a down-track that stays, each entry its pacer hands out is checked against the fences before it is sealed, and a fenced one is dropped), and among the `RepairAsk` and `RepairReply` messages it holds. This covers
   media, RTX repair (late-packet RTX and NACK answers), and RTCP addressed to a fenced
   session.
3. **Routing state.** Every down-track of their publications, and every down-track they
   subscribe to, is removed. `Rewrite.close` is called on each, so every later `on_packet`
   answers `Drop`. `History.clear` is called on their publications' ingress histories and on
   the egress histories of every removed down-track (RTP-12).
4. **In flight between units.** A `Media`, `RepairAsk` or `RepairReply` message whose `src`
   or `dst` is fenced at its epoch is dropped when it is taken. The fence is set first, so a
   message posted before the revoke and taken after it is dropped.
5. **Writers.** Media units write only UDP (RTC-8 Strict firewalls). `udp_send` commits whole
   datagrams (NET-16), and the suffix it did not commit was purged in step 2, so no writer
   holds a partly sent packet.

**The acknowledgement.** The control unit applies the revoke, sends it to every other unit
(not only those it thinks are involved, since a subscription change can be in flight), rings
their doorbells, and returns `Ok(())` when every unit has acknowledged it. A unit
acknowledges only after steps 1 to 5 hold together. Every older admission of the
participant has stopped routing, and every writer has either finished handing its bytes to
the kernel before the fence point or had its uncommitted work cancelled. No `udp_send`
is in progress on a unit at its fence point, because the unit runs them on
its own task between fence points. So once `revoke` returns:

- no unit will pass to `udp_send` a datagram that carries media or
  repair of the participant at a fenced epoch, or that is addressed to one of its fenced
  sessions. Before every send and every retry of an uncommitted suffix, the unit rechecks
  both endpoints' tags against the fences;
- no datagram from the participant's fenced sessions will reach any routing step.

Bytes already handed to the kernel before the fence point have left the program and may
still arrive. The fence is at the send, because the kernel cannot recall a datagram. The
router emits `Event.Fenced(participant)` after the return. RTC-8's adapter turns it into the
room message `Signal.Fenced(peer, epoch)`, and that is what the controlling application
observes.

**Rejoin.** `join` with `epoch ≤ fenced[participant]` is `Fenced`. A rejoin needs a higher
epoch, and it makes a new PeerSession with fresh ICE credentials, a new DTLS association and a
new SRTP schedule.

**Suspend.** `suspend(r, room, cause)` uses the same machinery for a whole room without revoking
anyone. `router.Change.Suspend` carries the cause to each unit. A room keeps a set of suspension causes: `Signaling` (RTC-8's signaling loss),
`Lease` (a cascade edge whose lease ran out, [SFU cascade](sfu_cascade.md) CAS-5) and `Term`
(a cascade home change, CAS-7). The room is suspended while the set is not empty. Every unit, at its fence point, stops routing media and repair for every session of
the room, and removes every queued entry whose tag names the room and has a `src`, in step 2's
queues and messages. Entries with no `src` (STUN, DTLS, RTCP) stay. Ingress stays up, so ICE consent and DTLS keep running and RTCP receiver reports
continue. The control unit returns when every unit has acknowledged it, under the same rule
as a revoke. `resume(r, room, cause)` removes only
`cause` from the set, the same way, and the room routes again only when the set is empty. So
RTC-8's signaling recovery cannot lift a lease or term suspension, and a lease renewal cannot
lift a suspension that waits for a proven roster. A `join`, `subscribe` or `set_target` on a
suspended room is `Suspended`. RTC-8 suspends and resumes with cause `Signaling`.

**Liveness.** Completion waits for every unit's next fence point and acknowledgment.
A lost doorbell is recovered by the configured receive poll deadline. A unit
reaches its next fence point after its current media-unit turn makes progress.
Units do not wait for each other inside a turn.

**Leave is not revoke.** `leave` closes the participant's sessions with `close_notify`,
removes its publications and drains nothing that is already queued. It is for ordinary
departures. Revocation is for authority withdrawn.

## RTC-8: Signaling through runner.room

The router takes signaling as calls and emits it as `Event`s. The `signal` module adapts
both to the generic `runner.room` (core/programs/runner/runner-room.hirsel): typed `State S`
per peer plus addressed `Message M`. The room's types are the application's, so the adapter is
generic over them:

```hirsel signatures webrtc_sfu/signal
pub type Request: key + codec + send = ForJoin | ForOffer(u64) | ForAnswer(u64) | ForSubscribe(u64) | ForTarget(u64) | ForUnsubscribe(u64) | ForPublish(u8) | OtherSignal
pub type Signal: codec + send = Offer(u64, Bytes) | Answer(u64, Bytes) | Candidate(Bytes) | EndOfCandidates | Glare(u64) | Subscribe(u64, router.Target) | Target(u64, router.Target) | Unsubscribe(u64) | Published(u64, u64, u8, u8) | Unpublished(u64) | Layers(u64, u8) | Speakers(List[u64], u8) | Fenced(u64, u64) | Refused(u32, Request) | Servers(Bytes, Bytes) | Subscribed(u64, u8, Bytes, u64)
pub type PeerRights: key + send { publish: bool }
pub type PeerMember: key + send { peer: u32, caller: store.Caller, rights: PeerRights }
pub type PeerJoin: send { peer: u32, caller: store.Caller, roster: List[PeerMember] }
pub type Embed[M]: send { wrap: own[send] fn(take Signal) -> M, unwrap: own[send] fn(take M) -> Option[Signal], admit: own[send] fn(PeerJoin) -> PeerRights }
pub type Build: cross { who: peer.Participant, home: u16, peer: u32, version: u64, offer: Bytes, publish: bool, ice_ufrag: Bytes, ice_pwd: Bytes }
pub type Built: cross { answer: Bytes, recvs: List[u8], sends: List[(u8, sdp.Media)] }

pub fn adapter[M: codec](room: peer.RoomId, limits: router.RoomLimits, take embed: Embed[M]) -> Adapter[M]
pub fn you[M](mut a: Adapter[M], peer: Option[u32])
pub fn room_in[M: codec](mut a: Adapter[M], take input: runner.room_client.RoomIn[M], mut out: List[runner.room_client.RoomOut[M]])
pub fn step[M: codec](mut a: Adapter[M], mut l: Ledger, mut u: units.Unit, now: u64, mut out: List[runner.room_client.RoomOut[M]]) -> Result[(), router.RouterError]
pub fn home_builds[M](mut a: Adapter[M], mut l: Ledger, mut out: List[runner.room_client.RoomOut[M]]) -> List[Build]
pub fn built[M](mut a: Adapter[M], who: peer.Participant, take result: Result[Built, router.RouterError], mut out: List[runner.room_client.RoomOut[M]])
pub fn peers[M](a: Adapter[M]) -> u64
pub fn rights[M](a: Adapter[M], number: u32) -> Option[PeerRights]
```

```hirsel signatures runner/room_client
pub type Incarnation: key + send = Incarnation(Inline[u8, 16])
pub type RoomIn[M]: send = Part(Incarnation, u64, bool, bool) | PartEnd | Joined(u32, store.Caller) | Left(u32) | Message(u32, M) | Lost
pub type RoomOut[M]: send = ToPeer(u32, M) | ToRoom(M)
```

The service itself is one room peer, admitted by the application's room admission like any
other caller (`Grant` `Join`). The application wraps `Signal` in its own `M`
(`Embed.wrap`, `Embed.unwrap`), so the room carries one message type. `RoomIn.Joined` carries
the relay-stamped authenticated `store.Caller` from `Part.joined`. When a peer joins, the
adapter calls `Embed.admit` once with `PeerJoin(peer, caller, roster)` (the peer number,
its unforgeable `Caller` identity, and the room's current admitted roster with each member's
`Caller` and `PeerRights`) and stores the returned `PeerRights` capability on the seat for
the life of that admission `(incarnation, peer)` (surviving same-incarnation signaling loss;
revocation withdraws the room grant so the seat ends and rejoins afresh). Offer admission and
publication both read `seat.rights.publish` without re-calling `Embed.admit`: a peer with
`publish: false` that sends an offer containing any non-rejected `sendonly` or `sendrecv`
audio or video section is refused immediately with `Refused(12, ForOffer(version))` (`REFUSED_PUBLISH_DENIED`),
keeping `stage = Waiting` and reserving zero ledger bytes, so a client sees a typed refusal
rather than a silently dropped track and may offer receive-only sections on the same seat.

`Incarnation`, `RoomIn` and `RoomOut` are built in `room_client`
(core/programs/runner/room_client.hirsel, F1), with `Incarnation` a `key` so the adapter can
compare a snapshot's incarnation with the pre-gap one. `room_client.next` appends the
`RoomIn` of each frame the service's session reads, and `room_client.send` sends one
`RoomOut`. The rest of the block is S7's.

**The roster the adapter reads.** Each room Part the relay sends begins with a head,
`Part(incarnation, revision, complete, snapshot)`, followed by that Part's `Joined`, then
`Message`, then `Left` entries, the order the relay writes them. `complete` is the relay's
existing flag on a membership's first Part. The room client appends `Lost` before a Part's
head when that Part reports a gap (messages the relay dropped for this member), and appends
`Lost` when its session or membership ends.
`PartEnd` follows a Part's last entry. The fields are:

- the **incarnation** names one life of the room's roster. It is 16 random bytes, drawn by
  the relay each time it creates the roster, and again before the first admission after
  the roster has emptied. So it never repeats across rooms, empty periods or relay
  restarts;
- within one incarnation, peer numbers are never reused. The relay resets its peer counter
  only when it draws a new incarnation. So `(incarnation, peer)` is the **admission
  identity**: it names exactly one admission;
- the **revision** is the roster's membership revision. It starts at 1 for each
  incarnation and rises by one at every admission and every removal;
- `snapshot` is set on the Part after which the peer's view of the roster is complete at
  `revision`: every member at that revision has been told, and no change is pending.

- **Identity.** A participant is the room peer that sent the message, whose peer number the
  relay stamps and a peer cannot forge. The adapter maps each admission identity
  `(incarnation, peer)` to a router participant `(room, id, epoch)`. `id` is a dense local id
  below `RoomLimits.ids`: the adapter gives each new admission the lowest id that has no live
  admission, so ids are reused and never run out while the room has at most `participants`
  members. `epoch` is the next value of one counter per room that only rises, so a reused id
  always comes back above its fence. `Fenced`, `Published` and `Speakers` signals name the
  peer number, never the local id.
- **Unicast.** An offer, answer, candidate, glare or layer mask goes peer to peer
  (`ToPeer`). Only the peer the answer was sent to learns its ICE password, which is what
  binds the media path to that peer (RTC-3). `Published`, `Unpublished` and `Speakers` go to
  the room (`ToRoom`). `runner.room` permits peer-to-peer sends for `Watch` and `Join` members,
  and room sends for `Join` members (`room_permits`,
  core/programs/runner/runner-room-grants.hirsel).
- **Revocation from the roster.** `Left(peer)` calls `revoke(room, id, epoch)` for that
  admission, and then sends `Fenced(peer, epoch)` to the room. The application's own kick
  withdraws the peer's room grant, and the room's roster then removes it. So a kick is
  acknowledged to the application's watchers by the `Fenced` message, sent only after RTC-7's
  fence holds.
- **Signaling loss suspends at once.** On `Lost` (the service's room session ended or
  reported a gap), the adapter calls `suspend(room, Signaling)` (RTC-7) before it takes any other
  input. Every unit stops routing the room's media and repair, and cancels what it has queued
  for the room. The call returns when every unit has acknowledged it. The service cannot see
  a kick while it cannot see the roster. Ingress stays up, so ICE consent and DTLS survive a
  short gap.
- **Resuming from a proven roster.** After `Lost`, the adapter builds a scratch roster. A Part
  with `complete` set starts a new roster image: the scratch roster is emptied there, because
  that image carries no `Left` for a peer that went during the gap, so absence from it is the
  only sign. With no `complete` Part the service's membership continued and the relay's diffs
  are exact, so the scratch roster starts as the pre-gap roster. A Part with `complete` set,
  or with an incarnation other than the adapter's, that arrives with no `Lost` before it is
  treated as `Lost` first. A `Message` taken while the room is suspended is answered
  `Refused` to its stamped sender and applied to nothing. The adapter resumes only at the
  `PartEnd` of a Part whose head has `snapshot` set, after every entry of that Part is
  applied. It then compares the snapshot with what it knew before the gap:
  - a snapshot whose incarnation equals the pre-gap incarnation and whose revision is below
    the last revision the adapter applied is **stale**. It is discarded, and the room stays
    suspended until a current snapshot arrives;
  - if the incarnation equals the pre-gap incarnation, each pre-gap admission whose
    `(incarnation, peer)` is in the snapshot continues with its id and epoch. Each one absent
    from it is revoked and `Fenced` is sent;
  - if the incarnation differs, the relay restarted or the room emptied during the gap, and
    no pre-gap admission's continuity can be proved. Every pre-gap admission is revoked, and
    each present peer must join afresh with a new offer. The same holds when an entry
    arrives with no `Part` head since `Lost`, so the adapter fails closed against a relay that predates R1;
  - new peers in the snapshot are admitted as new identities. Then `resume(room, Signaling)` is called.

  Revoking every pre-gap session on any loss would also be sound. It is not the end state:
  the relay change costs one 16-byte incarnation, one revision counter and one flag per Part,
  the Hirsel room client (F1) and the SDK (F2) already read the head, so no consumer migrates, while a blanket revoke would force every
  participant in the room through a new ICE and DTLS handshake on every reconnect of the
  service's room session. The proof keeps an unchanged member's media flowing across a gap
  and still fails closed whenever continuity is not proved.
- **Refusals.** A `Signal` the router refuses is answered `Refused(code, request)` to the sender.
  Subscription, retarget and unsubscribe refusals identify the operation and publication ID.
  Offer and answer refusals carry the version, admission refusals carry `ForJoin`, and
  automatic publication failures carry the offered section. `OtherSignal` covers messages
  without a request identifier. A malformed `M` never reaches the adapter, because the
  room's codec check refuses it first.
- **Departures.** A publication lives as long as its owner's admission. When an admission
  ends (its `Left`, its absence from the snapshot that ends a loss, or a refused re-offer
  or session `Shut` that sends the seat to rejoin), the adapter drops each of
  its publications. It sends `Unpublished(id)` to the room once per publication, and frees
  the section each subscriber held for it. The revoke ends the subscribers' down-tracks on
  every unit, and it runs before any later `Subscribe` in the control order, so a freed
  section is never shared by two tracks. `PeerLimits.down_tracks` bounds a session's live
  down-tracks, not the tracks it has ever held: an ended track's slot is taken by the next
  one, and a re-offer names no SSRC for a section whose track ended. Ending a track ends
  its media, RTX and FlexFEC SRTP send streams (`end_send`, SRTP-3) and its sender
  reports, so the session's SRTP bound of three streams per down-track plus two counts
  live tracks too. Law W33. An `Unsubscribe` of a
  publication the peer does not hold, because it was never subscribed or its owner left,
  is already done and changes nothing; it is not refused, since a client that hears
  `Unpublished` and unsubscribes is racing nothing. mediasoup closes each consumer when its
  producer closes (`producerclose`), and LiveKit removes every subscriber's down-track when
  a published track closes (`MediaTrackReceiver.Close`); both free the subscriber's
  transceiver for reuse.
- **Joining peers learn the room's publications.** At admission, after `Servers`, the
  adapter sends the new peer alone one `Published(peer, id, kind, encodings)` for each live
  publication (`ToPeer`), as LiveKit's join response lists the other participants and their
  tracks. A publication made later reaches it in the room's `Published`. A client keys
  publications by id, so an id it hears twice is one publication.
- **Offer size.** An offer travels in one room message, and the adapter refuses
  offers longer than `signal.OFFER_MAX` (32,000 bytes, RTC-1's `TooLarge` bound). It
  answers such an offer `Refused(11, ForOffer(version))` before any build. `MESSAGE_MAX` (32,768) is not raised
  for SDP. Clients can bound offers by choosing codecs and limiting receive sections.

See the [Runner room protocol](../../core/programs/runner/RUNNER-SPEC.md) and the [roster identity law](../../core/programs/runner/runner_owner_laws.hirsel).

**Strict firewalls.** Media units listen on UDP only. A browser that cannot reach them over
UDP uses TURN over TCP or TLS on 443 with a UDP relay ([turn.md](turn.md) TURN-2). The relay is
a sibling place on the same host, so a relayed browser reaches a unit as an ordinary UDP
source, authenticated by ICE and DTLS like any other (TURN-8). Signaling mints the TURN
username and password beside the ICE credentials (TURN-5), at admission and before any
offer, since a relay-only browser gathers no candidate without them. The adapter sends them
to the admitted peer alone as `Servers(username, password)` (`ToPeer`); the TURN URLs are the
deployment's and fixed (TURN-11). The ICE ufrag and password minted with them go into the
answer. A revoke also reaches the relay (TURN-9), outside RTC-7's acknowledgement: the fence
already drops the epoch's packets on every path. The wiring (one `RelayPlan` for both places,
the subject derived from the admission identity, the forwarded `RelayRevoke`) is
[TURN-7](turn.md#turn-7-the-relay-server). Passive ICE-TCP is outside this profile.

## RTC-9: Recording

`media_record` (core/programs/media_record, its README is the package text)
records a room's publications to files. It is a virtual down-track: a media
unit with no PeerSession. Its seats are participants admitted with the
recorder's unit as home, and it records what they subscribe to.

- **A unit like the others.** The recorder applies the accepted control
  order to a `router.Observer` and answers with its `Ack` (RTC-5). Starting
  with a current Observer opens the files for its existing down-tracks.
  Retarget discards the old target's buffered media. Unsubscribe finishes
  and closes the file. Home units post it the
  plaintext `Media` of each publication it subscribes to (fan-out step 3),
  and the publishers' `Sender` reports. It posts each down-track's
  `Wanted` mask and its `Key` requests to the home unit (RTC-6). It holds
  no ICE, DTLS or SRTP state and sends no RTP.
- **The fence.** RTC-7 applies unchanged. Step 4 drops a `Media` or
  `Sender` message of a fenced generation, or of a suspended room, when it
  is taken. Step 3 removes the down-tracks. Before it acknowledges, the
  recorder drops what those tracks buffer and closes their files. So once
  `revoke` returns, no frame of the fenced participant lands in a file.
  The first suspension cause drops the room's buffered frames. Recording
  stays paused until every cause clears.
- **Frames and time.** Each recorded encoding has one `rtp_jitter` buffer.
  Frames are placed on one timeline from the sender reports (rtp_jitter
  `sync`), whose zero is the recording's first frame. Each file's times
  rise.
- **Loss.** On a gap, a video track asks the home unit for a key frame
  (`Key(why: Loss)`, coalesced into one PLI or FIR upstream) and drops
  non-key frames until the next key frame.
- **Files.** One per down-track, never transcoded: Ogg Opus, WebM for VP8,
  VP9 and AV1, and fragmented MP4 (`avc3`) for H.264.

The laws are the package's: real FFmpeg frames through each codec's RTP
packetization, against the frames sent and the sender reports. ffprobe and
ffmpeg decode the files in `test-vectors.sh`.

## RTC-10: Pooled rooms

RTC-10 serves many rooms from one shared pool of units and one fixed set of ports.

### Shape

```hirsel signatures webrtc_sfu/signal_pool
// module signal_pool
pub type PoolLimits {
    units: u16,
    unit_bytes: u64,
    rooms: u32,
    sessions: u32,
    inflight: u16,
    media_take: u32,
    room_pps: u32,
    open_pps: Option[u32]
}
pub type RoomName: key = RoomName(Inline[u8, 32])
pub type PoolOrder[M]: send = Open(name: RoomName, dial: runner.room_client.Dial, limits: router.RoomLimits, embed: Embed[M]) | Close(name: RoomName) | AttachBridge(name: RoomName, max_frame_bytes: u64) | DetachBridge(name: RoomName) | AttachCascade(name: RoomName, home: bool, term: u64) | DetachCascade(name: RoomName)
pub type PoolReport: send = Opened(name: RoomName, room: peer.RoomId) | Refused(name: RoomName, why: PoolRefusal) | Occupied(name: RoomName, room: peer.RoomId) | Empty(name: RoomName, room: peer.RoomId, idle_ns: u64) | Closed(name: RoomName, room: peer.RoomId, why: CloseWhy) | BridgeAttached(name: RoomName, room: peer.RoomId) | BridgeDetached(name: RoomName, room: peer.RoomId) | BridgeRefused(name: RoomName, why: PoolRefusal) | CascadeAttached(name: RoomName, room: peer.RoomId) | CascadeDetached(name: RoomName, room: peer.RoomId) | CascadeRefused(name: RoomName, why: PoolRefusal)
pub type PoolRefusal: send = Rooms | Bytes(unit: u16, need: u64, free: u64) | Exists | Limits(router.RouterError)
pub type CloseWhy: send = Asked | Fault(router.RouterError)
```

```hirsel signatures webrtc_sfu/signal_serve
// module signal_serve
pub type Pool[M] {
    tasks: Tasks,
    net: Net,
    clock: Clock,
    random: Random,
    binds: List[Addr],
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
    empty_idle_ns: u64
}

pub fn serve_pool[M: codec + send](take p: Pool[M]) -> Result[(), ServeError] waits
pub type RoomCost {
    replicated: u64,
    per_session: u64,
    per_remote: u64,
    control: u64,
    bridge: u64,
    cascade: u64
}
pub fn room_cost(limits: router.RoomLimits, session: peer.PeerLimits) -> RoomCost
```

`serve` becomes `serve_pool` with one `Open` already queued: the single-room service is a
pool of one room, and there is no second entry point to keep (`/wholehog`). The application
sends `Open`, `Close`, bridge, and cascade orders on `orders` and reads `PoolReport`s. `RoomName` is the
application's name for the room, 32 bytes, opaque to the pool. The pool keeps one
`Adapter[M]` and one `room_client` membership per open room on the control unit (unit 0). `relay` is the TURN relay link every room mints its credentials from (TURN-11).
`Pool.cascade` attaches the cascade distribution adapter ([SFU cascade](sfu_cascade.md) CAS-2, CAS-6).

**Accepted-state projection.** `router.Router` owns routing and admission policy.
Unit 0 orders each room's changes by sequence. A virtual unit applies a change after its
first unit accepts it, including the publication shape returned by the publisher's home.
`router.Observer` retains the virtual unit's down-tracks with their subscriber generation
and target, the publication's owner generation, home and shape, the room's fence table,
suspension causes and lease. Revokes, leaves and closes remove all matching down-tracks.
A late attachment reads the post-change projection at the latest sequence, then follows
later orders. The projection rejects stale orders on a live room and fences absent rooms.

```hirsel signatures webrtc_sfu/router_observe
// module router_observe
pub opaque type Observer
pub fn new_observer(home: u16) -> Observer
pub fn observer_sequence(o: Observer, room: peer.RoomId) -> Option[u64]
pub fn observer_apply(mut o: Observer, room: peer.RoomId, seq: u64, c: Change) -> Result[Answer, RouterError]
pub fn observer_downs(o: Observer, room: peer.RoomId) -> List[DownInfo]
pub fn observer_publication(o: Observer, room: peer.RoomId, p: PublicationId) -> Option[PublicationInfo]
pub fn observer_fenced(o: Observer, room: peer.RoomId, who: peer.Gen) -> bool
pub fn observer_routing_allowed(o: Observer, room: peer.RoomId, now_ms: u64) -> bool
```

**Virtual door.** A `VirtualUnit` has a control inbox, a media inbox and a doorbell.
Virtual doors follow the session-eligible units in `units.Doors`. The 64-door limit
includes Unit 0 and every configured virtual door (`Pool.bridge` and/or `Pool.cascade`):
a pool with one virtual door supports 1 to 63 session-eligible units, and a pool with both
supports 1 to 62. The primary and fallback session-home searches use only session-eligible
indices. Virtual subscriptions and remote publications (`Change.PublishRemote`,
`Origin.Remote(via)`) are validated on Unit 0 before they enter the accepted order. Each
virtual unit answers at its own fence point with an `Ack`. It receives `router.Carried`
media/layers/keyframe/SR messages and sends `Carry.Wanted`, `Carry.Demand`, `Carry.Key`,
`Carry.RemoteMedia`, and `Carry.Sender`.

**Bridge lifecycle.** With `Pool.bridge`, the bridge task and its doors start
with the pool. `AttachBridge` reserves the room's attachment bytes on the bridge virtual
unit and admits one virtual subscriber seat in that room. The seat counts against
the room's participant and id limits. The pool installs the attachment at the
live room's latest sequence and subscribes the seat to the base encodings of
existing and later publications through the control order. The bridge offers
only installed down-tracks. A duplicate attachment returns `Exists`. A frame
limit above the bridge configuration returns `Limit` at installation. On
installation failure the pool removes the seat and refunds the reservation.
`DetachBridge` waits for the bridge's socket fence, removes the seat and refunds
the same reservation. `Close` waits for the normal room fence and refunds both
the attachment and projection. Replies carry the room incarnation and request
serial.

**Cascade lifecycle.** With `Pool.cascade`, the cascade virtual unit task and its doors
start with the pool (`cascade.start_cascade`), and `Open` reserves `observer_room_bytes`
on the cascade virtual unit's ledger. `AttachCascade` reserves `RoomCost.cascade`
(`cascade.cascade_room_cost`) on the cascade virtual unit's ledger (refusing `NoParticipant`
when `Pool.cascade` is absent, `NoRoom` when the room is not open, `Exists` on duplicate
attach, or `Bytes` when the cascade unit lacks space) and sends `Control.CascadeOrder` to
the cascade door. `DetachCascade` discards staged packets and queued link datagrams,
clears cascade demand, purges repair histories, and refunds the reservation on
`CascadeAck`. `Close` waits for the normal room fence and refunds both attachment and
projection. `Change.Revoke` reserves a fence slot for an absent participant id up to
`RoomLimits.ids` so cross-node fence tables and revokes hold before rejoin, and
`Change.SetLease` updates each unit's room lease deadline and purges expired outbox entries.

**Room occupancy and empty-room reclamation.** Unit 0 tracks each serving room's non-service
seat count (`signal.room_peers`, excluding the service's own `you`/`former` peer numbers).
`ServiceTiming.empty_idle_ns` (30 s in `DEFAULT_TIMING`; configurable via `signal.empty_idle`
on sans-IO `Rooms`) sets how long a room must remain continuously empty before
`PoolReport.Empty(name, room, idle_ns)` is emitted once. When the first peer joins a newly
opened room, or a peer joins after `Empty` was reported, `PoolReport.Occupied(name, room)` is
emitted; a peer joining during the grace period before `empty_idle_ns` cancels the timer
without emitting `Empty` or a redundant `Occupied`. Occupancy transitions pause while a room
is suspended for signaling loss (`Lost`) so a gap never raises a false `Empty` before a
recovery snapshot proves the roster. Callers reclaim an idle room with `PoolOrder.Close(name)`
(`signal.close_room`), which runs the normal `Close` fence and refunds every unit's ledger
reservations back to baseline, reporting `Closed(name, room, Asked)`.

**Internal room ids are never reused.** `Open` draws the room's `RoomId` from a pool-wide
counter that only rises, and `Opened` reports it. Closing a room and opening one with the
same name gives a new `RoomId`. Every `Tag`, every cross-unit message, every fence table and
every 5-tuple row names the `RoomId`, so a message, a queued datagram or a late `RepairReply`
of a closed room can never be taken as the new room's: it names a room no unit has open, and
the router drops and counts it (`stale`). Without this rule, a reopened room's adapter would
hand out ids and epochs from 1 again, and a `Media` message posted before `close_room` and
taken after the reopen would match a new admission's `(id, epoch)`, which RTC-7 promises
never happens (law W35).

**Every key carries its room.** Ids and epochs are dense per room (RTC-8, Identity), so
`Gen(id, epoch)` alone names a participant only inside one room. Each key that is a `Gen`
alone gains the room: `units.Event.Offer` and `units.Event.Shut` carry a
`Participant` (room and `Gen`), `units.Event.Layers` carries the publication's room, and the
control unit routes each `Event` to its room's adapter by that room. `PublicationId` stays
pool-wide (`router.next_publication` is one counter on the control unit), so publication ids
never collide across rooms either. The build greps every `Gen`-keyed table and message in
`webrtc_sfu` and either adds the room or states in a comment why one room is implied.

### Sizing and admission

A room's memory is fixed when it opens (RTC-5 Bounds): `room_cost(limits, session)` answers
two exact numbers from the same sizes the router allocates with:

- `replicated`: what **every** unit allocates for the room at `open_room`: the room record,
  the fence table (`ids` entries), the roster rows, the publication table
  (`publications` × `participants` rows with their wanted masks);
- `per_session`: what one admitted participant's home unit allocates: one PeerSession at
  `session` (`PeerLimits`: sections, down-tracks, RTX history, pacer), its publications'
  ingress RTX rings (`floor(rtx_bytes / 1500)` slots of 1,500 bytes, home unit only) and RED
  rings, and its down-tracks' rewrites, histories and FEC groups. A down-track on a unit
  other than its publisher's home also holds that publication's RED ring there, which the
  join that subscribes charges to that unit.
- `per_remote`: what one down-track on a unit other than its publisher's home adds there: the
  publication's RED ring on that unit, and the pacer headroom for the `Shared[Bytes]` the
  home unit's fan-out hands it, up to the pacer's bound (RTC-5 step 3). A `Shared` buffer is
  charged to the unit that allocated it until its last reference drops, so a remote
  down-track's headroom is the bound on references it may hold, not a share of the buffer;
- `control`: what the room holds on unit 0: its `Adapter[M]`, its `room_client` membership
  and that task's channels, and its pending `Build`s, each up to the room's bounds;
- `bridge`: the optional MoQ attachment's layer records, bounded RTP jitter windows,
  frame budget and depacketization scratch ([MoQ](moq.md) MOQ-8). The unattached
  room's projection has its own reservation on the virtual unit;
- `cascade`: per cascade link the room is attached to, the link's room state
  ([SFU cascade](sfu_cascade.md) CAS-6), else 0.

`room_cost` is computed from the same constants the allocations use, never from a table of
estimates, and law W34 checks it against the charges the units actually record. `signal.room_cost` prices each term from the router's, the session's and the
adapter's allocation bounds (each `rtp` constructor has a `*_heap` price beside it).
The session's DTLS transport sets its MTU, timers, message width and ahead window.
The room ledger reserves its receive-side handshake budget as part of `per_session`.
The service checks the configured MTU and message width against the media unit's grant
before binding. The peer's repair profile sizes the RTP history and TWCC logs from the
packet rate and retention interval, and the codec counters from the feedback interval.
The default retains one second at 1,024 packets per second and sends feedback every 50 ms.
The service derives its ingress RTX ring from the same packet count. Each session
unit's ledger starts at `unit_bytes` minus the fixed unit cost (`units.fixed_bytes`
plus `signal.serve_bytes`). Open reserves `replicated` on each of those units and
`control` on Unit 0. Sessions and remote down-tracks reserve their own terms.
The bridge and cascade virtual doors' ledgers start at their grants less their sockets,
inboxes, work buffers and configured transport budgets. Open then reserves each room's
Observer projection on every configured virtual door. `AttachBridge` reserves
`RoomCost.bridge` on the bridge door and `AttachCascade` reserves `RoomCost.cascade`
on the cascade door. `signal.room_cost` has zero optional attachment terms.

**The fixed cost.** `units.fixed_bytes` is the unit's control and media
inboxes at their byte budgets, its outbox, its receive, batch and slot buffers, the socket's
slots, and `router.pool_bytes`: the router's pool-wide row lists, which `router.reserve_pool`
allocates at exactly their bounds (`list.with_capacity`) before the unit serves any room.
`MediaQueues` sets the ingress and egress packet and byte limits and the socket's
capture envelope. The deployment sizes a media queue for at least one receive batch
per homed session. NET-16 slot metadata is added to the admitted datagram width.
Control messages reserve a typed inline slot each. Shared Opus parameters keep the
charge of the unit that allocated them.
The bounds (`router.pool_bounds`) are `rooms` rooms, up to `units × sessions` seats
subject to the `u16` participant field per room, and `sessions` members, parked sessions
and 5-tuple rows on each unit. Unit 0 admits a participant once its session is reserved on
a ledger. A seat has at most `session.sections` publications, one per negotiated section,
and at most `session.down_tracks` down-tracks. The router enforces these together with
each room's own bounds. `replicated` prices only what is
per room beyond those rows (the fence table, top speakers, and each publication's
encodings and RED ring) and `member_bytes` only the ingress RTX rings. `signal.serve_bytes`
is a worker's roster and build inboxes, and unit 0's hello and finished inboxes and ready
channel. `serve_pool` refuses to start (`Router(Capacity(..))`) when a unit's fixed cost
exceeds `unit_bytes`. `control` includes the room client task's grant
(`ROOM_CLIENT_BYTES`).

**Left out of `room_cost`, each sized by input or by the application:**
a session's agreed SDP and section mids, ICE credentials, outgoing DTLS flights, SRTP state, and the
offer text a re-offer keeps until it is answered; the room client's Dial, Embed and
membership, and its entry and message channels (sized by the message type `M`); the
adapter's per-seat `sends` and `subs`, and its `jobs`, `answers`, `former` and `revokes`
queues; unit 0's `Ledger.held` and `Ledger.rooms` and `Rooms.served`; and a subscribe's
transient scratch. `PeerSession.used` keeps every SSRC the session draws.

**Reservations are linearized on unit 0.** Unit 0 keeps every unit's ledger, and reserves
from it before it posts any change that allocates: an `Open`, a `join`'s `Build` (reserved
when the `Build` is queued, refunded if the build fails or is discarded), a subscription that
adds a remote down-track. Workers only allocate what unit 0 has already reserved. So two
pending `Build`s can never both pass a check that only one fits, and the reservation, not the
allocation, decides admission.

- `Open` is admitted when the pool has fewer than `rooms` live rooms and every unit's ledger
  holds `replicated` plus `per_session` for at least one participant. Otherwise it is
  `Refused(Rooms)` or `Refused(Bytes(unit, need, free))`, and nothing is allocated. A room
  is never opened on some units and not others.
- A `join` is admitted on a home unit whose ledger holds `per_session` and whose live session
  count is below `sessions`. When no unit has room, the join is `Limit(sessions)` and the
  peer is answered `Refused` as any refused join is (RTC-8). Admission never evicts, and no
  cap is hidden: every refusal names its bound.

**Home units.** At `Open` the pool picks the room's **primary unit**: the unit with the most
free ledger bytes, lowest index on a tie. A participant's home is the room's primary unit
while it has room for the session, and otherwise the unit with the most free bytes. Packing a
room on one unit means one decryption and zero cross-unit copies for most of its fan-out
(RTC-5 step 3 runs only for spilled subscribers), and it keeps a hot room's work mostly on
one unit.

**Ports.** The pool binds `units` ports once. Every room's sessions advertise their home
unit's port, so the port count is fixed by the pool and not by the room count.

### The control plane

Unit 0 runs every room's adapter.

- **Per-room order, pool-wide window.** Each room's changes are applied in that room's
  order on every unit, as RTC-5 requires. Changes of different rooms may be in flight
  together, up to `inflight` across the pool and one per room. Every unit takes control
  messages from one FIFO inbox, and the control unit posts each room's changes in that room's
  order, so each unit applies each room's changes in order. Ordering across rooms is not
  required, because no change names two rooms. Each order and acknowledgement carries
  `(room, seq)`, and `seq` counts per room.
- **Room clients off the turn loop.** Each room's `room_client` runs in its own task, which
  makes the blocking calls (`join`, `rejoin`, `send`, `close`) and posts what it receives to
  unit 0 on the room's channel, marking the room in unit 0's **ready set**. Unit 0 never
  blocks on a room client and never polls an idle one: each control-unit turn it takes only rooms
  in the ready set.
- **Admission policy.** The current scheduler admits pending changes from ready rooms in
  round-robin order, starting after the room served first in the previous turn, until
  `inflight` is reached. A room with a backlog never takes a second slot while another room
  waits for one.
- **Inboxes are sized, and a full one is handled.** Each worker unit's control inbox holds at
  least `inflight + rooms` messages, which is every change that can be in flight to it at
  once (one per room plus a fence slot per room), and unit 0's inbox holds at least
  `(units − 1) × (inflight + 2 × rooms)` messages: those acknowledgements and one room fault
  per room from each worker (Fault containment). Both are sized at pool start from
  `PoolLimits` and charged to the fixed per-unit cost. A post that still finds an inbox
  `Full` is never ignored: the change stays pending in its room's order and is posted again
  next turn, and the room's fence waits for it. An inbox overflow is not a pool fault
 .
- **Revokes first.** A pending `Revoke`, `Suspend` or `Close` of a room is admitted before that
  room's other pending changes, and a slot is held for it when every slot is taken: `inflight`
  is the window for other changes, and fence changes may exceed it by one per room. A fence
  therefore waits at most for its own room's change in flight, never for another room's
  backlog.

### Isolation

The pool isolates rooms against **outside input and load**: another room's peers, its
signaling, its publishers' rates and its subscribers' estimates. It does not add mechanisms
that guard against the router itself being wrong. A bug in the router is fixed in the router
(host rules, "trust our own implementation").

1. **Memory.** A room only ever allocates within its `room_cost`, reserved at `Open` and at
   each join. One room's growth is refused at its own bounds (`Limit`) and never takes memory
   another room was admitted with (W34).
2. **Fault containment, in three tiers.** Each `RouterError` has one scope:
   - **Peer.** A `PeerError` of one session, or a re-offer the room's bounds refuse, ends only
     that peer, as RTC-8 already answers a refused join or re-offer. The room runs on.
   - **Room.** An error in the room's shared state is that room's fault. It is reported in
     the room's `Event`s, and the control unit closes the room with the same fence as
     `Close`, reporting `Closed(name, room, Fault(e))`.
   - **Pool.** Only errors with no room end the pool: the socket's and a failed spawn. A full
     control inbox is not one (the control plane above).

   Error scopes. `router.deliver` (a unit's datagram): a `Peer` error of the
   session, or `NoParticipant` for a row whose session has gone, drops only that datagram;
   any other error of `receive` or of keeping the row (routing, allocation, a restarted
   stream, the row table's `Capacity`) is the room's fault. `router.accept` (a media-inbox
   message, taken or held): a `Peer` error drops only that message; any other is the
   room's fault. A re-offer the room's bounds refuse raises `Shut`, and the adapter
   revokes that peer, which rejoins (RTC-8). A unit's own receive slot that cannot grow
   (`Capacity`) ends its `turn`, and so the pool. A room's fault holds the room on the
   unit that raised it as a suspension does, under its own cause, from that turn, and is
   raised once per unit: a worker sends it to unit 0 with its acknowledgements
   (`Control.Fault`), which are retried, never dropped, when unit 0's inbox is full.

   **Closing is a fence.** `router.Change` gains `Close(room)`, applied at each unit's fence
   point like a revoke. A unit applying it removes the room's sessions, down-tracks and
   rows, drops the room's sessions parked for a `Build` (`r.parked`), and treats every queue
   entry and message of the room as dead. RTC-7's tag check `dead(r, t)` answers `true` for
   any tag whose room the unit does not have open, so the uncommitted suffix of a partial
   `udp_send` and every message posted before the close are purged, not sent.
   A `Build` still queued
   for the room is discarded when taken and its reservation refunded. A `revoke` or
   `suspend` in flight when its room faults returns `Ok(())` once the `Close` fence has
   completed, because a closed room routes nothing.
3. **Signaling.** Each room has its own room client membership. A `Lost` suspends only its own
   room (RTC-8), and its rejoin backoff is its own. One room's relay session failing leaves
   the others' media and control running.
4. **Ingress rate.** Each publisher session may deliver at most `room_pps` media datagrams
   per second to routing, measured by a token bucket of one second's depth. A datagram is
   classified first (RTC-3): STUN, DTLS and RTCP are not counted. An SRTP datagram is
   debited from its session's bucket only **after** SRTP authentication succeeds, so a
   datagram spoofed from a publisher's 5-tuple, which fails authentication, cannot spend the
   publisher's budget, and W19 holds unchanged. An authenticated datagram over the rate is
   dropped before routing and counted (`over_rate`) per room. RTC-5 Bounds already cap a
   room's down-tracks, so a room's fan-out work per turn is at most `room_pps` × its largest
   publication's down-tracks per second. Authentication itself is bounded per unit, not per
   room: with `open_pps` set, a unit attempts at most that many SRTP opens per second across
   its sessions, and drops and counts (`over_open`) the rest before decryption; that cap is
   part of the shared pre-authentication pool (item 6), not of a room's isolation.
5. **Media inbox.** A unit takes at most the configured `media_take` messages per
   media-unit turn. The current scheduler routes the per-room queues round-robin,
   using the same share of the take budget for each ready room before another
   round. Leftover messages carry forward ahead of new messages. An inbox or
   room queue overflow drops the message and increases the unit's `full` counter.
6. **What is not isolated: before authentication**. The receive pool of a unit's port (NET-16 `slots`) is shared by
   every room homed there, because a datagram's room is known only after its 5-tuple
   lookup. An unauthenticated flood at a port slows every room on that unit, as it slows a
   one-room service. Pre-authentication cost stays bounded per datagram: STUN without a
   matching ufrag gets no answer, and DTLS without a known 5-tuple gets no state (RTC-3).
   Per-source limits belong to the TURN relay and the host's firewall, not to the router.
   The line is authentication: before it, a unit's receive pool and `open_pps` are shared by
   its rooms; after it, items 1 to 5 isolate each room. NET-16 gains no per-room receive
   quota.

**Fence latency.** The pool supplies RTC-7's bounded-turn assumptions. The receive poll deadline
uses `idle_poll_ns`, with a default and ceiling of 50 ms. A media-unit turn takes at most one `udp_recv` batch (`slots` datagrams),
`media_take` media messages, and the control messages of at most `inflight` plus
`rooms` calls, with each call bounded by RTC-5 Bounds.

### Pooling laws

- [Room and pool laws](../../core/programs/webrtc_sfu/pool_laws.hirsel)
- [Pool admission laws](../../core/programs/webrtc_sfu/pool_admission_laws.hirsel)
- [Pool limits and costs](../../core/programs/webrtc_sfu/pool_cost_laws.hirsel)
- [Pool fault laws](../../core/programs/webrtc_sfu/pool_fault_laws.hirsel)
- [Pool authentication-rate laws](../../core/programs/webrtc_sfu/pool_rate_laws.hirsel)
- [Pool signaling laws](../../core/programs/webrtc_sfu/pool_signal_laws.hirsel)
- [Nightly 200-room scenario](../../core/programs/webrtc_sfu/nightly/run.py)

## WebRTC build laws

- [WebRTC law declarations](../../core/programs/webrtc_sfu/hirsel.hcfg)
- [WebRTC browser qualification runner](../../core/programs/webrtc_sfu/service/run.py)
- [Browser fixtures and scenarios](../../core/programs/webrtc_sfu/service/n1.mjs)
- [SRTP ingress and path-move laws](../../core/programs/webrtc_sfu/ingress_laws.hirsel)
- [Probe and bandwidth laws](../../core/programs/webrtc_sfu/probe_laws.hirsel)
- [Clear-range routing laws](../../core/programs/webrtc_sfu/e2ee_laws.hirsel)

The steady-state fan-out path allocates nothing per forwarded packet.

## Router and signaling rules

- **Repair ring.** A publication's ring has `floor(rtx_bytes / 1500)` slots of 1500 bytes,
  reserved at `publish`. A packet longer than a slot is not kept, so a NACK for it misses
  and counts `ring_misses`.
- **Rebind.** `rebind(who, from, to, target)` moves `who`'s down-track for `from` onto `to`.
  The track keeps its section, SSRCs, sealers, history and `Rewrite`, so `to` is one more
  source switch (RTC-6): `to`'s layer is pending, its keyframe is asked for at once, and `from`
  forwards until that keyframe arrives. It refuses `NoPublication` when `who` has no down-track
  for `from` or `to` is gone, `Exists` when `who` already has one for `to`, and
  `Peer(Sdp(AnswerMismatch(section)))` when the section agreed no format for `to`'s codec.
  Until the switch, the down-track keeps both publications' H.264 parameter-set state, and a
  repair looks in both rings. Unpublishing either one settles the down-track on the other.
- **SRs across a rebind.** RTP-11 projects a switch through two SRs only when they come from
  one sender clock, and the caller vouches for that. Only one publisher's own SRs share a
  clock, so the router presents a pending publication's SRs to the down-track only when the
  same participant publishes the current one. Across publishers, the switch uses the arrival
  rule.
- **Collision restart.** After a collision (RTC-4), the session queues the down-track
  (`peer.collided`). The router drains that queue after each `peer.receive`. It clears the
  down-track's parameter sets and any rebind in flight, then applies its target again, which
  asks for a keyframe. The fresh `Rewrite` starts at a random sequence number and timestamp,
  so the new SSRC's stream begins at that keyframe.
- **Pacer.** Each session has one RTP-10 pacer of `pacer_packets` slots. Every packet to
  the subscriber on a section that agreed TWCC goes through it. A section without TWCC
  feeds no estimate, so the 300 kbps start rate would hold for good: its packets go
  straight to `out`, as RTC-5 step 2 allows. Paced packets go as media on the track's class (Audio, which leaves
  whatever the debt, or Video) and RTX repairs as Retransmit. Each slot owns a 1500-byte
  payload buffer, reserved at `open`, so pacing allocates nothing. A queued entry holds the
  payload as the leg sends it (descriptor rewritten, an RTX repair's OSN first) and the
  header fields. The header, with the next transport number of the session's TWCC
  (RTP-8), is written when the pacer lets the packet out, and then the packet is sealed.
  The rate is 2.5 times the BWE target (libwebrtc's pace multiplier), raised so a queue
  drains within 2 s. A packet the full pacer refuses is dropped and counted `paced`. Its
  outbound number stays used, so the subscriber's NACK repairs it from the history. The
  session drains its pacer after each push and at each `poll`, and `poll`'s wake includes
  the pacer's next send. A let-out packet that cannot be queued (a full outbox) is dropped
  and counted `capacity`, and the drain goes on. `unpace` takes a down-track's entries out when the router ends
  the track and at a collision. An entry whose SSRC a collision has retired is dropped
  when it is let out. The pacer's `Probe` and `Pad` answers go out as RTC-6's probing
  padding on the session's first pad track, and nothing pads without one.
- **H.264 state per source.** RTP-11's `after_end` is a fact about a source, so the
  router keeps it per encoding: the newest index seen, its timestamp and its marker,
  moved only by a newer index and cleared when the stream restarts. Before any packet of
  the source is seen, a packet may start a unit. A down-track keeps one set of parameter
  sets and the source it sent them from; a packet of any other source is judged with
  only the sets it carries, since nothing of that source reached the subscriber since
  the last switch away from it. The first packet sent from another source clears the
  sets. W9 found the earlier per-leg state switching to a pending H.264 encoding one
  access unit late (2595).
  A structure-carrying descriptor older than the structure in use
  (a repair or reordered packet of an earlier keyframe) is dropped and counted
  `unparsed`.

- **Apply order.** A change is applied home unit first, then to the others. A change the
  home unit refuses goes no further. `Event.Fenced` is raised on the control unit once a
  revoke has returned.
- **Sessions.** An opened `PeerSession` is parked on its home unit (`units.park`), and
  `Admit` moves it into the room. An admission that is refused, for example `Fenced`,
  unparks the session, so a refused join holds nothing.
- **One outbox, no separate suffix.** A unit keeps one persistent outbox. `udp_send`
  commits a prefix, and the rest stays queued as the uncommitted suffix. A purge runs at
  `apply`, at the control drain and at `ready` (the send step). Every queued datagram's tag is
  rechecked there against the fence, so nothing can survive in a copy outside the queue.
- **Demux.** A unit resolves a datagram by its 5-tuple row, and a STUN check by its named
  ufrag among admitted members (`named`). Parked sessions are never consulted.
- **Messages.** `Media` carries the publisher's plaintext once per remote unit with a
  down-track of the publication, shared between those units. It carries the
  publication's speaking state and the encoding's measured rate. `RepairAsk` goes to the publication's home unit, and `RepairReply` comes back
  with the ring's payload. A unit counts each kind it takes (`UnitCounts`).

- **Masks start full.** Every encoding of a new publication starts published: the
  publisher sends all of them until the mask says otherwise, so a remote subscriber whose
  `Wanted` is still in flight sees no gap. The pause delay counts from the first check that
  sees the union empty: a `Wanted` taken, a packet of the publication, or a poll.
- **Per-unit union.** The home unit keeps one bit per unit for each encoding. A unit
  sends `Carry.Wanted(unit, mask)` only when its local mask changed, and the home unit
  replaces that unit's bits. `Carry.Layers` takes a published change from a home unit
  that is not unit 0 to the control unit, which raises `Event.Layers`.
- **Rates.** The home unit measures each encoding over 1 s windows on a grid from the
  publication's first packet: the plaintext bytes up to the payload end of each fresh media
  packet (not repairs), times 8. A window that closes sets the rate of each encoding that had
  packets in it, so a paused encoding keeps its last rate. Each `Media` message carries its
  encoding's rate (planned where known, else measured) and the publication's dropped set
  to the remote units; there is no separate rate or allocation message. A window that
  closes also counts, for each published encoding that had no packets in it, a window
  toward its stop (Dropped streams, above); its next packet resets the count. Before the
  first window closes no encoding is measured and each costs 0, so a down-track is lowered
  only once its rates are known.
- **Effective target.** A lowered video target is `Layer(e', s, t)` with the target's own
  `s` and `t`. Audio's effective target is its target. A held audio down-track keeps its mask
  bit, so the gate never pauses a publisher's audio. Allocation runs on every poll for every
  local member, which covers a single unit's unsubscribe, leave and revoke and a moved
  estimate.
- **Scores.** Durations are counted in RTP ticks at the publication's clock rate, so 400 ms
  is 19,200 ticks at 48 kHz. The first packet, and the first after an 800 ms expiry, adds no
  duration. A packet without the level extension counts as level 80 when it carries audio
  payload and as level 127 otherwise. An expiry resets the whole window, not only the score.
- **Speakers.** Ticks fall on multiples of 400 ms of the router clock and are armed only
  after a score changed. `count` is the number of entries in `top`. Each entry is one
  publication, named by its owner's participant ID. Equal score and participant fall back to
  the lower publication ID.
- **Opus.** An Opus down-track that the gate releases asks for no keyframe.
- **Fence.** `Wanted`, `Layers` and `Score` carry the publisher's generation. `Score`
  carries the murmur beside the score, so a remote unit's gate fills the same free slots. A message
  whose publisher is fenced or no longer owns the publication is dropped and counted
  `stale`. The state lives in `Publication` and `Down`, so leaving a seat or ending a
  down-track removes it.

The seat keeps the initial offer version and SHA-256 digest. A matching retry while
  building or admitting shares the in-flight build. Once live, the seat replays the original
  answer SDP byte for byte. It retains at most `OFFER_MAX` answer bytes for this admission.
  A different version or SDP on an occupied seat is refused with `Exists` under the incoming version.
- **Ending an admission.** An admission with no session is fenced at once. One whose
  session is being built is admitted and revoked when the build reports. Otherwise
  `Revoke` is queued, and `Fenced(peer, epoch)` goes to the room when `Event.Fenced`
  says the fence holds, or at once if the router had nothing to fence.
- **Signals.** A `Candidate` or `EndOfCandidates` changes nothing, because the server is
  ICE-Lite (RTC-3). `Subscribe` takes the peer's first free send section of the
  publication's kind, and is refused `Limit` when there is none. On router success the
  subscriber alone receives `Subscribed(publication_id, section, mid, generation)`. The
  section is the zero-based SDP media index, the MID is its negotiated token in bytes,
  and the generation is the subscriber's admission epoch. A pending or active subscription
  to the same publication is refused with `Exists`. A section is free again
  once its publication's owner departs (RTC-8 Departures). `Unsubscribe` of a publication
  the peer does not hold changes nothing and is not answered. A server-only signal from
  a peer is answered `Refused(0, request)`. Otherwise a `Refused` code is the `RouterError` tag,
  counted from 1 (`signal.code`).
- **Loss.** `Lost` puts `Suspend` ahead of every waiting call and drops a waiting resume.
  Every `Message` from then until resume is answered `Refused(Suspended, request)`. The comparison
  runs at the `PartEnd` of the first Part with `snapshot` set. A stale snapshot leaves the
  room suspended. Revokes are queued before the resume, so each fence holds on every unit
  before the room routes again.
- **Layers and Speakers.** `step` sends `Event.Layers(publication, mask)` to the publication's
  owner as `Layers(publication, mask)`, and `Event.Speakers` to the room as
  `Speakers(peers, count)`, each router id replaced by its seat's peer number. `Speakers`
  carries a `List[u64]`, because `Inline` is not `codec`.
- **Re-offer.** After the collisions one `peer.receive` found, the home unit makes one
  re-offer (`peer.reoffer`): every section a down-track sends on names the track's
  current SSRC and RTX SSRC (`a=ssrc`, `a=ssrc-group:FID`), at the next origin version,
  which is also the `Offer` signal's version. It reaches the control unit as `Carry.Offer`
  (SDP in the packet) and `Event.Offer`, and the adapter sends it to the peer. The peer's
  `Answer` while a re-offer is in flight goes back through `router.answer_reoffer` to the
  home unit as `Carry.Answer`. Each carry is dropped if its participant is fenced. The
  answer is refused when no re-offer is in flight, when it names another version, or when
  it does not parse or match the offer (`sdp.accept_answer`). A peer's
  `Refused(code, ForOffer(version))` also refuses the matching in-flight re-offer.
- **Refused re-offer.** The home unit changes nothing and raises `Shut` (`Carry.Shut`,
  then `Event.Shut`). The adapter revokes the admission at its epoch, which closes the
  session on every unit, and sends `Fenced` once the fence holds. Until then the session
  runs on, so no unit holds a closed session. The seat then waits at the next epoch for the peer's fresh offer: that is the
  rejoin. A re-offer raised while the room is lost cannot be sent, so it is treated as
  refused. A media inbox that is full drops the carry, as it drops media. A dropped
  `Offer` leaves the re-offer unanswered, and a dropped `Answer` leaves it in flight.
- **Refused codes.** Code 0 is a signal the peer may not send. Codes 1 to 10 are the
  `RouterError` tags in declaration order: `NoRoom`, `NoParticipant`, `NoPublication`,
  `Fenced`, `Suspended`, `Exists`, `Limit`, `Unrepresentable`, `Peer` and `Capacity`.
  Code 11 is an offer longer than `signal.OFFER_MAX` (RTC-8 Offer size).
