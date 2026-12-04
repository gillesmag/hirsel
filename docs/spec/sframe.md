# SFrame: end-to-end media encryption

## SFRAME-1: Scope

Hirsel implements two framings for encoded media. `Rfc` uses the SFrame
ciphertext on the wire. `Ranged` uses the same cipher with Hirsel's layout and
trailer (SFRAME-9) so a packetizer can read selected codec fields.

| Specification | Sections used by this profile |
| --- | --- |
| [RFC 9605, August 2024](https://www.rfc-editor.org/rfc/rfc9605) | §§4.2–4.3 ciphertext and header, §§4.4.1–4.4.4 key selection, derivation, encryption and decryption, §§4.5 and 8.1 suite parameters and codepoint, §5.1 sender keys. §§6.1.1–6.1.3, 7.2, 7.4–7.5 and 9.1–9.4 govern stream binding, nonce uniqueness, membership, replay and metadata. |
| [RFC 3711, March 2004](https://www.rfc-editor.org/rfc/rfc3711#section-3.3.2) | §3.3.2 sliding replay window, applied to the SFrame counter in SFRAME-7. |
| [AEAD usage limits, draft-irtf-cfrg-aead-limits-09](https://www.ietf.org/archive/id/draft-irtf-cfrg-aead-limits-09.html#section-5.1) | §§5.1.1–5.1.2 give the AES-GCM bounds underlying the sender's volume limit in SFRAME-5. |
| [RFC 6386, November 2011](https://www.rfc-editor.org/rfc/rfc6386#section-9.1) | §9.1 defines the VP8 bytes used in SFRAME-10. |
| [ITU-T H.264 (08/2021)](https://www.itu.int/rec/T-REC-H.264-202108-S/en) | Annex B and §§7.3.3, 7.4.1, 7.4.1.1 define the byte stream, slice header and NAL emulation prevention. Annex E defines the VUI fields used in SFRAME-10. |
| [ITU-T H.265 (08/2021)](https://www.itu.int/rec/T-REC-H.265-202108-S/en) | Annex B and §§7.3.6.1, 7.4.2, 7.4.2.1 define the corresponding HEVC structures. |

The RTP payload formats are [RFC 6184 §5](https://www.rfc-editor.org/rfc/rfc6184#section-5)
for H.264 and [RFC 7798 §4](https://www.rfc-editor.org/rfc/rfc7798#section-4)
for H.265. SFRAME-10 specifies the bytes left clear for those packetizers.

`hirsel.ai/sframe@1` is published with `hirsel.ai/media_bits@1` from the [realtime repository](https://github.com/hirsel-lang/realtime).
The package performs no I/O and calls no `Foreign` code. Its operations support simulation, explicit
recording and replay under [FFI-8](foreign.md).

## SFRAME-2: Types

`sframe` supplies the sender, receiver and header operations. `ranges` supplies
layouts, wire conversion and codec helpers. Their public types and operations follow.

```hirsel signatures sframe/sframe
pub type Suite = Aes128GcmSha256_128()
pub fn suite_id(s: Suite) -> u16 noalloc

pub type Header { kid: u64, ctr: u64 }
pub type HeaderError = Short | Malformed
pub fn header_len(h: Header) -> u64 noalloc
pub fn encode_header(h: Header, mut out: Bytes) -> Result[u64, Capacity] noalloc
pub fn decode_header(b: Bytes, at: u64) -> Result[(Header, u64), HeaderError] noalloc

pub type Scheme = Fixed(u64) | Ratcheted(Ratchet)
pub type Ratchet { generation: u64, bits: u8, step: u64 }
pub type Follow { generation: u64, bits: u8, step: u64, at: u64, forward: u8, floor: u64 }

pub type Limits { frame_bytes: u64, window: u64, keys: u64, ranges: u64, jump: u64, kept_steps: u8 }
pub type Settings { frame_bytes: Option[u64], window: Option[u64], keys: Option[u64], ranges: Option[u64], jump: Option[u64], kept_steps: Option[u8] }
pub fn limits() -> Limits
pub fn read_limits(input: Bytes, envelope: std.data.Limits) -> Result[Limits, std.data.Report]

pub type SframeError = Invalid | Setting(String) | Framing | Unreserved | Exhausted | Keys | Schedule(schedule.ScheduleError) | Capacity(Capacity)
pub type Discard: key = Malformed | Replayed | TooOld | TooFar | Tampered
pub type OpenError = NoKey(u64) | Discarded(Discard) | Capacity(Capacity)
pub type Sealed { kid: u64, ctr: u64, len: u64 }
pub type Opened { kid: u64, ctr: u64, len: u64 }
pub type Mark { ctr: u64, volume: u64 }

pub opaque type Sender
pub fn sender(suite: Suite, framing: ranges.Framing, scheme: Scheme, take keys: schedule.Schedule, at: u64, from: Mark, l: Limits) -> Result[Sender, (SframeError, schedule.Schedule)]
pub fn current_kid(s: Sender) -> u64 noalloc
pub fn next_ctr(s: Sender) -> u64 noalloc
pub fn reserve(mut s: Sender, frames: u64, volume: u64) -> Result[Mark, SframeError] noalloc
pub fn ratchet(mut s: Sender) -> Result[(), SframeError]
pub fn seal(mut s: Sender, metadata: Bytes, plain: Bytes, mut out: Bytes) -> Result[Sealed, SframeError]
pub fn seal_ranged(mut s: Sender, layout: ranges.Layout, metadata: Bytes, frame: Bytes, mut out: Bytes) -> Result[Sealed, SframeError]

pub opaque type Receiver
pub fn receiver(suite: Suite, framing: ranges.Framing, l: Limits) -> Result[Receiver, SframeError]
pub fn install(mut r: Receiver, id: u64, keys: schedule.Schedule, floor: u64) -> Result[(), SframeError]
pub fn install_from(mut r: Receiver, id: u64, s: Sender, floor: u64) -> Result[(), SframeError]
pub fn install_ratcheted(mut r: Receiver, f: Follow, take keys: schedule.Schedule) -> Result[(), (SframeError, schedule.Schedule)]
pub fn advance(mut r: Receiver, bits: u8, generation: u64, step: u64, take keys: schedule.Schedule, at: u64, floor: u64) -> Result[(), (SframeError, schedule.Schedule)]
pub fn remove(mut r: Receiver, id: u64) -> bool
pub fn remove_generation(mut r: Receiver, bits: u8, generation: u64) -> bool
pub fn open(mut r: Receiver, metadata: Bytes, frame: Bytes, mut out: Bytes) -> Result[Opened, OpenError]
pub fn open_ranged(mut r: Receiver, metadata: Bytes, frame: Bytes, mut out: Bytes) -> Result[Opened, OpenError]

pub fn ratchet_key(base: Bytes) -> Bytes
```

```hirsel signatures sframe/ranges
pub type Escape = Bare | AnnexB
pub type Framing = Rfc | Ranged(Escape)
pub type Range { at: u64, len: u64 }
pub type Layout { ranges: List[Range] }
pub type RangeError = Malformed | TooMany | Unstable | Capacity(Capacity)
pub type Nals { work: Bytes, starts: List[u64] }
pub fn wire_bound(f: Framing, n: u64) -> u64 noalloc
pub fn trailer_bound(l: sframe.Limits) -> u64 noalloc
pub fn none() -> Layout noalloc
pub fn canonical(layout: Layout, n: u64, most: u64) -> bool noalloc
pub fn layout_len(layout: Layout) -> u64 noalloc
pub fn encode_layout(layout: Layout, mut out: Bytes)
pub fn decode_layout(b: Bytes, lo: u64, hi: u64, n: u64, most: u64) -> Option[Layout]
pub fn wire_escape(src: Bytes, lo: u64, hi: u64, mut out: Bytes)
pub fn codec_escape(src: Bytes, lo: u64, hi: u64, mut out: Bytes)
pub fn wire_unescape(w: Bytes, lo: u64, hi: u64, mut out: Bytes) -> bool
pub fn working(frame: Bytes) -> Result[Nals, RangeError]
pub fn unwire(frame: Bytes) -> Option[Nals]
pub fn nal_end(nals: Nals, k: u64) -> u64 noalloc
pub fn starts_clear(nals: Nals, layout: Layout) -> bool noalloc
pub fn starts_len(nals: Nals) -> u64 noalloc
pub fn encode_starts(nals: Nals, mut out: Bytes)
pub fn vp8(frame: Bytes) -> Layout
pub fn h264(frame: Bytes, l: sframe.Limits) -> Result[Layout, RangeError]
pub fn h265(frame: Bytes, l: sframe.Limits) -> Result[Layout, RangeError]
pub fn normalize_h264(frame: Bytes, mut out: Bytes) -> Result[u64, RangeError]
pub fn normalize_h265(frame: Bytes, mut out: Bytes) -> Result[u64, RangeError]
```

`Sender` and `Receiver` are move-only. Neither supports comparison, storage
or encoding as a `key` or `codec`. Construction fixes the framing for the
life of each value.

### Settings

Pass the settings decoded by `read_limits` to the sender or receiver opener.
`limits()` selects the declared defaults. The opener binds the limits for
the life of the value. Range and replay-jump refusals use `Setting` with
the qualified name. An impossible key slot reservation returns `Keys`.

| Setting | Binding |
| --- | --- |
| [`place.sframe.frame_bytes`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L2) | Input frame and wire envelope |
| [`place.sframe.window`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L3) | Replay counters per receiving key |
| [`place.sframe.keys`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L4) | Key slots per receiver |
| [`place.sframe.ranges`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L5) | Clear ranges per layout |
| [`place.sframe.jump`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L6) | Maximum forward counter gap |
| [`place.sframe.kept_steps`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/settings.hirsel#L7) | Retained steps behind each generation's current key |

`Ratchet.bits` and `Follow.bits` supply one through sixteen low KID bits.
`Follow.forward` supplies one through sixteen steps of permitted forward
distance. SFRAME-8 checks that the generation fits the bound retention.

## SFRAME-3: The header

`encode_header` appends the minimal RFC 9605 §4.3 encoding and returns its
length. `header_len` gives that length without writing. `decode_header(b, at)`
returns the header at `at` and the number of bytes it occupies. It returns
`Short` if the config byte or any announced bytes are missing. It returns
`Malformed` for a complete non-minimal encoding, including an extended
value below eight or an extended value with a leading zero. A given KID
and CTR have exactly one accepted encoding.

## SFRAME-4: The key schedule

Hirsel selects only `AES_128_GCM_SHA256_128` (suite `0x0004`).
RFC 9605 §4.4.2 defines the per-KID key and salt. [TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement)
owns their derivation, import length checks, accounting and erasure.
SFRAME-14 defines who may use the resulting schedule. Sealing and opening
with an issued key require no per-frame derivation.

## SFRAME-5: Sealing

`sender` takes the schedule at `at` (SFRAME-14) and starts the scheme at
`Fixed(kid)`, step zero, or at the specified ratchet step (SFRAME-8).
`current_kid` identifies its sending KID. `next_ctr` returns the next CTR.

A fresh key starts at `Mark(0, 0)`. A resumed key starts at its durably
stored `Mark(ctr, volume)`. The reservation ceiling initially equals that
mark. The sender cannot seal until it has reserved both a counter and
enough volume for the frame.

`reserve(s, frames, volume)` raises the ceiling to cover `next_ctr + frames`
and `spent + volume`, each capped at the key's limit. It returns the ceiling
without consuming any of it. The caller stores the new ceiling durably
before spending past the old one. Restarting at the stored ceiling skips
unused counters and volume. This implements RFC 9605 §9.1 across crashes.

The last CTR is reserved for exhaustion. Each sending key may spend up to
`2^34` volume units. A frame costs `1 + ceil(plaintext_bytes / 16) +
ceil(aad_bytes / 16)`. For the ranged framing, the plaintext is the hidden
bytes and the AAD is the complete SFRAME-9 AAD. This counts the frames and
blocks in the GCM confidentiality bound. The receiver keeps no volume
counter. The sender has no lifetime timer.

`seal` appends the RFC 9605 §§4.2 and 4.4.3 ciphertext using the caller's
metadata. `Sealed(kid, ctr, len)` names the key, counter and exact appended
length. Success consumes one counter and the frame's volume. A refusal
leaves the sender and output unchanged. The first applicable refusal wins.

1. `Framing` for the wrong sealing operation.
2. `Invalid` if the plaintext exceeds `Limits.frame_bytes`.
3. `Exhausted` if the next CTR is `2^64 − 1`, the volume is at or above its
   limit, or this seal would exceed it. A mark already at exhaustion also
   makes `reserve` return `Exhausted`.
4. `Unreserved` if the counter or volume falls outside the reservation.
5. `Capacity(c)` if the output lacks spare space. Its `requested` is the
   result length. A TLS-8 AAD scratch refusal also returns `Capacity(c)`.

Each simulcast or SVC layer frame takes its own CTR. The layers of one
stream may draw from the same sequence. SFRAME-13 governs stream identity.

## SFRAME-6: Opening

`open` appends verified plaintext and returns `Opened(kid, ctr, len)`,
where `len` is the exact appended length. The following checks are in
order. On refusal the caller receives no plaintext, and the replay window
and current ratchet step remain unchanged.

1. Return `Discarded(Malformed)` for the wrong framing, a frame longer
   than `Limits.frame_bytes + max_header_len + tag_len`, a header that fails
   SFRAME-3, or an incomplete tag. The maximum header length is 17 bytes
   and the suite's tag is 16 bytes.
2. Select the SFRAME-8 key by KID. If none matches, return `NoKey(kid)`.
   The caller may buffer the frame and retry when it installs the key.
3. Apply SFRAME-7. A replay refusal is `Discarded(reason)`.
4. Return `Capacity(c)` if the spare output is shorter than the plaintext
   (frame length minus header and tag lengths).
5. Authenticate under RFC 9605 §4.4.4 with the caller's metadata. Tag
   failure returns `Discarded(Tampered)`. A TLS-8 scratch refusal returns
   `Capacity(c)`.
6. Commit a forward step under SFRAME-8, then mark the CTR and deliver the
   plaintext. A commit refusal returns `Capacity(c)`.

Discard reasons are local. The receiver never sends them to the peer.
RFC 9605 §4.4.4 recommends externally indistinguishable processing.
Hirsel rejects malformed frames and replays before AEAD authentication,
so it gives no equal-time guarantee for these paths.

## SFRAME-7: The replay window

RFC 9605 §9.3 leaves receive-side replay protection to the application.
Every Hirsel receiver enforces it independently for each receiving key
using the RFC 3711 §3.3.2 window with a caller-supplied floor and optional
forward jump bound. Removing a key discards its window.

Let `W = Limits.window` and `highest` be the highest CTR accepted for this
key. The receiver checks each CTR in the following order.

1. Below `floor`, return `TooOld`.
2. When `Limits.jump` is enabled, use `highest` as the anchor, or `floor`
   if the window is empty. More than `Limits.jump` counters above the
   anchor is `TooFar`.
3. In an empty window or above `highest`, the CTR is eligible.
4. At or below `highest − W`, return `TooOld`. Inside the window a CTR
   already accepted is `Replayed`. Other counters are eligible.

Only successful opens mark a CTR. With the jump bound off, a genuine
forward gap of any size is eligible. With it on, an authentic frame
beyond the bound is also refused. A member who knows the key can produce
authentic frames (RFC 9605 §7.2). The jump bound limits how far one such
frame can move the window, including the first frame.

Install and advance use the supplied floor. A forward ratchet step starts
with floor zero. If the first frame at that step arrives beyond the jump
bound, the caller needs `advance` with a suitable floor. A receiver that
restarts or reinstalls a key accepts its history again from the new floor.
SFRAME-13 specifies what floor to distribute.

## SFRAME-8: Sender keys and the ratchet

RFC 9605 §5.1 defines the key derivation and how generation and step share
the KID. A Hirsel generation must fit in `64 − bits` bits. It claims the
whole block of `2^bits` KIDs starting at `generation << bits`. Low bits
may repeat after a full turn of the block, under a different step key.

### Sending

`ratchet` advances a ratcheted sender one step and retires the old sealer.
The new key starts with counters and ceiling at `Mark(0, 0)`. Reserve and
store the new `(step, ceiling)` before sealing at that step. A crash before
that write resumes at the old stored step and ceiling.

`ratchet` returns `Invalid` on a fixed sender and `Exhausted` at step
`2^64 − 1`. A schedule refusal, including `Schedule(Capacity(c))` or
`Schedule(Invalid)` for a KID outside the send block, leaves the sender
able to seal at its old step.

### Installing receive keys

`install` borrows a schedule to install a fixed KID at the supplied floor.
`install_from` borrows the sender's schedule for the same operation.
An overlapping claim is `Invalid`, including a duplicate fixed KID,
a fixed KID inside a generation, or an overlapping generation.

`install_ratcheted` takes a schedule and a `Follow`. The generation starts
at `Follow.step` with `Follow.floor`. Its `keep` is the receiver's
bound `kept_steps`. Require `forward ≤ keep` and
`keep + 1 + forward ≤ 2^bits` so each low KID selects at most one retained,
current or forward step. These constraints refuse with
`Setting("place.sframe.kept_steps")`. Both `install_ratcheted` and `advance` return `Invalid`
before issuing an opener if the supplied schedule's send block overlaps
the generation's KID block. SFRAME-14 applies to the step of the imported
bytes.

A fixed key counts once against `Limits.keys`. A generation reserves
`keep + 1` slots at install. An install above that limit returns `Keys`.
Following and advancing require no eviction of another generation.
Old generations remain available for reordered frames until removal.
`remove_generation` returns false and changes nothing for invalid
`bits`, a generation that does not fit, or an absent generation of that
width at that block.

### Following and advancing

For current step `s`, try a retained or current key with the received low
bits first. Otherwise let `d = (low − s) mod 2^bits`. Only a distance
from one through `forward` selects a candidate for step `s + d`; a KID
without a matching step gives `NoKey(kid)`.

Trying a forward key leaves the schedule at `s`. The last candidate is
charged to the current memory limit, outside `Limits.keys`. Repeated
frames at the same distance need one opener issue for that distance and
one AEAD open per authentication attempt. A failed authentication keeps
the candidate. A change of distance replaces it. A commit, explicit
advance or removal ends that candidate's lifetime.

A successful forward open advances to `s + d`, retaining held steps in
`[s + d − keep, s + d)` with their windows. The receiver also makes the
intermediate steps `s + j` available for `max(1, d − keep) ≤ j < d`,
each with floor zero. These changes commit together. An intermediate
capacity refusal returns the frame's `Capacity(c)` without moving the
schedule, marking the frame or publishing a partial set of keys. The
caller can retry. Older steps lose their openers and windows.

Keeping at least `forward` steps means that one forward commit cannot
evict the step it jumps from. Successive authenticated commits can still
move that step out of reach.

`advance` installs a supplied schedule and floor at a later step, including
when the receiver misses more than `forward` steps. An unknown generation
or a step at or below its current step is `Invalid`. Previously held
steps in `[step − keep, step)` keep their windows. Older steps and the old
schedule are released. Refusal returns the supplied schedule and leaves the
generation unchanged.

## SFRAME-9: The ranged framing

Hirsel's ranged framing lets a WebRTC encoded transform protect a frame
before its codec packetizer reads it. RFC 9605 defines the AEAD inputs.
Hirsel defines the body, metadata and trailer below. The chosen framing
is a property of the key. The AAD contains no framing identifier.
SFRAME-13 binds a base key to the same framing at both ends.

### Layout and lengths

A layout lists clear ranges `(at, len)` in working-form byte offsets.
Each range has positive length and ends within the frame. Ranges are in
ascending order with at least one intervening byte. The count may not
exceed `Limits.ranges`.

`enc(layout)` encodes the count, then a gap and length for each range.
The gap is relative to the end of the preceding range, or to offset zero
for the first. Each integer uses minimal unsigned LEB128 and is below
`2^32`.

For `Ranged(Bare)`, the working form is the input frame. For
`Ranged(AnnexB)`, it contains the four-byte start codes and unescaped NAL
bodies described below. Let `clear` concatenate the bytes inside the
ranges and `secret` concatenate those outside, in frame order.

`enc(starts)` encodes the NAL count followed by the gap from the end of
each preceding start code to the start of the next, using offset zero as
the initial end. All integers use minimal unsigned LEB128. Starts at
offsets 0 and 8 give `02 00 04`. Bare framing encodes the empty list as
`00`. Authenticating these positions distinguishes a NAL boundary from
identical bytes in an unescaped NAL body.

Capacity checks use two bounds.

- `wire_bound(f, n) = n` for RFC or bare framing, and
  `n + floor(n / 2) + 1` for Annex B.
- `T(l) = trailer_bound(l) = 16 + 17 + 5 + 10·l.ranges + 2`. The terms
  bound the tag, header, layout count, gap/length pairs and trailer
  length field, respectively.

### Sealing

1. Use SFRAME-5's refusal order. A sender with RFC framing returns
   `Framing`. Return `Invalid` for an input longer than `Limits.frame_bytes`,
   a noncanonical layout, or a violation of the Annex B input rules.
   Apply the exhaustion and reservation checks to the hidden plaintext
   and full AAD. The final output-space check requests
   `wire_bound(framing, working_length + actual_trailer_length)`.
   The exact escaped length depends on the ciphertext.
2. Seal `secret` using the RFC operation with additional metadata
   `enc(layout) ‖ enc(starts) ‖ clear ‖ metadata`. The complete AAD
   starts with the SFrame header followed by those bytes. The layout and
   start encodings delimit themselves, and the layout fixes the clear
   byte count.
3. Leave each clear byte at its working-form offset and replace each
   secret byte, in order, with its ciphertext byte.
4. Append `tag ‖ header ‖ enc(layout) ‖ L`. Encode
   `L = len(header) + len(enc(layout))` as two bytes, big-endian.
5. Under Annex B, apply the wire escape at the input frame's NAL
   boundaries. The trailer belongs to the last NAL.
6. Return `Sealed(kid, ctr, len)` with the exact appended wire length.
   A refusal consumes no counter.

### Opening

1. Refuse the wrong framing or a frame longer than
   `wire_bound(framing, Limits.frame_bytes + T(l))` as `Discarded(Malformed)`.
2. Under Annex B, find the start codes and wire-unescape each NAL.
   Refuse a NAL outside the image of the wire escape.
3. Let `n` be the resulting length. Require `n ≥ 20`. Read `L` from the
   final two bytes and require `L ≥ 2` and `n ≥ L + 18`. Decode the header
   at offset `n − L − 2` under SFRAME-3. The layout must fill the
   remainder of the `L` bytes exactly and be canonical for a body of
   `n − L − 18` bytes. The 16 bytes immediately before the header are the
   tag. Under Annex B every start code must lie wholly in a clear
   range. A format failure is `Discarded(Malformed)`.
4. Check the spare output against `wire_bound(framing, body_length)`.
   A short buffer returns `Capacity(c)` with that bound as `requested`.
5. Apply SFRAME-6 starting at key lookup. With sufficient output space,
   `NoKey(kid)` and SFRAME-7 replay refusals take precedence over
   `Capacity(c)` for temporary storage. The RFC ciphertext is
   `header ‖ secret(body) ‖ tag`. Form the same metadata as on seal,
   using the received layout, the observed starts and the clear bytes
   from the body. Only the trailer, start codes and escapes need parsing
   before authentication. Parsing is total and linear in the bounded
   input. The four-byte start codes bound their count by the frame
   length divided by four.
6. On success append the body with the opened bytes at their secret
   positions. Under Annex B apply the codec escape below. This restores
   the original input bytes. Return their exact count in `Opened.len`.
   A refusal appends nothing and preserves the receiving state of
   SFRAME-6.

### Annex B frames

The input must begin with a four-byte start code (`00 00 00 01`), use
four-byte start codes throughout, and cover each code with a clear
range. Each NAL body must have the canonical codec escape and must not
end in `00`. WebRTC depacketizers reconstruct four-byte starts and may
strip trailing zeros. SFRAME-10 specifies normalization before sealing.

Within a NAL the codec's interior escape inserts `03` after two emitted
zeros when the next input byte is at most `03`. The insertion interrupts
the run of zeros. Its inverse removes the prevention byte. The working
form retains the start codes and uses the unescaped body of each NAL.

| Conversion | Rule at the NAL boundary |
| --- | --- |
| Wire escape | Apply the interior escape. If the result ends in `00` followed by zero or more `03` bytes, append a single `03`. Use the input boundaries even if ciphertext resembles a start code. |
| Wire unescape | Split on four-byte start codes. Reject a body ending in `00`. If it ends in `00` followed by one or more `03` bytes, remove the last `03`. Undo the interior escape and accept only if wire-escaping the result reproduces the received body exactly. |
| Codec escape | Apply the interior escape and append `03` after a pair of zeros at the end of the interior-escaped body. Use this escape for the opened output. |

For example, the wire bodies for `41 00` and `41 00 03` end in one and
two `03` bytes, respectively. This also applies to a wholly clear NAL.
A parser before decryption can see the extra tail byte. Interior
prevention bytes near a clear/secret boundary may change, but clear
codec fields retain their unescaped values. Wire conversion is
deterministic and requires no further seal or counter.

## SFRAME-10: Codec range rules

The sender computes the layout. The receiver reads it from the trailer.
The following range choices apply in working-form offsets.

| Codec and helper | Framing | Bytes left clear |
| --- | --- | --- |
| Opus, `none()` | `Ranged(Bare)` | None. Audio-level routing reads the RTP header extension. |
| VP8, `vp8` | `Ranged(Bare)` | First 10 bytes of a keyframe or 3 of an interframe, clipped to the frame length. The frame tag's P bit selects the case (RFC 6386 §9.1). Every input has a layout. |
| H.264, `h264` | `Ranged(AnnexB)` | Every start code, every one-byte NAL header, the whole SPS and PPS (types 7 and 8), and the slice header prefix for types 1 and 5. |
| H.265, `h265` | `Ranged(AnnexB)` | Every start code, every two-byte NAL header, the whole VPS, SPS and PPS (types 32–34), and the slice segment header prefix for types 0–9 and 16–21. |

A slice prefix occupies whole bytes through the parameter-set ID, even
when the field ends within a byte. For H.264 this covers
`first_mb_in_slice`, `slice_type` and `pic_parameter_set_id`. For H.265 it
covers `first_slice_segment_in_pic_flag`, `no_output_of_prior_pics_flag`
when present for IRAP, and `slice_pic_parameter_set_id`. A depacketizer
can thus resolve a non-IDR H.264 slice's PPS before decryption. For NALs
such as SEI and AUD, the payload beyond the header stays encrypted.

`h264` and `h265` check the NAL headers and merge adjacent clear spans.
They return `TooMany` when the merged layout exceeds `Limits.ranges`.
They return `Malformed` for input that violates the SFRAME-9 Annex B
rules, an invalid or truncated NAL header, a slice that ends before
its PPS ID, or an H.264 SPS that cannot be parsed through its VUI.

### Normalization and H.264 SPS stability

Before computing a layout, use `normalize_h264` or `normalize_h265`.
They convert three-byte start codes to four and strip trailing zero
bytes. H.264 also normalizes the SPS for libwebrtc's incoming
`SpsVuiRewriter`. A depacketizer can rewrite a clear SPS before the
receive transform sees it, invalidating the authenticated frame.

`h264` returns `Unstable` if any of these conditions hold.

- The SPS has no VUI.
- The VUI has no bitstream restriction.
- `max_num_reorder_frames` is nonzero or `max_dec_frame_buffering`
  exceeds `max_num_ref_frames`.

`normalize_h264` adds missing VUI or restriction data. It writes
`max_num_reorder_frames = 0` and
`max_dec_frame_buffering = max_num_ref_frames`. When adding the
restriction it writes `motion_vectors_over_pic_boundaries_flag = 1`,
`max_bytes_per_pic_denom = 2`, `max_bits_per_mb_denom = 1` and both
`log2_max_mv_length_*` fields as 16. For an existing restriction it
changes the last two values only. It re-escapes the SPS and strips
trailing zeros. The normalized SPS is a fixed point of the incoming
rewrite without a supplied colour space. A native sender emits no
B-frames, since the rewritten SPS tells the decoder not to reorder.

## SFRAME-12: MoQ objects

[MOQ-4](moq.md#moq-4-data-streams-and-datagrams) owns the per-object
binding for RFC framing.

## SFRAME-13: What the caller does

The application owns key distribution and KID assignment (RFC 9605
§§5.1 and 9.2), framing per track, packetization, buffering after
`NoKey`, and every clock.

- Distribute keys over an end-to-end secure channel. Give a joining
  member the current step's key, its step and the sender's current CTR.
  The caller decides when to ratchet. On removal of a member, distribute
  a fresh generation to the remaining members.
- Give each sender its own base key or disjoint KIDs under the shared
  group profile in SFRAME-14. Issue each sender key once to one run.
  The issuer controls reuse across runs and keys one ratchet step
  apart. Prefer a fresh key per run. Treat a granted send key as
  resumed unless the issuer identifies it as fresh for this run.
  Resume with the stored step and SFRAME-5 reservation ceiling.
- Install the distributed CTR as the receiver's floor, including after
  restart or re-subscription. With the jump bound enabled, that floor
  must be within `Limits.jump` below the sender's current CTR. Set the
  bound to accommodate legitimate gaps such as dropped simulcast layers.
- Use the same framing at every endpoint using a base key. Give each
  media stream its own sender and KID. Encodings of one simulcast stream
  or layers of one SVC stream may share them. The header identifies no
  track. If a deployment must share across streams, bind a track ID in
  metadata to prevent cross-track substitution and size the window for
  their combined frame rate.
- Use authenticated metadata only after `open` succeeds (RFC 9605 §9.4).
  Count `Discard` reasons and `NoKey` per track. An elevated `Tampered`
  rate is a forgery signal.
- If recording is enabled, a member's tape contains base keys delivered
  as program bytes in the recorded `aead_open`. Protect the tape as a
  media key. A granted key produces no such copy.

For E2EE tracks the SFU routes on the RTP header and dependency
descriptor. Codec inspection uses only SFRAME-10's clear bytes,
including the parameter-set check. RED block bodies are opaque.
[RTC-6](webrtc.md#rtc-6-layers-dynacast-and-active-speakers)

## SFRAME-14: Keys from a TLS-8 schedule

Senders and receivers accept only TLS-8 SFrame schedules. Import a
granted secret with `import_sframe`. For base-key bytes held by the
program, use `secret.seal` immediately, then the same import. On this
path sealing zeroes the source buffer and the import zeroes the bytes
it spends. The program remains responsible for any other copies.
TLS-8 requires a 16–64 byte base key and returns `Invalid` for another
length. Its import, ledger, erasure and charge rules apply.

Schedules expose neither base keys nor derived keys, salts or ratchet
outputs as bytes. A distributor that already holds bytes may use
`ratchet_key` to compute the RFC 9605 §5.1 successor. It keeps the
latest key with its step to distribute on join or resume. This helper
cannot export a granted key.

### Direction and ownership

RFC 9605 §4.4.1 marks direction per base key and prohibits multiple
encrypting senders with the same base key. Hirsel's shared-group profile
applies direction per (base key, KID), so members can hold a common
base while using disjoint derived sending keys. The import grant fixes
the allowed KIDs. A receive grant only opens. A send grant seals inside
its aligned block and opens outside it.

| Use | Import and library operation |
| --- | --- |
| Sender keys | Use `sframe_import(send,<generation << bits>,<bits>)` for the sender and `sframe_import(receive)` for receivers. A narrower send block refuses the first ratchet outside it. |
| Fixed sender key | Use `send,<kid>,0` to seal for that KID and a receive grant to open it. |
| Shared group key | Give each member one `send,<own kid>,0` grant. Use a fixed sender and `install_from` for the other members' KIDs. Rekey with a fresh group key. |

Within a run, a repeated import of a spent designation is `Spent`.
A second send import of equal bytes is also `Spent`, by any route.
A sender owns its schedule and sealer exclusively. A fixed-key receiver
borrows the schedule for issue and keeps its opener. The caller may drop
the schedule after installing its KIDs. A retained opener can open only
its step and KID and cannot derive another. TLS-8 defines what remains
in a dropped AEAD key, including the non-VAES erasure limit.

### Issuing keys and refusing operations

`at` in `sender`, `Follow` and `advance` names the step of the imported
bytes. Use zero for an initial grant or fresh key and the distributor's
step for a key received later. The target is the scheme or receive
step. A target below `at` or farther above it than TLS-8's maximum
schedule distance (`2^16`) returns `Invalid`.

The sender obtains the sealer for the target step and KID with
`from.ctr` as its floor. Following or advancing obtains the target
opener and moves the owned schedule to that step on success. Fixed
installs issue for the schedule's current step. A schedule of the wrong
kind, sealing outside the send block, or opening inside it gives
`Schedule(Invalid)`.

The library decides its `Invalid` and `Keys` refusals before schedule
issue. An issue failure gives `Schedule(e)` and installs nothing. A
constructor or explicit advance that takes a schedule returns it unmoved
on refusal. During frame processing, SFRAME-5, SFRAME-6 and SFRAME-8
govern capacity refusals and their effect on counters and windows.

TLS-8 charges each packet operation one step independent of frame
length. Sealing or opening under an installed key uses one such operation.
A sender resume issues its sealer in one schedule operation. In RFC framing with nonempty metadata the AAD scratch charge is
the header length plus the metadata length. Ranged framing supplies the
whole SFRAME-9 AAD together, with no extra metadata argument. The
per-step KID ledger, schedule, sealer, opener and run-lifetime send-key
registry charges follow [TLS-8](tls.md#tls-8-packet-ciphers-and-key-agreement).
The replay and ratchet bounds in SFRAME-7 and SFRAME-8 apply in
addition to those charges.

## Laws

- [SFrame sealing and replay](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/laws.hirsel)
- [Sender and receiver keys](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/key_laws.hirsel)
- [Codec ranges and normalization](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/codec_laws.hirsel)
- [RFC vectors](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/vectors.hirsel) and [independent oracle](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/sframe/oracle.py)
- [SFU clear-range routing](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/e2ee_laws.hirsel)
- [Core schedule laws](../../core/std/tests/sframe_schedule.hirsel)
