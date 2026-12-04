# RTP and RTCP

The Hirsel package `rtp` uses the following wire profiles. The RFC numbers and
draft revisions identify the editions.

| Subject | Normative sections |
|---|---|
| RTP header, padding, SR, RR, SDES and BYE | [RFC 3550 §§5.1, 5.3.1, 6.1, 6.4–6.6, Appendices A.1–A.3 and A.8](https://www.rfc-editor.org/rfc/rfc3550) |
| SRTP packet index | [RFC 3711 §3.3.1 and Appendix A](https://www.rfc-editor.org/rfc/rfc3711#section-3.3.1) |
| Extension blocks and negotiation | [RFC 8285 §§4–6](https://www.rfc-editor.org/rfc/rfc8285#section-4) |
| MID, stream ID and repaired stream ID | [RFC 9143 §15.2](https://www.rfc-editor.org/rfc/rfc9143#section-15.2), [RFC 8866 §9](https://www.rfc-editor.org/rfc/rfc8866#section-9), [RFC 8852 §3](https://www.rfc-editor.org/rfc/rfc8852#section-3) |
| Audio level and voice activity | [RFC 6464 §§3–4](https://www.rfc-editor.org/rfc/rfc6464#section-3) |
| Video orientation | Basic CVO octet, [3GPP TS 26.114, edition 16.3.0, §7.4.5](https://www.3gpp.org/ftp/Specs/archive/26_series/26.114/26114-g30.zip) |
| RTCP demultiplexing and reduced-size feedback | [RFC 5761 §4](https://www.rfc-editor.org/rfc/rfc5761#section-4), [RFC 5506 §4](https://www.rfc-editor.org/rfc/rfc5506#section-4) |
| NACK, PLI and FIR | [RFC 4585 §§6.1, 6.2.1, 6.3.1](https://www.rfc-editor.org/rfc/rfc4585#section-6), [RFC 5104 §4.3.1](https://www.rfc-editor.org/rfc/rfc5104#section-4.3.1) |
| RTX and RED | [RFC 4588 §§4–5](https://www.rfc-editor.org/rfc/rfc4588#section-4), [RFC 2198 §§3, 5](https://www.rfc-editor.org/rfc/rfc2198#section-3) |
| Transport-wide sequence numbers and feedback | [draft-holmer-rmcat-transport-wide-cc-extensions-01 §§2–3](https://datatracker.ietf.org/doc/html/draft-holmer-rmcat-transport-wide-cc-extensions-01#section-2) |
| Congestion control | Delay-based model of [draft-ietf-rmcat-gcc-02 §5](https://datatracker.ietf.org/doc/html/draft-ietf-rmcat-gcc-02#section-5), with the detector, loss model and probing policy of RTP-9 |
| VP8, VP9 and H.264 payload descriptors | [RFC 7741 §4](https://www.rfc-editor.org/rfc/rfc7741#section-4), [RFC 9628 §4.2](https://www.rfc-editor.org/rfc/rfc9628#section-4.2), [RFC 6184 §§5.1, 5.7–5.8](https://www.rfc-editor.org/rfc/rfc6184#section-5.1) |
| AV1 dependency descriptor | [AOMedia RTP Payload Format for AV1](https://aomedia.org/specifications/av1/), [edition 1.0.0](https://api.github.com/repos/AOMediaCodec/av1-rtp-spec/releases/212954030), Appendix A |
| Video repair | Browser FlexFEC-03, single-SSRC short mask, [draft-ietf-payload-flexible-fec-scheme-03 §§4.2, 6.2–6.3](https://datatracker.ietf.org/doc/html/draft-ietf-payload-flexible-fec-scheme-03#section-4.2). RTP-14 specifies the mask indexing. |

RTP-3 uses the libwebrtc edition pinned by the
[Chromium 130.0.6723.58 dependency manifest](https://chromium.googlesource.com/chromium/src/+/refs/tags/130.0.6723.58/DEPS).
The [reference implementation's extension definitions at that commit](https://webrtc.googlesource.com/src/+/28b793b4dd275bf2b901b87e01c0ee8d4f5732fc/docs/native-code/rtp-hdrext/)
give the wire formats in the `README.md` files for `abs-send-time`,
`playout-delay`, `abs-capture-time` and `video-layers-allocation00`.

## Boundaries

`rtp` is sans-IO. Its caller supplies bytes, time and source identities. Each
operation returns bytes, a decision or the time of its next call. Replay with
the same inputs gives the same results. The package needs no clock, randomness,
keys or sockets.

The session authenticates incoming RTP and RTCP before any input can change
stream state. Stateless readers may inspect unauthenticated bytes. SRTP uses
RTP-1 to locate the clear header and RTP-2 to estimate the packet index.
Each state-changing RTP packet operation takes the authenticated extended index.
[DTLS and SRTP](dtls.md) own protection and replay. The caller obtains frame
facts from `media_bits`. The [forwarding service](webrtc.md) owns negotiation,
routing, subscriber authority, layer selection and revocation.

The profile excludes REMB, RTCP XR, APP bodies, SDES values other than CNAME,
RFC 6465 mixer audio levels, transport-cc v2 feedback requests, RFC 8888
feedback and FEC other than Opus RED and FlexFEC-03.

## Settings

Constructor arguments such as history age, NACK retry limits, log capacity,
pacing factor and rewrite depth belong to the caller. Pass the result of
`profile.read` to the pacer and to RED and FEC policy constructors.
The SFU supplies the profile through `PeerLimits.rtp_profile`. Each
constructor binds the effective policy for the lifetime of its state.

| Owner | Setting | Default |
|---|---|---|
| RTP-3 | Extension writer elements / total value bytes | 16 / 256 bytes |
| RTP-3 | Maximum allocation target rate | 1,000,000 kbps |
| RTP-5 | Restart dropout / misorder thresholds | 3,000 / 100 indices (RFC 3550 Appendix A.1 sample parameters) |
| RTP-9 | Arrival-group send interval / burst arrival interval / burst duration | 5 ms / 5 ms / 100 ms |
| RTP-9 | Trend window / smoothing coefficients (previous, accumulated) | 20 points / (0.9, 0.1) |
| RTP-9 | Detector count ceiling / gain count ceiling / trend gain | 1,000 / 60 / 4 |
| RTP-9 | Initial threshold / minimum / maximum / adaptation margin | 12.5 / 6 / 600 / 15 |
| RTP-9 | Overuse duration / minimum consecutive points | 10 ms / 2 |
| RTP-9 | Threshold fall / rise coefficient / update interval ceiling | 0.039 / 0.0087 / 100 ms |
| RTP-9 | Acked-rate window / minimum span | 500 ms / 150 ms |
| RTP-9 | Increase ceiling factor / stop margin / minimum increment | 1.5 / 10,000 bit/s / 1,000 bit/s |
| RTP-9 | Increase time ceiling / response allowance / additive gain | 1 s / 100 ms / 0.5 |
| RTP-9 | Frame rate / expected packet size ceiling / increase log factor | 30/s / 9,600 bits / 0.0769610411361284 |
| RTP-9 | Decrease interval floor / ceiling / unknown RTT interval | 10 ms / 200 ms / 100 ms |
| RTP-9 | Immediate decrease ratio / decrease factor | 0.5 / 0.85 |
| RTP-9 | Convergence weight / deviation distance / variance floor / ceiling | 0.05 / 3 / 0.4 / 2.5 |
| RTP-9 | Loss observation interval / window / weight decay | 250 ms / 15 observations / 0.9 |
| RTP-9 | Instant loss offset / bandwidth balance / minimum inherent loss / initial inherent loss | Q16 3277 / 100,000 bit/s / Q16 66 / Q16 655 |
| RTP-9 | Loss objective bias threshold / linear slope / linear divisor / log divisor | Q16 13107 / 500 / 5,000 / 50 |
| RTP-9 | Loss objective scale / Newton step | 1,000,000 / 0.75 |
| RTP-9 | Loss candidate increase / decrease factors | 1.02 / 0.95 |
| RTP-9 | Loss recovery interval / initial hold / hold ceiling / ramp-up interval / recovery floor / recovery factor | 300 ms / 300 ms / 60 s / 60 s / 5,000 bit/s / 1.3 |
| RTP-9 | Acked growth factor / held growth factor / hold comparison factor | 1.5 / 1.2 / 1.3 |
| RTP-9 | [Startup interval](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L10) / start loss ceiling | Configured interval / 0.1% of reported packets |
| RTP-9 | Probe rate factor / [packet minimum](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L12) / [duration](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L15) / [lifetime](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L17) / received fraction | 2 / configured / configured / configured / 80% |
| RTP-10 | Pacing factor | 2.5 in the SFU |
| RTP-10 | [`place.rtp.pacer.max_debt_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L30) | Debt interval |
| RTP-10 | Minimum probe size / probe sizing interval / queue drain interval floor | 200 bytes / 1 ms / 1 ms |
| RTP-13 | Maximum ring depth / maximum redundancy distance (`red.MAX_DISTANCE`) | 8 / 2 primaries |
| RTP-13 | [`place.rtp.red.rise_1`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L35), [`place.rtp.red.rise_2`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L37) | Rise thresholds |
| RTP-13 | [`place.rtp.red.hold_1`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L39), [`place.rtp.red.hold_2`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L41) | Hold thresholds |
| RTP-13 | [`place.rtp.red.dwell_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L43) | Redundancy dwell |
| RTP-14 | Longest protected packet (`fec.LONGEST`) | 1,400 bytes |
| RTP-14 | [`place.rtp.fec.slow_rtt_ns`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/profile.hirsel#L49) | Slow RTT threshold |
| RTP-14 | Positive loss boundaries for increased protection | 3, 13 (loss in 1/256 units) |
| RTP-14 | Keyframe group sizes by level, starting at zero | 8, 4, 2, 2 |
| RTP-14 | Base-layer group sizes by level, starting at zero | off, 15, 8, 4 |

## RTP-1: The fixed header

```hirsel signatures rtp/header
// module header
pub type Error = Short | Version | Csrc | Extension | Padding | Buffer | Index
pub type Block = NoBlock | OneByte(at: u64, len: u64) | TwoByte(at: u64, len: u64) | Opaque(profile: u16, at: u64, len: u64)
pub type Header { marker: bool, pt: u8, seq: u16, ts: u32, ssrc: u32, csrcs: u8, padded: bool, block: Block, end: u64, len: u64 }
pub type Fields { marker: bool, pt: u8, seq: u16, ts: u32, ssrc: u32 }
pub type WriteError = Full | Form

pub fn parse(pkt: Bytes) -> Result[Header, Error] noalloc
pub fn payload(h: Header, pkt: Bytes) -> Result[(u64, u64), Error] noalloc
pub fn csrc(h: Header, pkt: Bytes, i: u8) -> Result[u32, Error] noalloc
pub fn write(mut out: Bytes, f: Fields, w: View[ext.ExtWriter]) -> Result[(), WriteError] noalloc
```

`parse` returns a zero-copy header and its clear-text end. It checks the
following conditions in order against RFC 3550 §§5.1 and 5.3.1.

| Error | Condition |
|---|---|
| `Short` | The fixed header is incomplete. |
| `Version` | The RTP version differs from 2. |
| `Csrc` | The declared CSRC list exceeds the packet. |
| `Extension` | The extension header or its declared data exceeds the packet. |

RFC 8285 §4 identifies one- and two-byte blocks, including the two-byte
appbits. An unknown profile yields `Opaque`. The packet can be forwarded
without interpreting that block. Its range covers the elements after the
block header.

Only `payload`, on plaintext, checks the encrypted padding count. A missing,
zero or excessive count is `Padding`. Padding may consume the entire payload.
Header accessors check the supplied buffer length against `h.len` before
reading. A mismatch is `Buffer`. The caller supplies the original bytes if
several buffers have that length. A CSRC index outside the list is `Index`.
Every failed access stays in bounds and changes nothing.

`write` appends the fields and the RTP-3 extension block with padding and
CSRC count clear. It claims the whole header from `out`'s spare capacity
with `list.fill_within` and never grows `out`: less spare than the header is
`Full`. A form error or `Full` appends nothing. The fields and extension
values round-trip.

## RTP-2: Extended sequence numbers

```hirsel signatures rtp/seq
// module seq
pub type Index = Index(u64) | Before | Beyond
pub fn nearest(highest: i64, wire: u64, bits: u8) -> i64 noalloc
pub fn estimate(highest: u64, s: u16) -> Index noalloc
pub fn estimate32(highest: i64, t: u32) -> i64 noalloc
pub fn estimate24(highest: i64, r: u32) -> i64 noalloc
```

`nearest` uses the nearest cycle of RFC 3711 Appendix A, generalized to
16-, 24- and 32-bit counters. An exact half-range tie stays in the current
cycle. The first RTP packet starts at its sequence number in ROC zero.
`estimate` checks the signed result before conversion. Below zero it returns
`Before` (SRTP `TooOld`), above the 48-bit maximum it returns `Beyond`
(sender rekeys, receiver discards), otherwise it returns `Index(i)`.
Stateful callers order by that extended index and skip the other results.
A gap beyond half the wire range needs trusted resynchronization or a new
SRTP context. An RTP-5 statistics restart leaves the crypto index intact.
[SRTP-4](dtls.md#srtp-4-receiving-roc-estimation-and-replay)

`estimate32` extends a source timestamp against its own timeline, starting
at the first authenticated timestamp. `estimate24` extends a TWCC reference
time. Both return signed values, including times before the first arrival.

## RTP-3: Header extensions

```hirsel signatures rtp/ext
// module ext
pub type Kind: key = Mid | Rid | RepairedRid | AudioLevel | AbsSendTime | TransportSeq | DependencyDescriptor
    | VideoLayersAllocation | PlayoutDelay | VideoOrientation | AbsCaptureTime
pub type Form: key = OneOnly | TwoOnly | Mixed
pub type Error = Overrun | Value(Kind) | Buffer
pub type Element { id: u8, at: u64, len: u64 }
pub type MapError = BadId | IdTaken | KindTaken | Full | Value(Kind)
pub opaque type ExtMap
pub opaque type ExtWriter
pub opaque type Found

pub fn map(form: Form) -> ExtMap
pub fn bind(mut m: ExtMap, id: u8, k: Kind) -> Result[(), MapError]
pub fn vad(mut m: ExtMap, on: bool)
pub fn next(pkt: Bytes, h: header.Header, mut at: u64) -> Result[Option[Element], Error] noalloc
pub fn scan(m: ExtMap, pkt: Bytes, h: header.Header) -> Result[Found, Error] noalloc
pub fn found(f: Found, k: Kind) -> Option[Element] noalloc
pub fn find(m: ExtMap, pkt: Bytes, h: header.Header, k: Kind) -> Result[Option[Element],
    Error] noalloc
pub fn audio_level(m: ExtMap, pkt: Bytes, h: header.Header, e: Element) -> Result[(Option[bool],
    u8), Error] noalloc
pub fn abs_send_time(pkt: Bytes, h: header.Header, e: Element) -> Result[u32, Error] noalloc
pub fn transport_seq(pkt: Bytes, h: header.Header, e: Element) -> Result[u16, Error] noalloc
pub fn token(pkt: Bytes, h: header.Header, k: Kind, e: Element) -> Result[Element, Error] noalloc
pub fn orientation(pkt: Bytes, h: header.Header, e: Element) -> Result[u8, Error] noalloc
pub fn playout_delay(pkt: Bytes, h: header.Header, e: Element) -> Result[(u16, u16),
    Error] noalloc
pub fn abs_capture_time(pkt: Bytes, h: header.Header, e: Element) -> Result[(u64, Option[i64]),
    Error] noalloc
pub fn allocation(pkt: Bytes, h: header.Header, e: Element) -> Result[Allocation, Error]
pub fn empty_allocation() -> Allocation
pub fn last_stream(a: Allocation) -> Option[u64] noalloc
pub fn stream_kbps(a: Allocation, s: u64) -> Option[u32] noalloc
pub fn writer() -> ExtWriter
pub fn reset(mut w: ExtWriter)
pub fn put(mut w: ExtWriter, m: ExtMap, k: Kind, value: Bytes, from: u64, len: u64) -> Result[(), MapError]
pub fn put_level(mut w: ExtWriter, m: ExtMap, voice: bool, level: u8) -> Result[(), MapError]
pub fn put_other(mut w: ExtWriter, m: ExtMap, id: u8, value: Bytes, from: u64, len: u64) -> Result[(), MapError]
pub fn put_orientation(mut w: ExtWriter, m: ExtMap, cvo: u8) -> Result[(), MapError]
pub fn put_playout_delay(mut w: ExtWriter, m: ExtMap, min: u16, max: u16) -> Result[(), MapError]
pub fn put_abs_capture_time(mut w: ExtWriter, m: ExtMap, ts: u64, offset: Option[i64]) -> Result[(), MapError]
pub fn put_allocation(mut w: ExtWriter, m: ExtMap, a: Allocation) -> Result[(), MapError]

// A video layers allocation. Layer (stream, sid) is active when bit sid of masks[stream]
// is set; its fields sit at stream * 4 + sid, and its cumulative target for temporal layer
// tid at stream * 16 + sid * 4 + tid. All masks clear is the empty allocation.
pub type Allocation {
    stream: u8,
    masks: Inline[u8, 4],
    temporal: Inline[u8, 16],
    kbps: Inline[u32, 64],
    sized: bool,
    width: Inline[u16, 16],
    height: Inline[u16, 16],
    fps: Inline[u8, 16]
}
```

Each peer and direction has its own SDP extension map. `bind` returns
`BadId` outside the negotiated form's RFC 8285 §4 range, `IdTaken` for a
bound ID and `KindTaken` for a bound kind. The session resolves the RFC 6464
`vad` default. An unknown kind can travel as a raw element.

`next` starts at zero and uses the packet profile independently of the sending
map. It skips padding. In a one-byte block, ID 15 or ID zero with nonzero
length terminates the walk. Absent and opaque blocks have no elements.
Each element advances the cursor. End is permanent. A missing length byte
or value over the block boundary is `Overrun`. The forwarder drops that
packet, even if a requested element appeared before the error. `scan` returns
the first occurrence of each bound kind from the complete walk. `find`
returns the same result as looking up that kind with `found`.

Value readers apply RTP-1's buffer check and require the element to lie
inside the block. An invalid range or value is `Value(kind)`. Token readers
return a range in the packet without allocating a string.

| Kind | Negotiated name or wire owner | Value and local result |
|---|---|---|
| `AudioLevel` | `urn:ietf:params:rtp-hdrext:ssrc-audio-level` | One RFC 6464 §3 octet. Returns level and optional voice flag. With VAD off the flag is absent on read and clear on write. |
| `AbsSendTime` | `http://www.webrtc.org/experiments/rtp-hdrext/abs-send-time` | The three-byte fixed-point value, returned as an integer. |
| `TransportSeq` | `http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01` | The two-byte transport sequence number. |
| `DependencyDescriptor` | `https://aomediacodec.github.io/av1-rtp-spec/#dependency-descriptor-rtp-header-extension` | 3–255 bytes. Returns the unchanged range for `media_bits.dependency` to read against the stream's structure. |
| `Mid` | RFC 9143 §15.2 | 1–255 SDP token characters per RFC 8866 §9. |
| `Rid`, `RepairedRid` | RFC 8852 §3 | 1–255 ASCII alphanumerics. An underscore legal in SDP cannot appear in the wire ID. |
| `VideoOrientation` | `urn:3gpp:video-orientation` | The reader and writer carry the basic CVO octet unchanged, including reserved bits. The low two bits give the rotation. The forwarder leaves the picture as received. |
| `PlayoutDelay` | `http://www.webrtc.org/experiments/rtp-hdrext/playout-delay` | Returns the 12-bit minimum and maximum in wire units. Rejects reversed bounds. |
| `AbsCaptureTime` | `http://www.webrtc.org/experiments/rtp-hdrext/abs-capture-time` | Returns the NTP capture time and optional signed clock offset. Accepts the 8- and 16-byte forms. |
| `VideoLayersAllocation` | `http://www.webrtc.org/experiments/rtp-hdrext/video-layers-allocation00` | Returns an `Allocation`. Rejects a truncated field, an incomplete or surplus size trailer, a rate above the maximum allocation target rate, or a stream index beyond the last active stream. |

Writers use the egress map. A put for an unbound kind succeeds without adding
an element. Bound values must satisfy the reader's grammar. The playout-delay
writer also refuses a maximum outside its 12-bit field. Allocation uses the
shortest encoding, including the shared mask when all streams through the last
active one agree, and one zero octet for an empty allocation. `put_other`
requires a legal ID. Exceeding the element or value-byte budget gives `Full`.
`reset` removes all elements.

`OneOnly` requires every element to fit the one-byte form or the header write
returns `Form`. `TwoOnly` always writes two-byte elements. With `Mixed`
(negotiated `a=extmap-allow-mixed`), the writer uses one-byte elements
exactly when all fit. It writes elements in insertion order, with zero
alignment padding only at the end. An empty writer leaves the X bit clear.

## RTP-4: RTCP compound packets

```hirsel signatures rtp/rtcp
// module rtcp
pub type Mode: key = Compound | Reduced
pub type Error: key = Version | Length | Padding | NotCompound | Body(u8) | Buffer | Index
pub type Item: key = Sr(SenderInfo, u8) | Rr(u32, u8) | Sdes(u8) | Bye(u8, Option[(u64, u64)])
    | Nack(u32, u32) | Twcc(u32, u32) | Pli(u32, u32) | Fir(u32) | Other(u8, u8)
pub type Packet { item: Item, at: u64, body: u64, end: u64, len: u64 }
pub type SenderInfo: key { ssrc: u32, ntp: u64, rtp: u32, packets: u32, octets: u32 }
pub type Block: key { ssrc: u32, fraction: u8, lost: i32, highest: u32, jitter: u32, lsr: u32, dlsr: u32 }
pub type WriteError = Full | Unrepresentable

pub fn is_rtcp(pkt: Bytes) -> bool noalloc
pub fn check(pkt: Bytes, mode: Mode) -> Result[u64, Error] noalloc
pub fn next(pkt: Bytes, mut at: u64) -> Result[Option[Packet], Error] noalloc
pub fn block(pkt: Bytes, p: Packet, i: u8) -> Result[Block, Error] noalloc
pub fn cname(pkt: Bytes, p: Packet, ssrc: u32) -> Result[Option[(u64, u64)], Error] noalloc
pub fn nack_next(pkt: Bytes, p: Packet, mut at: u64) -> Result[Option[(u16, u16)], Error] noalloc
pub fn fir_next(pkt: Bytes, p: Packet, mut at: u64) -> Result[Option[(u32, u8)], Error] noalloc

pub fn write_sr(mut out: Bytes, info: SenderInfo, blocks: View[List[Block]]) -> Result[(), WriteError] noalloc
pub fn write_rr(mut out: Bytes, ssrc: u32, blocks: View[List[Block]]) -> Result[(), WriteError] noalloc
pub fn write_cname(mut out: Bytes, ssrc: u32, name: Bytes) -> Result[(), WriteError] noalloc
pub fn write_bye(mut out: Bytes, ssrc: u32) -> Result[(), WriteError] noalloc
pub fn write_nack(mut out: Bytes, sender: u32, media: u32, pairs: View[List[(u16, u16)]]) -> Result[(), WriteError] noalloc
pub fn write_pli(mut out: Bytes, sender: u32, media: u32) -> Result[(), WriteError] noalloc
pub fn write_fir(mut out: Bytes, sender: u32, target: u32, seq: u8) -> Result[(), WriteError] noalloc
```

`is_rtcp` requires a complete common header and a second octet in 192–223.
The forwarder excludes colliding RTP payload types 64–95 (RFC 5761 §4).

`check` returns the packet count. The entire nonempty datagram must pass
before any packet changes state. It checks each packet in this order.

| Error | Condition |
|---|---|
| `Length` | A header or declared packet crosses the end, or bytes remain outside the last packet. |
| `Version` | The version differs from 2. |
| `Padding` | Padding occurs before the last packet, or its count is zero or exceeds the body. For SR, RR, SDES, BYE, NACK, PLI and FIR the count must also be word-aligned. |
| `Body(pt)` | The unpadded body fails its wire grammar or a profile check below. |
| `NotCompound` | The first packet in `Compound` mode is neither SR nor RR. |

SR and RR admit trailing profile extensions. SDES must contain exactly the
declared chunks, including END and zero alignment bytes. BYE permits an
optional bounded reason with zero alignment. NACK requires at least one pair.
PLI requires an empty FCI and a clear padding bit. FIR requires at least one
entry and ignores the common media SSRC. A TWCC body must pass RTP-8,
including its FCI tail check. TWCC permits octet padding for its variable-length deltas.
Other type/format pairs yield `Other(pt, fmt)` after common-header validation.

Both modes accept a missing or empty CNAME, so a lone RR can leave its SSRC
unnamed. RFC 3550 §6.1's CNAME requirement applies to senders. For a lone SR or RR,
the receiver applies the final-packet padding check even in compound mode.
Appendix A.2 recommends clear P on the first packet. Negotiated `a=rtcp-rsize`
permits `Reduced` with any first packet and the same structural checks.

`next` returns a packet with its start, body start, unpadded end and original
datagram length. Accessors check this length (`Buffer`) and read only within
the unpadded body. `block` returns `Index` beyond the report count. `cname`
returns the first matching SSRC's CNAME as a range, including a zero-length
name. NACK and FIR iterators return each pair or command in order and end at
`None`. RTP-7 resolves each requested wire number.

Writers append complete packets with padding clear. They check
representability before room. An empty or oversized outgoing CNAME, or a
packet exceeding the RTCP length field, is `Unrepresentable`. Each claims the
whole write from `out`'s spare capacity with `list.fill_within` and never
grows `out`: less spare than the write is `Full`. Refusal appends nothing. SR and RR accept any number
of blocks, filling the first report and then as many RRs under the same SSRC
as the count field requires. FIR writes one command with media SSRC and
reserved bits zero. NACK writes one entry per pair.

The first datagram and regular reports are compound, with SR or RR first,
then the sender's SDES CNAME, then the remaining packets. Negotiated
reduced-size mode permits subsequent immediate NACK, PLI, FIR or TWCC.

## RTP-5: Reception statistics, reports and round-trip time

```hirsel signatures rtp/stats
// module stats
pub type Seen: key = Counted | Held | Restarted
pub opaque type Received
pub opaque type Sent

pub fn received(clock: u32, first: u64, first_ts: i64, at_ns: u64) -> Received
pub fn on_packet(mut r: Received, index: u64, ts: i64, at_ns: u64) -> Seen
pub fn on_sr(mut r: Received, info: rtcp.SenderInfo, at_ns: u64)
pub fn report(mut r: Received, ssrc: u32, now_ns: u64) -> rtcp.Block
pub fn rtt(b: rtcp.Block, ntp_now: u64) -> Option[u64]

pub fn sent(clock: u32) -> Sent
pub fn on_sent(mut s: Sent, payload: u64)
pub fn sender_info(s: Sent, ssrc: u32, ntp_now: u64, rtp_now: u32) -> rtcp.SenderInfo
```

Statistics start at the first authenticated packet of each negotiated wire
SSRC, skipping RFC 3550 Appendix A.1 probation. RTX arrivals count on their
own SSRC. Delivery of the original or a repair belongs to RTP-6.

A packet at least the dropout threshold ahead or the misorder threshold
behind the highest is out of range. Follow the restart test in RFC 3550
Appendix A.1. An in-range packet counts normally and leaves the hold intact.
An out-of-range packet at the held index plus one returns `Restarted` and
counts both packets, starting at the held index. Any other out-of-range
packet becomes the held packet and returns `Held` without being counted.
RTP-2 owns the crypto index.

Reports use RFC 3550 §6.4.1 and Appendix A.3 for expected, interval fraction,
signed cumulative loss, extended highest, LSR and DLSR. Count duplicates
and reordered packets, saturate cumulative loss to the signed wire field,
and report zero fraction if the expected interval or interval loss is
nonpositive. Before any SR, LSR and DLSR are both zero. Floor the elapsed
delay to compact NTP units.

Use the integer jitter of Appendix A.8. Arrival in RTP ticks is exactly
`floor(at_ns · clock / 10⁹)`. Transit uses the signed extended timestamp.
The first packet supplies a transit baseline. Later counted packets update
jitter, including reordered packets and equal arrival or sample times.

`rtt` uses the middle 32 NTP bits and modular subtraction per §6.4.1.
It returns the interval floored to nanoseconds, or `None` for zero LSR or
a result in the upper half of the compact NTP range.

Each sending media or RTX SSRC reports its own packet and payload-octet
counts modulo the field width. The caller supplies matching RTP and NTP
times. For a rewritten stream use RTP-11's `sr_timestamp`. A sender with no
intervening sends issues an RR. The forwarder never relays a publisher's SR
as a subscriber report.

## RTP-6: Loss tracking, NACK and keyframe requests

```hirsel signatures rtp/loss
// module loss
pub type NackConfig { window: u32, retry_ns: u64, tries: u8, max_age_ns: u64 }
pub type Gap: key = Tracked | BelowWindow | Reset
pub type Due: key = Done(Option[u64]) | More
pub opaque type Losses
pub opaque type Keyframes
pub type Why: key = Loss | Switch
pub type Request: key = Pli | Fir(u8)

pub fn losses(c: NackConfig, first: u64, at_ns: u64) -> Result[Losses, Capacity]
pub fn on_packet(mut l: Losses, index: u64, at_ns: u64) -> Gap
pub fn due(mut l: Losses, mut out: List[(u16, u16)], now_ns: u64, rtt_ns: Option[u64], max: u32) -> Due

pub fn keyframes(fir: bool, interval_ns: u64) -> Keyframes
pub fn want(mut k: Keyframes, why: Why, now_ns: u64) -> Option[Request]
pub fn set_interval(mut k: Keyframes, interval_ns: u64)
pub fn keyframe_seen(mut k: Keyframes)
```

For a media stream with negotiated NACK, originals and authenticated repairs
clear the same missing index. Repeated arrivals have no further effect.
`on_packet` tracks intervening missing indices on a forward advance. If the
number missing exceeds `window`, it discards earlier gaps and returns
`Reset`. The caller asks for a keyframe. An older arrival only clears its
own index within the window. An arrival below the window returns
`BelowWindow`, leaves the window intact and triggers no keyframe request.
RTP-12 owns admission of the window.

An index is due immediately, then after the greater of `retry_ns` and the
available RTT. At `tries` requests or age `max_age_ns` it expires without
another request. `due` first requires spare room for `max` pairs. Short
spare returns `More` without changing state or output. Otherwise it appends
up to `max` RFC 4585 §6.2.1 pairs in extended-index order. Each PID is the
lowest remaining due index. Its BLP covers every due index it can represent.
Only emitted indices consume a try. Remaining due indices give `More`.
`Done` includes the next due time, if any.

One outstanding keyframe request covers both `Loss` and `Switch` for its
requester and target SSRC. `Loss` sends PLI. `Switch` sends FIR when the
upstream peer negotiated `ccm fir`, otherwise PLI. During `interval_ns`
any further request returns `None`. Changing the interval keeps the last
send as its origin. `keyframe_seen` clears the outstanding request so the
next one can go immediately. The caller identifies keyframes and authorizes
requests.

Every FIR sent, including a retry, takes the next command number modulo 256.
This departs from RFC 5104 §4.3.1.1's repeat numbering. A browser can ignore
an already answered command even when the keyframe answering it was lost.

## RTP-7: Retransmission history and RTX

```hirsel signatures rtp/history
// module history
pub type Lookup = Found(u64) | Missing | Throttled | BeforeSwitch
pub opaque type History[P]

pub fn history[P](slots: u32, max_age_ns: u64) -> Result[History[P], Capacity]
pub fn put[P](mut h: History[P], index: u64, at_ns: u64, take p: P) -> Option[P]
pub fn get[P](mut h: History[P], index: u64, now_ns: u64, min_resend_ns: u64) -> Lookup noalloc
pub fn entry[P](h: History[P], index: u64) -> Option[View[P]] in h noalloc
pub fn gate[P](mut h: History[P], index: u64) noalloc
pub fn clear[P](mut h: History[P]) -> u64
```

```hirsel signatures rtp/rtx
pub type Rtx = Repair(u16, u64) | Probe
pub fn unwrap(h: header.Header, pkt: Bytes) -> Result[Rtx, header.Error] noalloc
pub fn write(mut out: Bytes, f: header.Fields, w: View[ext.ExtWriter], osn: u16, pre: Bytes, payload: Bytes, from: u64, len: u64) -> Result[(), header.WriteError] noalloc
pub fn write_probe(mut out: Bytes, f: header.Fields, w: View[ext.ExtWriter], pad: u8) -> Result[(), header.WriteError] noalloc
```

`history(slots, max_age_ns)` accepts positive capacities up to half the
16-bit wire range. A larger history could retain numbers that RTP-2 cannot
disambiguate. `put` takes ownership of the caller's value without copying its
payload and returns the value displaced at `index mod slots`, if any.

`gate` advances the minimum repairable index monotonically. `get` returns
`BeforeSwitch` below that gate. A missing, displaced or expired index is
`Missing`. An exact entry at most `max_age_ns` old gives `Throttled` within
`min_resend_ns` of its last resend, otherwise `Found(index)`, which records
the resend. `entry` borrows the retained value by exact index. `clear`
drops every entry and returns the count.

Each egress leg uses its negotiated payload types, MID, extension IDs, SSRCs,
RID and repaired RID. Its history is keyed by extended **output** index and
gated at each source switch. For that index the leg must identify the source
generation and reproduce the sent timestamp, marker and exact egress payload,
including the rewritten codec descriptor and the bounded shared plaintext
range. RTP-8 assigns a transport number at actual send.

On a NACK extend each requested number against the highest index sent on
that leg. Only an `Index` passing `get` can yield a repair. Use the mapped RTX
payload type, RTX SSRC and its next sequence number. The OSN names the original
output packet. Timestamp, marker and unpadded payload reproduce that output.

On authenticated inbound RTX, resolve the negotiated `apt` and FID SSRC pair
or repaired RID. Extend the OSN against the associated **media** stream's
highest index. Discard an out-of-domain result and deduplicate original and
repair on that stream.

`write` appends the RFC 4588 §4 packet using `pre` for the rewritten
descriptor and the supplied range for the rest of the media payload. Less
spare than the whole packet gives `Full` and appends nothing; `out` never
grows. SRTP protects in place from the end of the RTP header, so the OSN,
descriptor and remaining payload are encrypted. Repair requires one
payload copy. [SRTP-3](dtls.md#srtp-3-streams-roc-and-sending)

`unwrap` applies RTP-1 to plaintext. An empty payload yields `Probe`, one
octet yields `Padding`, otherwise `Repair(osn, at)` points to the original
payload. `write_probe` appends a padding-only packet. Zero padding is `Form`
and appends nothing. The octet count limits
padding to 255 bytes. Probe budgets count RTP bytes before protection,
including header and padding. Split a larger budget across separately numbered
packets.

## RTP-8: Transport-wide sequence numbers and feedback

```hirsel signatures rtp/twcc
// module twcc
pub type Acked: key { index: u64, sent_ns: u64, size: u32, arrived_us: Option[i64] }
pub type Error = Prefix | Chunk | Symbol | Deltas | Tail | Max | Full | Buffer
pub type WriteError: key = Max | Full
pub opaque type SendLog
pub opaque type RecvLog

pub fn send_log(slots: u32) -> Result[SendLog, Capacity]
pub fn assign(mut s: SendLog, sent_ns: u64, size: u32) -> u16
pub fn parse(pkt: Bytes, p: rtcp.Packet) -> Result[u32, Error] noalloc
pub fn on_feedback(mut s: SendLog, mut out: List[Acked], pkt: Bytes, p: rtcp.Packet, max: u32) -> Result[(), Error]

pub fn recv_log(slots: u32) -> Result[RecvLog, Capacity]
pub fn on_packet(mut r: RecvLog, number: u16, at_ns: u64)
pub fn write(mut r: RecvLog, mut out: Bytes, sender: u32, media: u32, max: u64) -> Result[(), WriteError] noalloc
```

The transport numbers actual sends across all streams, including media,
repairs and probes. `assign` returns the next wire number and retains send
time and size for the most recent `slots` sends.

`parse` validates the complete unpadded draft-01 §3.1 FCI and returns its
status count. A short prefix gives `Prefix`, a truncated chunk `Chunk`, a
reserved status `Symbol`, and missing delta bytes `Deltas`. A zero-length
run consumes its chunk. A reserved run symbol is invalid. Clip runs and
vectors at the declared count and ignore unused vector bits. After the deltas
allow up to three zero alignment bytes, otherwise `Tail`. Parsing stays
within the view and work is bounded by the FCI length.

`on_feedback` validates before mutation. If the count exceeds `max` return
`Max`, and if it exceeds `out`'s spare slots `Full`, with state and output
intact.
Extend the base against the highest assigned index and the reference time
against the last report's reference (initially zero). Skip an unrepresentable
base as a whole, and skip individual send records that have expired.

Emit changed records in sequence order. `Acked` gives the extended index,
local send time, size and optional arrival in remote microseconds. Only
remote time differences have meaning. Loss emits once. Receipt after loss
emits again as received. After receipt, neither loss nor repeat receipt
emits another record.

`RecvLog` ignores repeats, already reported indices and indices at least
`slots` below the highest. Feedback starts at the first unreported number
still retained (initially the lowest seen) and advances only past the
statuses actually written. With nothing pending, `write` appends nothing.

- Quantize once relative to the first arrival, `q = floor((at_ns − origin) /
  250000)`. The full reference is `R = floor(q_first / 256)`. Use
  `q_first − 256·R` for the first delta and differences of consecutive
  received `q` values thereafter. Only the wire reference wraps modulo
  `2^24`.
- Prefer a small delta when representable. Use a signed large delta otherwise.
  A delta outside both ranges ends this report before the packet. The next
  report starts there with its own reference.
- With at least a one-bit vector's worth of equal symbols, write a run up to
  the 13-bit run-length limit. Otherwise write a one-bit vector if its next
  (up to 14) symbols fit, else a two-bit vector of up to seven. Unused bits
  are zero.
- End at the 16-bit status-count limit or the last status that fits `max`
  bytes, choosing the final chunk over that prefix by the same rule. If the
  first status and delta cannot fit in `max` return `Max`, and if `out`'s
  spare capacity is short of the resulting packet `Full`, both without
  advancing. `write` claims the packet with `list.fill_within` and never
  grows `out`.
- Align the FCI with zeros and leave RTCP P clear so feedback can precede
  another compound member. The parser also accepts final-packet RTCP padding
  under RTP-4. Increment the feedback count modulo 256 per packet written.

## RTP-9: Bandwidth estimation

```hirsel signatures rtp/bwe
// module bwe
pub type Usage: key = Normal | Overuse | Underuse
pub type Config { start_bps: u64, min_bps: u64, max_bps: u64, arrival_slots: u32 }
pub opaque type Bwe

pub fn reservation(c: Config, p: profile.Profile) -> Result[Reservation, OpenError]
pub fn bwe_heap(r: Reservation) -> u64
pub fn bwe(r: Reservation, grant: u64) -> Result[Bwe, OpenError]
pub fn on_acked(mut b: Bwe, acked: View[List[twcc.Acked]], now_ns: u64, rtt_ns: Option[u64]) -> Result[(), Capacity]
pub fn target(b: Bwe) -> u64
pub type Cluster: key { id: u32, rate_bps: u64, packets: u32, min_ns: u64 }
pub fn probe(mut b: Bwe, want_bps: u64, now_ns: u64) -> Option[Cluster]
pub fn probe_sent(mut b: Bwe, id: u32, index: u64)
```

`target()` is a whole-bit/s estimate for one transport. It is the truncated
delay estimate `A` in DelayBased, otherwise the lesser of `A` and the loss
estimate `L`, truncated. Both start at `start_bps`. Admission requires min ≤ start ≤ max, a positive
arrival width and a maximum representable by the signed Q16 bias product
at either end of the probability interval. Each controller reserves four
sequence backings at open. Charge 21 trend points, max(4, arrival slots)
arrival records, 15 loss observations and max(4, packet minimum,
floor(2 × max_bps × minimum duration in ns / 1,600,000,000,000) + 2)
probe members using MEM-24 sequence charges. An unrepresentable charge or
a price above the grant refuses before allocation. Every cluster reuses
the member backing at its own rate-dependent limit. The controller uses the GCC delay model with a trendline detector,
a windowed acknowledged rate, and the integer loss model below in place of
draft-02 §6's classic loss rule. Given identical feedback and times,
estimates agree to the bit. Float expressions use SEM-2 and `std.float.expm1`.
Detector times are milliseconds unless stated otherwise.

### Delay estimate

Only received packets contribute arrival points, in sequence order. Round
each send time half up to a whole millisecond relative to the first send
seen. Keep arrival times in microseconds. Skip packets sent before that
origin or before the current group's first send. A packet joins if its send
time equals the group's latest send, or if its propagation delta is negative,
its arrival delta is at most the burst arrival interval and the time since
the group's first arrival is less than the burst duration. The propagation
delta is the arrival delta less the send delta, both taken from the group's
latest times. Otherwise begin a group only when the send interval from the
group's first packet exceeds the arrival-group send interval.

Use the latest send and arrival times in each group. Two successive completed
groups supply a send and arrival delta. The later arrival is the detector
clock. Accumulate `arrival_delta − send_delta`. Weight the previous smoothed delay and the
accumulated delay by their respective coefficients, then sum. Fit smoothed delay against
arrival minus the first point's arrival. Keep the trend window ordered by
arrival, inserting after equal times and dropping its first point on overflow.
Only a full window yields a least-squares slope. Retain the previous slope
for zero variance in arrival. Classification and threshold adaptation run
only on a full window. Earlier points still count as seen.

The modified trend is the slope times the trend gain times the smaller of
points seen and the gain count ceiling (the count itself saturates at the
detector count ceiling). For a value above threshold, accumulate overuse
duration by the send delta, half on the first point. Report Overuse once
duration exceeds the configured duration, the consecutive point minimum is
met and the slope rose. Below the negative threshold report Underuse.
Within the thresholds report Normal. Either clears accumulated overuse.

After classification, adapt the threshold by
`k · (abs(modified trend) − threshold) · elapsed`, using the fall or rise
coefficient according to the sign of the difference. Use whole elapsed
milliseconds capped at the update interval ceiling, zero initially or on a
backward clock. Clamp the result between its minimum and maximum. A magnitude
above threshold plus the adaptation margin skips adaptation but advances
the update time.

The acknowledged rate `R` counts bytes strictly after the latest remote
arrival minus the acked-rate window. The caller chooses `arrival_slots` at
construction. If the window would retain more than that many arrivals after
the batch, `on_acked` returns `Capacity` and leaves the controller unchanged.
Divide the retained bits by the span from the oldest included arrival to
the latest, floored at the minimum span. Once an
arrival exists, run rate control once per feedback batch that reports at least
one packet-state transition, after taking its packets. A batch with no
packet-state transition does not update the controller or supply an RTT sample.
Start in Increase. Overuse selects Decrease, Underuse selects Hold.
Normal moves Decrease to Hold and Hold to Increase, and keeps Increase.

- **Increase.** At or above `ceiling_factor · R + stop_margin`, only advance
  the last-change time. Otherwise let `t` be seconds since that time (zero
  initially), capped at the increase time ceiling. Near convergence, add the
  larger of the minimum increment and `additive_gain · min(t / r, 1) · p`.
  Here `r` is the last supplied RTT (initially zero) plus the response
  allowance in seconds, `f = A / frame_rate`, and
  `p = f / ceil(f / packet_size_ceiling)` in bits. Away from convergence,
  add the larger of the minimum increment and `expm1(t · log_factor) · A`.
  Then cap `A` at `ceiling_factor · R`, even if that lowers it.
- **Decrease.** Wait one RTT clamped to the decrease interval bounds, using
  the unknown-RTT interval if necessary. The first change needs no wait.
  Bypass the wait when `R < immediate_decrease_ratio · A`. Set
  `A = min(A, decrease_factor · R)` and enter Hold. A withheld decrease
  leaves the state at Decrease.
- **Convergence.** In Decrease, even while waiting, clear the throughput
  average if `R` is below it by more than the deviation distance. Update in
  kbit/s with convergence weight `α`. The first average is `R`; thereafter
  `avg = (1 − α) · avg + α · R`. Variance starts at its floor and becomes
  `(1 − α) · var + α · (avg − R)² / max(avg, 1)`, clamped to its bounds.
  On increase clear the average if `R` exceeds it by more than the deviation
  distance. Distances are in units of `sqrt(var · avg)`. An existing average
  means near convergence.
- Clamp `A` to the configured range and advance the last-change time at each
  change.

### Loss estimate

LossBasedBweV2 operates on whole bit/s, nanoseconds and bytes. Let `Q = 2^16`.
Probabilities, logarithms and weights use Q16. Integer divisions truncate
toward zero, including intermediate divisions. A decimal factor from Settings
applied to a rate uses its exact integer ratio, multiplying before dividing. A
comparison against a factored rate is exact, with no division. For positive input `x`,
the Q16 logarithm uses `top = floor(log₂ x)` and a shift that normalizes its
top bit to bit 16. For each of 16 fractional log₂ bits, square and shift
right by 16. If the result is at least `2Q`, halve it and set the bit.
The logarithm is `((top − 16) · Q + fraction_bits) · 45426 / Q`.

An observation accumulates bytes and lost bytes across eligible batches. Its
clock is the newest send time in a batch. The first batch sets the origin.
Complete an observation only when the span exceeds the observation interval.
Its rate is `bytes · 8 · 10⁹ / span`. Keep the most recent observation window.
At distance `i` from newest, the weight is the nearest integer to
`Q · weight_decay^i`. Between completions the observation update leaves
`L` alone.

For a completed window, `avg = Q · Σ(w · lost) / Σ(w · bytes)`, zero for
no bytes. Above the instant loss offset the instant upper bound is
`bandwidth_balance · Q / (avg − offset)`. Otherwise use `max_bps`.

For each candidate rate `c`:

1. Constrain inherent loss `h` between the minimum inherent loss and
   `min(Q, offset + bandwidth_balance · Q / c)` (upper bound `Q` for zero
   rate). At observed sending rate `s`, start the loss probability at `h`
   clamped to `[0,Q]`, adding `(Q − h) · ((s − c) · Q / s) / Q` if
   `s > c`. Clamp `p` to `[1,Q−1]`.
2. With `q = Q − p`, `a = lost · Q / p`, `b = (bytes − lost) · Q / q`,
   sum `first = Σ ((a − b) · w / Q)` and
   `second = Σ ((a · Q / p + b · Q / q) · w / Q)`.
   The candidate inherent loss is the constrained result of adding the
   Newton step times `first · Q`, divided by `max(second, 1)`, to the
   constrained starting loss. Apply the step as its integer numerator then
   denominator before the final division.
3. Let `d = bias_threshold − avg`, `g = linear_slope · d + |d|`.
   The bias is `g · c / linear_divisor + g · ln((c + 1) · Q) / Q / log_divisor`.
   At the candidate's updated loss, its objective is the sum of each
   observation's weight times
   `(lost · ln(p) + (bytes − lost) · ln(q) + bias · bytes) / objective_scale`.

Evaluate the increased working rate, unchanged rate, decreased rate,
`A` if above the working rate, and `R` if available, in that order. Use the
configured loss candidate factors. A repeated candidate cannot win a tie
against its first occurrence. Each candidate is capped at the greater of the
working rate and the following upper bound. Start with the least of
`max_bps`, the recovery limit while loss-limited, the instant bound and `A`.
If an acked rate and a last reduction exist, cap the elapsed time since
that reduction at the ramp-up interval. Add `acked · floor(elapsed_ns / 1,000,000) / 1,000`
to the bound. Choose the first maximum objective and its inherent loss.

A winner below the working rate records a reduction at the observation end.
Average loss above the winner's inherent loss prevents a rise. While
loss-limited, cap the winner at the recovery limit within the recovery
interval after its window opens. On a loss-limited increase with an acked
rate, cap it at the larger of the working rate and `acked · growth_factor`.
Use the held growth factor if there is a hold rate and `acked` is below
the hold comparison factor times that rate. If this growth cap brings an
increase back to the working rate in Decreasing, add one bit/s.

Set `lower = max(min_bps, acked)` (just `min_bps` without an acked rate),
and `bounded = max(min(winner, A, instant_bound), lower)`. If this cuts the
winner, use `bounded` as the working rate and clear inherent loss. Otherwise
use `max(winner, lower)` and the winner's inherent loss.

In Decreasing with `bounded < A` and an unexpired hold, raise the hold rate
to at least `lower`, set `L = min(bounded, hold_rate)` and retain the state.
Otherwise, when `bounded` is below both `A` and `max_bps`, choose Increasing
if loss-limited and `L < bounded` (also equality in Increasing), else
Decreasing. Entry to Decreasing begins a hold at `bounded` until observation
end plus the hold duration. Double the duration for the next hold, up to
the hold ceiling. In the remaining case enter DelayBased, clear the hold and
restore its initial duration. Set `L = bounded`. Loss-limited means Increasing
or Decreasing. While loss-limited, open a recovery window if absent or older than the recovery
interval. Its limit is `max(recovery_floor, working_rate · recovery_factor)`.

`L` starts in DelayBased with the initial inherent loss. After rate control
and probe measurement, once an acked rate exists, apply these rules in order.

1. During the start phase, measured from the first `on_acked` in local time,
   loss at or below the start loss ceiling sets `L` and the working rate to
   `A` and ends the call.
2. A measured probe sets `L` and the working rate to `A`.
3. Record the acked rate and update from this batch and `A`.

The delay response reduces the target on a growing queue. Under steady
uncongested traffic the detector threshold decays to its floor as detector
points arrive. The loss response settles near the policed rate on a congested
link without a queue and sustains the offered rate under steady random loss
on a link with room.

### Probing

`probe(want, now)` requires demand above the target, no outstanding cluster,
and a loss state other than Decreasing. It returns a cluster with the packet
minimum and duration in Settings, a successive ID starting at zero and rate
`min(saturating(target · probe_rate_factor), want)`. Give the cluster to
RTP-10. Report every actual probe and every media send at the cluster rate
to `probe_sent(id, index)`. Probe padding uses the RTX identity if available,
otherwise the RTP-11 media padding position after a frame end.

Members have strictly increasing transport indices. Ignore a wrong ID, a
non-increasing index or a member beyond the cluster's reserve. Reserve the
greater of the cluster's packet minimum and
`floor(rate · duration / (8 · minimum_probe_bytes)) + 2` members, with rate
in bit/s and duration in seconds.
Membership ends at the first packet meeting both the minimum count and
duration since the first send, judged from feedback send times. Media count
toward that boundary. The pacer can therefore send probes beyond the end
of the measurement.

Once every member through that boundary has a receipt or loss report, measure
the cluster once and release it. The received fraction must meet the probe
threshold. Use only distinct received members and their total bytes.

- Send rate is `8 · (bytes − last_sent_size) / send_span` in seconds.
- Receive rate is `8 · (bytes − first_arrived_size) / arrival_span` in seconds.
  Choose arrival extrema independently of send order. A zero span on either
  clock gives no result.

Once per batch, after rate control, a result `min(send_rate, receive_rate)`
above `A` raises it within its bounds and moves the last-change time to now.
The cluster expires after its lifetime from the issuing `probe`. Check expiry
on `probe` and at the end of `on_acked`. Per-cluster reservation belongs to
`probe`. The per-packet allocation guarantee is in RTP-12.

## RTP-10: Pacer

```hirsel signatures rtp/pacer
// module pacer
pub type Class: key = Audio | Retransmit | Video | Padding
pub type Next[Q] = Send(Q) | Probe(u32, u8) | Pad(u8) | Wait(u64) | Idle
pub type RemoveError: key = Max | Full
pub opaque type Pacer[Q]

pub fn pacer[Q](slots: u32, factor: f64, queue_limit_ns: u64, header: u32, settings: profile.Profile) -> Result[Pacer[Q], Capacity]
pub fn set_rate[Q](mut p: Pacer[Q], target_bps: u64, padding_bps: u64)
pub fn probe[Q](mut p: Pacer[Q], c: bwe.Cluster, now_ns: u64)
pub fn cluster[Q](p: Pacer[Q]) -> Option[u32]
pub fn push[Q](mut p: Pacer[Q], stream: u32, class: Class, size: u32, now_ns: u64, take q: Q) -> Result[(), Q]
pub fn reclaim_for_audio[Q](mut p: Pacer[Q]) -> Option[Q]
pub fn poll[Q](mut p: Pacer[Q], now_ns: u64) -> Next[Q]
pub fn remove[Q: plain](mut p: Pacer[Q], mut out: List[Q], stream: u32, max: u32) -> Result[(), RemoveError] noalloc
```

The pacer takes RTP byte counts before protection, including headers. Admit
a positive slot count below `2^32 − 1`, otherwise return `Capacity`.
`push` on a full queue returns the caller's value in `Error(q)`.
`reclaim_for_audio` returns the packet displaced under RTC-5, or `None` if
no packet qualifies. Removal incurs no send debt.

The base rate is `factor · target_bps`, or the cluster rate during a probe.
A nonzero `queue_limit_ns` raises that rate if necessary to drain the queued
bytes. The effective rate in bit/s is the greater of base and
`8 · queued_bytes / max(drain_interval_floor, queue_limit − mean_wait)`
with times in seconds. Include audio in both queued bytes and the mean time
since enqueue across entries.

Each `poll` uses the rate at its start for the elapsed interval and its
answer. Media and padding debt are binary64 byte counts draining at the
effective and padding rates respectively. An earlier poll drains nothing.
Every send, including audio, charges its bytes once at that poll to both
debts, capped at their respective rates times the maximum debt interval.
A zero rate holds zero debt. Round waits up to the nanosecond. Debt due at
the named time is paid.

| Condition in priority order | Result |
|---|---|
| Audio queued | Send the oldest audio even with debt. |
| Effective pacing rate zero | Return `Idle`. Paced packets stay queued with no send deadline until the rate or queue changes. |
| Other packet queued | Once media debt clears, send the oldest of the highest class, in order Retransmit, Video, Padding. Otherwise wait for that debt. |
| Active probe cluster | With media debt clear, return `Probe(id, pad)`. Otherwise wait. |
| Padding rate set | With both debts clear, return `Pad(pad)`. Otherwise wait until both clear. |
| No work due or pending | `Idle`. |

For a probe or padding packet, take the larger of the minimum probe size
and whole bytes at the applicable rate over the probe sizing interval.
Clamp to `[header + 1, header + 255]`. Return the size less the caller's
header length as the padding count.

`probe` replaces the active cluster. Its first probe's poll starts its
duration. It ends at the first probe satisfying both its packet count and
minimum duration. `cluster` returns the active ID so media leaving meanwhile
can contribute to RTP-9. Each probe's local send time is the answering poll's
time. A running cluster with a positive rate and empty queues still yields
a probe or wait.

Non-audio sends respect the debt, with at most one packet beyond the pacing
rate times the interval. `remove` appends every queued value for the stream
to `out` and never grows it. If the count exceeds `max` it returns `Max`,
and if it exceeds the spare slots in `out` `Full`, with queue and output
intact.

## RTP-11: Stream rewriting and layer switching

```hirsel signatures rtp/rewrite
// module rewrite
pub type Unit { start: bool, end: bool, keyframe: bool, needs: u32, switches: u32, frame: u16 }
pub type Target = Off | Layer(source: u32, target: u8)
pub type TargetError = Unrepresentable()
pub type Out = Forward(u64, u32) | Late(u64, u32) | Drop | Wait
pub opaque type Rewrite

pub fn rewrite(clock: u32, ranges: u32, frames: u32, first_seq: u64, first_ts: u32) -> Result[Rewrite, Capacity]
pub fn target(mut r: Rewrite, t: Target) -> Result[(), TargetError] noalloc
pub fn on_packet(mut r: Rewrite, source: u32, index: u64, ts: i64, at_ns: u64, padding_only: bool,
    u: Unit) -> Out noalloc
pub fn on_sr(mut r: Rewrite, source: u32, info: rtcp.SenderInfo, at_ns: u64) noalloc
pub fn sr_timestamp(mut r: Rewrite, now_ns: u64) -> Option[u32] noalloc
pub fn switch_index(r: Rewrite) -> Option[u64] noalloc
pub fn pending(r: Rewrite) -> Option[u32] noalloc
pub fn paddable(r: Rewrite) -> bool noalloc
pub fn pad(mut r: Rewrite) -> Option[(u64, u32)] noalloc
pub fn close(mut r: Rewrite) noalloc
```

```hirsel signatures rtp/counter
pub type Mode = Compact | Translate
pub type CounterError = Absent | Width | Full
pub opaque type Counter

pub fn counter(width: u8, mode: Mode, slots: u32) -> Result[Counter, Capacity]
pub fn restart(mut c: Counter, first: u64)
pub fn forward(mut c: Counter, key: i64, value: Option[u64], width: u8) -> Result[u64, CounterError]
pub fn omit(mut c: Counter, key: i64)
pub fn lookup(c: Counter, key: i64) -> Option[u64]
```

Each subscriber receives one output timeline. `Rewrite` chooses packet and
timestamp numbers. The caller writes RTP-1 headers and protects the result.
A rewritten payload descriptor is encrypted. With unchanged shared plaintext
the caller can seal directly into the destination. With a rewritten prefix,
one payload copy suffices for in-place sealing from the header end. An AV1
dependency descriptor is a header extension and stays clear. RTP-7 owns RTX.

### Frame facts and switches

The caller supplies the source key, authenticated index, signed extended
timestamp and `Unit`. Its `start` and `end` delimit a decodable frame.
A `keyframe` needs no preceding frame. Bit `i` of `needs` means target `i`
requires this frame. Bit `i` of `switches` means all references for starting
that target are in the frame or have already been forwarded. `frame`
distinguishes spatial frames sharing a timestamp. Use the VP9 SID, the AV1
descriptor frame number, or zero for VP8, H.264 and audio.

The caller translates the frame facts from `media_bits.unit.Unit` to
`rtp.rewrite.Unit` and supplies the frame identity. The codec adapter owns
payload interpretation.

| Codec | Conditions for a decodable switch |
|---|---|
| VP8 | Validate first partition header and body before reading the frame type. Start requires S and PID zero. A keyframe has P clear. The Y bit supplies an upper temporal switch. |
| VP9 | B marks start. U and D permit a switch only when the referenced spatial and temporal layers reached this leg. |
| H.264 | Start must begin an access unit. A FU start alone is insufficient. An IDR requires usable SPS and PPS for this source already on the leg or carried with it. |
| AV1 | Every indication except Not Present sets the target's need. Switch requires a Switch indication and forwarded dependencies according to its protecting chains. Without a protecting chain only a keyframe establishes a switch. |

For H.264 the caller passes `after_end` to the adapter. It is true for the
first packet of a source and the first packet after a restart. Otherwise it
is true only if the last recorded source index immediately precedes this
packet and either carried the marker or had a different timestamp. A
missing predecessor then makes `start` false and can delay a switch. The
decision for packets of an existing frame still applies. Track parameter sets per
source and leg, including those carried by the pending packet. Discard the
old source's leg sets at a switch. Matching parameter-set IDs from another
source cannot make an IDR decodable.

[RTC-6](webrtc.md#rtc-6-layers-dynacast-and-active-speakers) owns target
numbering. `rtp` tests bits without inferring quality from their numbers.
At frame start the adapter marks targets contained by the current target
as switchable, including lower temporal targets for VP8. Fewer switch bits
delay the switch until the next eligible frame.

`target(Off)` stops forwarding. `Layer(source, i)` outside the 32-bit mask
returns `Unrepresentable`. Within a source the new target needs a start
with its switch bit, in an undecided frame newer than every decided packet.
A source change or start from Off additionally requires a keyframe. The old
layer continues while waiting. `pending` identifies a pending source. On a
change to another source request its keyframe immediately and then at RTP-6
intervals until accepted.

### Packet decisions and sequence space

1. A closed rewrite returns `Drop`.
2. Forward the first eligible switch packet before considering a wait or
   drop. A new source generation begins at the next outgoing index.
3. Without a current layer return `Wait` and request a keyframe. With a
   current layer, drop packets of every other source without changing offsets.
4. The first packet seen for a frame decides by the active target's `needs`
   bit. Apply that result to all fragments regardless of arrival order. Keep
   `frames` decisions by generation, timestamp and frame identity. Without a
   retained decision, drop an index at or below the highest index of an
   evicted decision. A frame's packets have consecutive source indices.

The outgoing index is the source index less its generation's offset. Close up
each intentionally omitted or padding-only current packet once. Preserve
gaps for real loss. A reordered packet uses the offset in force for its
range, or drops if older than the oldest retained range. Each offset change
consumes one of the caller's `ranges`. Pending and old source packets never
alter the current generation.

A forwardable packet below the highest sealed index returns `Late(index, ts)`.
SRTP's sender cannot seal it on the media SSRC. Send it as RTX with that OSN
when negotiated, otherwise drop it. [TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement)

`pad` uses the next outgoing index and highest forwarded timestamp only after
a frame end on an open, current stream. Otherwise it returns `None`.
`paddable` predicts that result. Later source indices, starting just above
the highest seen, shift up one place. Earlier packets retain their ranges.

### Timestamps and reports

Within a generation the output is `ts − offset`, modulo `2^32` on the wire.
This preserves source timestamp differences, including zero and negative
differences (RFC 3550 §5.1). `last_out` is the highest extended timestamp
forwarded so far. At a switch, `switch_index` returns the first output
index of the new generation for RTP-7's history gate. The first new output follows the last output index by one.

Keep the latest SR and arrival time for each current or pending source only.
Extend the SR timestamp with RTP-2 against that source's latest presented
timestamp. For a switch from A to B, the caller vouches for a common sender
clock. Both SRs must exist and the projection must fit the signed 64-bit
timeline. An NTP difference greater than half the 32-bit seconds range is
unusable.

- With usable SRs at the common negotiated clock rate, the output anchor is
  `rtp_A + (ts − rtp_B) + floor((ntp_B − ntp_A) · clock / 2^32) − offset_A`.
  Use the signed 64-bit difference of the 32.32 NTP values and the exact
  floored product. Carry the RTP difference directly in ticks. Subtracting
  the old source's offset places the result on the subscriber's timeline.
- Otherwise use `last_out + floor((at_ns − last_at_ns) · clock / 10⁹)`.
- Clamp to at least `last_out + 1`. B's offset is its accepted timestamp
  less this anchor.

`sr_timestamp(now_ns)` consumes the sender report opportunity. With no packet
forwarded since the last report it returns `None` for an RR. With a usable
current SR it returns `rtp + floor((now_ns − sr_at_ns) · clock / 10⁹) − offset`.
Without one it returns `last_out + floor((now_ns − last_sent_ns) · clock /
10⁹)`. Use the presentation time of the latest packet that set or equalled
`last_out` for `last_sent_ns` and `last_at_ns`. Both
answers wrap to 32 bits. A report time before the anchor uses signed floor.

### Codec counters

A counter has one output width per leg. For VP8 and VP9 a picture ID is
absent, 7 or 15 bits. TL0PICIDX is 8 bits and the AV1 frame number is 16.
The caller keys pictures by extended timestamp and TL0 values by their
extended input. Every fragment gets the same retained decision. A key whose
decision has left the `slots` window gives `Full`.

- `Compact` emits last output plus one modulo the output width, closing
  intentional omissions and synthesizing absent fields. Use it for VP8
  picture IDs and for TL0 fed only base pictures. A dependent enhancement
  uses `lookup` of its base picture's TL0, so the counter advances once.
- `Translate` gives the extended input less a constant offset modulo the
  output width. Use it for VP9 IDs and AV1 frame numbers so reference
  differences survive omissions. An absent input is `Absent`, a different
  input width is `Width`. Drop a refused picture and request a keyframe.
- `omit` records a skipped picture under the mode's rule. At a source
  switch `restart(first)` forgets old keys. Start at last output plus one,
  or `first` before any output. Translate establishes the offset on the
  first new value. RTP-7 retains the descriptor for each sent packet.

## RTP-12: State, charges and close

Constructors for histories, logs, pacers, loss windows, BWE arrival windows,
rewrite ranges and frames, and codec counters require positive sizes. Zero
gives `Capacity`.
A RED ring at depth zero keeps nothing and charges nothing. Each constructor
admits its complete charge or returns `Capacity`; drop refunds it. Compute
charges with checked arithmetic rounded up to whole bytes. For a loss window
the bitmap costs `8 · ceil(window / 64)` bytes. Add 17 bytes per index for
two times and the retry count. [MEM-24](budgets.md#mem-24-logical-charges)

Per-packet operations allocate nothing, grow no list and admit no charge.
The caller supplies space for output lists. Each append operation takes an
explicit output bound and checks spare capacity before mutation. RTP-6
owns the partial-result and retry contract. RTP-8 owns feedback refusal
and cursor retention. RTP-9 owns per-cluster reservation.

At the forwarding service's revocation fence, close the rewrite, clear the
history and remove the stream's queued packets. Supply a bound and spare
output slots sufficient to return every queued value for that stream in one
`remove` call. These operations complete synchronously. Later packets drop
and no earlier NACK can retrieve an entry. Dropping the remaining per-stream
state refunds its charge. Once the fence completes, no pending packet for
that stream can leave. Other streams are unaffected.

## RTP-13: Redundant audio (RED)

```hirsel signatures rtp/red
// module red
pub type Error: key = Short | Overrun | Max | Full
pub type WriteError: key = Full()
pub type Block { pt: u8, offset: u16, at: u64, len: u64 }
pub const MAX_OFFSET: u32 = 16383
pub const MAX_BLOCK: u64 = 1023

pub fn parse(mut out: List[Block], pkt: Bytes, from: u64, len: u64, max: u32) -> Result[(), Error]
pub fn primary(pkt: Bytes, from: u64, len: u64) -> Result[Block, Error] noalloc

pub opaque type Ring
pub fn ring(depth: u8) -> Result[Ring, Capacity]
pub fn keep(mut r: Ring, index: u64, ts: u32, pkt: Bytes, from: u64, len: u64)
pub fn write(mut out: Bytes, pt: u8, r: Ring, index: u64, ts: u32, pkt: Bytes, from: u64, len: u64, most: u8, since: u64) -> Result[(), WriteError] noalloc

pub type Redundancy: key = Off | Distance(u8)
pub opaque type Policy: key
pub fn policy(settings: profile.Profile) -> Policy
pub fn distance(p: Policy) -> u8
pub fn on_loss(mut p: Policy, loss: u8, now: u64)
```

This profile carries Opus primaries and redundant copies of the same encoding.
RTC-5 owns session mapping, choice of loss samples and per-leg negotiation.

`parse` appends RFC 2198 §3 block views into the supplied range in wire order,
with payload type, timestamp offset (zero for the primary), byte offset and
length. Empty input, an incomplete header or no final header is `Short`.
Redundant lengths extending beyond the payload give `Overrun`. A zero-length
primary is valid. For a valid payload, count all blocks including the
primary. If the count exceeds `max` return `Max`, and if it exceeds the spare
slots in `out` `Full`. Every error leaves the output as it was. `primary` checks the
same range and returns only the primary. Both readers are stateless.

A stream's ring retains primaries by extended index. A depth above the
maximum ring depth gives `Capacity`; depth zero is defined by RTP-12.
`keep` copies once into the precharged slot at `index mod depth` for a
nonempty ring. A primary longer than the RFC's 10-bit block length clears
the slot. Keeping and writing require no allocation.

`write` tags all blocks with the leg's payload type. Consider distances
through the lesser of `most` and maximum redundancy distance. Include
only an exact retained index at or after `since` whose timestamp offset
lies within the nonzero 14-bit range. The caller sets `since` at a switch or
resumption. Emit eligible copies oldest first and then the current primary.
Distance zero emits just the primary header and payload. `write` claims the
whole payload with `list.fill_within` and never grows `out`: less spare gives
`Full` and appends nothing.

A down-track starts Off. A loss sample in RTP-5 fraction units at or above
a rise threshold immediately raises protection to the corresponding
distance. At the current distance's hold threshold or above, renew its
dwell. After a dwell without a holding sample, the next sample lowers the
distance one step. At the lowest distance that step returns to Off.
A receiving forwarder routes the primary or rebuilds RED for its outgoing
legs. Recovery from a redundant block belongs to the receiver.

## RTP-14: FlexFEC-03

```hirsel signatures rtp/fec
// module fec
pub const HEADER: u64 = 20
pub const SPAN: u16 = 15
pub type Refusal: key = Packet | Stream | Span | Long
pub type WriteError: key = Full()

pub opaque type Group
pub fn group() -> Result[Group, Capacity]
pub fn count(g: Group) -> u8
pub fn clear(mut g: Group) noalloc
pub fn protect(mut g: Group, m: ext.ExtMap, pkt: Bytes, limit: u8) -> Result[bool, Refusal]
pub fn payload_len(g: Group) -> u64 noalloc
pub fn timestamp(g: Group) -> u32
pub fn write(mut g: Group, mut out: Bytes) -> Result[(), WriteError] noalloc

pub type Class: key = Key | Base | Upper
pub opaque type Policy: key
pub fn policy(settings: profile.Profile) -> Policy
pub fn on_report(mut p: Policy, fraction: u8, rtt_ns: Option[u64])
pub fn size(p: Policy, c: Class) -> u8
```

**F1. Wire.** The forwarder writes browser FlexFEC-03 on a separate SSRC.
Use draft-03 §4.2 figure 10 with R and F clear, one protected SSRC, zero
reserved bits and only the first 15-bit mask word (K set). In browser wire
order its first data bit covers SN base itself: a packet at offset `d`
sets `0x4000 >> d`. The browser reader follows the draft's §3.2 indexing
(`base + i`). Section 4.2 describes the same mask as `base + j + 1`.
The 20-byte header and parity body follow §§6.2–6.3. XOR the header recovery
fields and the bytes after the fixed RTP header, zero-extending shorter
packets. With exactly one loss, XOR the other members into the repair and
restore version, length, sequence number and SSRC. The package omits
longer masks, multiple protected SSRCs, fixed-offset repairs, ULPFEC and
the distinct [RFC 8627 §4](https://www.rfc-editor.org/rfc/rfc8627#section-4)
format.

**F2. Mutable extensions.** Treat the negotiated `TransportSeq` and
`AbsSendTime` value bytes as zeros for parity. The forwarder assigns those
values at send time and the browser clears them during recovery. Include
their element headers and all other bytes as sent.

**F3. Groups.** The first packet establishes SSRC, sequence base and group
size within the short mask's span. `protect` refuses an invalid packet as
`Packet`, a packet above the longest protected packet setting (header
included) as `Long`, a different SSRC as `Stream`, or an out-of-span or
repeated offset as `Span`. Refusal preserves the group. For `Stream` or
`Span` on the next packet the caller discards the unfinished group and
starts one with that packet. The preceding packets receive no repair.

A group is full at its chosen size, a frame marker or the last mask bit.
Its timestamp is the last protected packet's. `write` appends the whole
repair, `payload_len` bytes, and clears the group. It claims them with
`list.fill_within` and never grows `out`: less spare gives `Full`, appends
nothing and keeps the group. Group construction reserves space for the longest protected
packet so protection and writing allocate nothing.

**F4. Priority and policy.** Each leg's report block sets its protection
level. Zero loss selects the first level. Positive loss selects the next
level, advancing at each configured positive loss boundary. At or above
the slow RTT, raise either intermediate level one step. For every packet
of a keyframe use the keyframe group size at that level. Other frames
needed by target zero use the base-layer group size. Upper frames receive
no repair. RTC-5 owns the repair packet's RTP header, numbering and pacing.

**F5. FEC and NACK.** Send the repair once, immediately behind its last media
packet and before the next frame. Exclude it from RTX history and ignore
NACKs and report blocks naming the repair SSRC. A recovered packet needs
no NACK. Multiple losses in a protected group still need RTP-6 and RTP-7.

## Build laws

- [RTP law declarations](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/rtp/hirsel.hcfg)
- [Media unit adapter laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/media_bits/vp8-laws.hirsel)
- [SRTP integration laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/srtp/laws.hirsel)
