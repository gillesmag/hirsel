# Media over QUIC

The Hirsel `moq` endpoint and relay use [MOQT draft-23](https://www.ietf.org/archive/id/draft-ietf-moq-transport-23.html).
Section references below are to that edition. The profile uses the following wire definitions.

| Subject | Normative sections |
| --- | --- |
| Tracks, names, locations, object states and properties | §§2, 8.2, 8.4, 8.7 |
| Object scheduling and delivery timeouts | §§5.1.2, 5.2, 10.1–10.2 |
| Binding, SETUP, control and request stream lifetimes, request IDs | §§6.1–6.4, 9.1 |
| Relay, caching and FETCH | §§3.2, 7 |
| Control message formats, parameters and token encoding | §§8.1, 8.3, 8.9, 9 |
| Object datagrams, subgroup streams, fetch streams and errors | §§11–12 |

The native `moqt` binding negotiates ALPN `moqt-23` over [QUIC](quic.md)
(RFC 9000 §7.1, RFC 9221 §§3–5). The browser binding offers `moqt-23` in
`WT-Available-Protocols` over [WebTransport](webtransport.md)
(draft-ietf-webtrans-http3-17 §§3–4). Both require QUIC DATAGRAM (§6.2).
MOQ-9 specifies negotiation failures.

The package runs without socket I/O. One endpoint can publish and subscribe.
The relay serves the sessions registered with it. Inter-relay routing and
application catalogs and packaging are outside this profile. MOQ-4 defines
the per-object binding for RFC 9605 §§4.3–4.4 ([SFrame](sframe.md)).

## MOQ-1: Shape

```hirsel signatures moq/moq
pub opaque type Session
pub opaque type Relay
pub opaque type LinkId: key

pub type LinkStream: key = LinkStream(u64)

pub type LinkReadError = StreamReset(u64) | Refused(MoqError)

pub type AddressMode: key = InUri | InSetup

pub type LinkEvent =
    Ready(max_datagram: u64)
  | InvalidProtocol
  | Opened(stream: LinkStream, bidi: bool)
  | Readable(LinkStream)
  | Writable(LinkStream)
  | Acked(LinkStream)
  | Reset(stream: LinkStream, code: u64, final_size: u64)
  | Stopped(stream: LinkStream, code: u64)
  | Datagram(quic.PayloadSlice)
  | Closed(code: u64)

pub type AddressedEvent {
    link: LinkId,
    event: LinkEvent
}

pub type LinkOps[D] {
    address_mode: fn(D, LinkId) -> Option[AddressMode],
    max_datagram: fn(D, LinkId) -> u64,
    open: fn(mut D, LinkId, bool) -> Result[LinkStream, MoqError],
    read: fn(mut D, LinkId, LinkStream, mut Bytes) -> Result[(u64, bool), LinkReadError],
    write: fn(mut D, LinkId, LinkStream, Bytes, bool) -> Result[u64, MoqError],
    write_slice: fn(mut D, LinkId, LinkStream, take quic.PayloadSlice, bool) -> Result[u64,
        MoqError],
    reset: fn(mut D, LinkId, LinkStream, u64, u64) -> Result[(), MoqError],
    stop: fn(mut D, LinkId, LinkStream, u64) -> Result[(), MoqError],
    priority: fn(mut D, LinkId, LinkStream, quic.Priority) -> Result[(), MoqError],
    send_datagram: fn(mut D, LinkId, take quic.FramedSlice, quic.Priority, u64) -> Result[(),
        MoqError],
    drop_datagrams: fn(mut D, LinkId, u64) -> u64,
    close: fn(mut D, LinkId, u64, Bytes),
}

pub type LinkIo[D] {
    driver: D,
    ops: LinkOps[D]
}

pub opaque type LinkRegistry
pub type MixedDriver {
    q: quic.Endpoint,
    w: Option[webtransport.Endpoint],
    links: LinkRegistry
}
pub type Role: key = Publisher | Subscriber | Both
pub type RequestId: key = RequestId(u64)
pub type Scope: key = Scope(Bytes)
pub type Mode: key = Subgroup | Datagram
pub type Object {
    track: codec.TrackName,
    group: u64,
    subgroup: u64,
    id: u64,
    mode: Mode,
    publisher_priority: u8,
    status: codec.ObjectStatus,
    properties: Bytes,
    payload: quic.PayloadSlice
}
pub type Limits: key {
    requests: u32,
    tracks: u32,
    control_bytes: u32,
    object_bytes: u64,
    filter_ranges: u16,
    max_early_streams: u16,
    max_timeout_ms: u64,
    max_buffered: u64,
    duplicate: DuplicatePolicy
}
pub opaque type DuplicatePolicy: key
pub type SettingsError = Data(std.data.Report) | Range(String)
pub type OpenError = Unbound | Setting(String) | Grant(Capacity)
pub fn default_limits() -> Limits
pub fn read_limits(input: Bytes, envelope: std.data.Limits) -> Result[Limits, SettingsError]
pub fn check_limits(limits: Limits) -> Result[(), String]
pub fn session_bytes(limits: Limits) -> u64 noalloc
pub type RelayLimits: key {
    cache_groups: u32,
    cache_bytes: u64,
    per_track_cache_bytes: u64,
    max_objects_per_group: u32,
    max_object_bytes: u64
}
pub type Event = Setup(authority: Bytes, path: Bytes, token: Option[Bytes]) | Subscribe(id: RequestId, track: codec.TrackName, filter: codec.Filter, priority: u8, token: Option[Bytes]) | Publish(id: RequestId, track: codec.TrackName, token: Option[Bytes]) | Fetch(id: RequestId, track: codec.TrackName, from: codec.Location, to: codec.Location, token: Option[Bytes]) | TrackStatus(id: RequestId, track: codec.TrackName, include_properties: bool, token: Option[Bytes]) | PublishNamespace(id: RequestId, prefix: codec.Namespace, token: Option[Bytes]) | SubscribeNamespace(id: RequestId, prefix: codec.Namespace, token: Option[Bytes]) | SubscribeTracks(id: RequestId, prefix: codec.Namespace, params: List[codec.Param], token: Option[Bytes]) | Received(object: Object, header_at: u64) | Unknown(track: codec.TrackName, from: codec.Location, to: codec.Location) | Malformed(track: codec.TrackName) | Done(id: RequestId, code: u64) | NewGroup(id: RequestId, group: u64) | Goaway(uri: Bytes) | Closed(code: u64)
pub type RelayEvent = Authorize(session: u32, id: RequestId, scope: Scope, track: codec.TrackName, token: Option[Bytes]) | TrackStatus(session: u32, scope: Scope, id: RequestId, track: codec.TrackName, include_properties: bool, token: Option[Bytes]) | PublishNamespace(session: u32, scope: Scope, id: RequestId, prefix: codec.Namespace, token: Option[Bytes]) | SubscribeNamespace(session: u32, scope: Scope, id: RequestId, prefix: codec.Namespace, token: Option[Bytes]) | SubscribeTracks(session: u32, scope: Scope, id: RequestId, prefix: codec.Namespace, params: List[codec.Param], token: Option[Bytes]) | Evicted(scope: Scope, track: codec.TrackName, groups: u32, size: u64) | Ended(session: u32, code: u64)
pub type MoqError = Closed | Role | State | Limit | Track | InvalidParam | Wire(codec.WireError) | Quic(quic.QuicError) | Web(webtransport.WtError)

pub fn mixed_driver(take q: quic.Endpoint, take w: Option[webtransport.Endpoint], max_links: u64) -> LinkIo[MixedDriver]
pub fn mixed_ops() -> LinkOps[MixedDriver]
pub fn native_link(mut d: MixedDriver, c: quic.ConnectionHandle) -> Option[LinkId]
pub fn web_link(mut d: MixedDriver, s: webtransport.SessionHandle) -> Option[LinkId]
pub fn retire_link(mut d: MixedDriver, id: LinkId)
pub fn native_events(mut d: MixedDriver, events: List[quic.Event], mut out: List[AddressedEvent])
pub fn web_events(mut d: MixedDriver, events: List[webtransport.Event], mut out: List[AddressedEvent])
pub fn link_session[D](io: LinkIo[D], link: LinkId, side: schedule.Side, role: Role, limits: Limits, grant: u64) -> Result[Session, OpenError]
pub fn receive[D](mut s: Session, mut io: LinkIo[D], now: u64, events: List[AddressedEvent], mut out: List[Event])
pub fn poll[D](mut s: Session, mut io: LinkIo[D], now: u64) -> Option[u64]
pub fn accept_setup[D](mut s: Session, mut io: LinkIo[D], take ok: Result[Scope, u64])
pub fn accept[D](mut s: Session, mut io: LinkIo[D], id: RequestId, ok: Result[(), u64])
pub fn subscribe[D](mut s: Session, mut io: LinkIo[D], now: u64, track: codec.TrackName, f: codec.Filter, priority: u8, token: Option[Bytes]) -> Result[RequestId, MoqError]
pub fn publish[D](mut s: Session, mut io: LinkIo[D], now: u64, o: Object) -> Result[(), MoqError]
pub fn end_track[D](mut s: Session, mut io: LinkIo[D], track: codec.TrackName, code: u64)
pub fn cancel[D](mut s: Session, mut io: LinkIo[D], id: RequestId, code: u64)
pub fn close[D](mut s: Session, mut io: LinkIo[D], code: u64, reason: Bytes)
pub fn default_scope(authority: Bytes, path: Bytes) -> Scope

pub fn relay(limits: RelayLimits) -> Relay
pub fn relay_add(mut r: Relay, take s: Session) -> u32
pub fn relay_receive[D](mut r: Relay, mut io: LinkIo[D], now: u64, events: List[AddressedEvent], mut out: List[RelayEvent])
pub fn relay_authorize[D](mut r: Relay, mut io: LinkIo[D], now: u64, sid_in: u32, id: RequestId, ok: Result[(), u64])
pub fn relay_poll[D](mut r: Relay, mut io: LinkIo[D], now: u64) -> Option[u64]
```

Track names, filters and object status are declared in `moq.codec`.

```hirsel signatures moq/codec
pub type Namespace: key = Namespace(List[Bytes])
pub type TrackName: key {
    ns: Namespace,
    name: Bytes
}
pub type Location: key {
    group: u64,
    object: u64
}
pub type Filter: key = NoFilter | RelativeStart(groups: u64) | AbsoluteStart(start: Location) | GroupEnd(start: Location, end_group: u64) | AbsoluteRange(start: Location, end: Location) | NextObject
pub type ObjectStatus: key = Normal | EndOfGroup | EndOfTrack
```

The socket owner registers a native connection or a WebTransport CONNECT with the
mixed driver. A driver admits up to `max_links` live registrations. Each new
registration has a fresh `LinkId`, including after transport handle reuse.
Before reusing a transport handle, the owner translates its events at ingress.
HTTP/3 events go through WebTransport to `web_events`. A terminal event or local close retires the link.
An owner disposing of the transport directly drains or discards its raw events
before retirement. In-flight addressed events reach only their original session.

`Ready` reports usable datagram bytes after transport framing. SETUP waits for
CONNECT acceptance on WebTransport. `AddressMode` selects SETUP addressing on
native QUIC and URI addressing on WebTransport. Stream priority, reliable reset,
acknowledgment and datagram purge apply to the owning link on the shared endpoint.

`end_track` sends PUBLISH_DONE for every subscription to a track the session
publishes. `close` ends the session with the supplied code and reason.

## MOQ-2: Control

SETUP options follow §§9.1.1–9.1.8. For the seven opening request types,
their responses, updates and cancellation, see §§6.3–6.4 and 9.
`Event.Setup` exposes AUTHORITY, PATH and the optional token. The application's
`accept_setup` decision fixes the session's scope or closes it with the supplied
code. `default_scope` uses AUTHORITY and the path before the query.
Each request admitted for an application decision carries its own optional token.
MoQ advertises MAX_AUTH_TOKEN_CACHE_SIZE zero and retains no token beyond the
request that carried it. MOQ-6 applies this decision to relay operations.

The session grants `Limits.requests` bidirectional streams and raises credit
as requests end. A relay unable to open an upstream request in time returns
REQUEST_ERROR with UNAVAILABLE or TIMEOUT (§7.4). The sender respects the peer's
MAX_CONTROL_MESSAGE_SIZE. The receiver checks its own limit at the length prefix
before buffering the body.

- For MAX_CONTROL_MESSAGE_SIZE (0x09), §8.3 gives odd keys a byte length and
  §9.1.8 describes a varint value. Hirsel requires the bytes to contain exactly
  one varint, else MALFORMED_KEY_VALUE. A value below the §9.1.8 minimum
  of 65535 yields PROTOCOL_VIOLATION.
- REDIRECT (§9.4.2.1) uses the GOAWAY URI bound (§9.2) for its Connect URI.
- NAMESPACE (0x08) requires an empty parameter list. Section 9.15 carries the
  count, but §9.19 assigns no parameters to that message. REQUEST_UPDATE and
  REQUEST_OK accept only parameters allowed for the request on that stream.
- A second SETUP or a disallowed request opener closes the session with
  PROTOCOL_VIOLATION. Section 6.3 specifies UNEXPECTED_MESSAGE for the invalid opener.

## MOQ-3: The data model

Track identity and ordering follow §§2.2–2.4. Section 12.1 governs malformed
tracks, including inconsistent final locations and conflicting duplicates.
The subscriber silently drops an agreeing duplicate. For a malformed track
it emits `Event.Malformed` and applies §12.1's cancellation rule to that
publisher. The relay applies the same section's PUBLISH_DONE, fetch reset
(MALFORMED_TRACK, 0x12) and cache exclusion rules.

## MOQ-4: Data streams and datagrams

Across the three §11 formats, a relay preserves the object's delivery mode
and properties, including unrecognized properties. For a stream reset, MoQ requests a reliable
prefix through the data-stream header (QUIC-5). If the transport refuses the
offset, MoQ retries at zero. The receiver may then miss the header.

`Object.payload` owns a validated range of its backing allocation. Datagram
receive excludes the header from that range. Stream writes, duplicate comparison,
cache delivery and SFrame all use the selected bytes. Datagram admission uses
wire length for the MTU. An inline header leaves room for WebTransport's
quarter stream ID. MoQ coalesces the header and payload when the prefix cannot
fit or sharing would retain more storage than a copied frame. A property-free
header that fits inline needs no header allocation.

The publisher seals each encrypted object with RFC framing and a track-scoped SFrame key.
The bound form authenticates the namespace and track name, group ID, subgroup ID
(zero for a datagram), object ID, delivery mode, publisher priority, status and
properties. The relay forwards the ciphertext with these fields intact.

Before the associated request is known, the receiver holds headers only, up to
`Limits.max_early_streams` per session. At capacity it sends STOP_SENDING for
the newest stream. It drops and counts early datagrams.

The codec bounds the whole Object Properties block by `MAX_PROPERTIES` and
returns FIELD_LENGTH_EXCEEDED on its length prefix. Section 11.1.2 has no such
aggregate bound. Hirsel applies the §8.3 single-value bound to limit buffering.
A fetch beginning with End of Group or End of Track has no preceding object to
end and yields MALFORMED_OBJECT.

## MOQ-5: Scheduling and timeouts

The link receives a QUIC-1 priority for each send. Lower values win in the
following order (§5.1.2).

| Field | MoQ value |
| --- | --- |
| `urgency` | Control 0, request 1, object 2 |
| `order` | Subscriber priority (8 bits), publisher priority (8 bits), group rank (48 bits), most significant first |
| `then_high` | Datagram 0, stream 1 |
| `then` | Full unsigned 64-bit object ID for a datagram or subgroup ID for a stream |

An absolute location filter sets the rank base to its start group. Other
filters use zero if the first eligible group fits in the rank field, or that
group's ID otherwise. A late group that passes the filter and fits the rank
window remains eligible (§5.1). Groups below the base are skipped. The
ascending rank is `group − base`, and the descending rank is the maximum rank
minus that difference. A stream keeps its rank for its lifetime. A difference
above the maximum ends the subscription with PUBLISH_DONE(TOO_FAR_BEHIND).
The `priority_order` law checks late delivery and overflow.
Across subscriptions with equal priorities, the same group
rank, mode and ID decide the order. QUIC's tie policy applies to equal keys.

Section 5.2 governs the independent object and subgroup timers, including
the first-object override, start times and datagram expiry.
MoQ checks object expiry at transport handoff. An object queued behind the
transport keeps its own deadline until its last byte is handed off, and the
earliest pending deadline of a stream governs both `poll` and that stream's
next write (`queued_object_deadlines`). Once it resets an expired
subgroup with DELIVERY_TIMEOUT it opens no further stream for that subgroup.
The subgroup deadline runs until the owning stream's `LinkEvent.Acked`.
The session caps each effective timeout at
[`place.moq.max_timeout_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L24),
including when neither peer requests a timeout, to bound retention for an
unacknowledged send. The opener refuses a zero cap, so every send has a
deadline.
`poll` returns the next deadline on the session clock for the QUIC wakeup.

## MOQ-6: The relay

`relay_add` takes ownership of a session under the scope its MOQ-2 SETUP
decision granted (MOQ-13).
For SUBSCRIBE, PUBLISH and FETCH, `relay_receive` emits `RelayEvent.Authorize` with the session, request
ID, scope, track and token. Cache lookup, upstream requests and fan-out wait
for `relay_authorize`. MOQ-9 gives the refusal. MOQ-14 gives the decisions
for the other four requests.

The relay keys both cache access and upstream subscriptions by (scope, track).
It opens one upstream subscription per matching publisher for that key, however
many subscribers share it (§§7.3, 7.5). It deduplicates by location under MOQ-3.
A group stays with its publisher while that publisher's session lives.
After it ends, a surviving publisher may continue the group on the same
downstream subscription (§7.7.1). The `dedup_and_switchover` law checks
live ownership, deduplication and a same-group continuation after owner
close.
An authorized SUBSCRIBE whose scope has no publisher session and no matching
PUBLISH_NAMESPACE ends at once with REQUEST_ERROR(DOES_NOT_EXIST). The relay
shortens every RENDEZVOUS_TIMEOUT to zero (§9.19.6), so the request leaves no
downstream record and no later upstream request, whichever timeout it carried
(`relay_subscribe_without_publisher`). A publisher that refuses the upstream
request still gives UNAVAILABLE (MOQ-2). Holding a SUBSCRIBE until a publisher
appears is not built.

`Event.NewGroup` reports a NEW_GROUP_REQUEST with the SUBSCRIBE it arrived on
or updated (§9.19.19). The relay puts the value on the upstream SUBSCRIBE of a
track that has no upstream subscription. For a track that has one, it sends
REQUEST_UPDATE to each publisher whose subscription reported DYNAMIC_GROUPS
when the value is zero or above the track's Largest Group and no equal or
larger value is outstanding. A value is outstanding until the Largest Group
increases, the track's last subscriber leaves or its last publisher's
subscription ends (`relay_new_group_requests`).

Fan-out shares the received payload range. Each downstream session has its own MOQ-5 deadlines and scheduling.
A slow subscriber can lose objects to its own timeouts without delaying another.
Within a multi-object stream the relay neither drops nor reorders objects. On
timeout it resets the stream and starts a fresh one for the next group.

Within a scoped track, the cache keys objects by group and object ID.
`RelayLimits` bounds groups and bytes per track, objects per group, charge per
object and bytes across the relay. Oversize objects can still be forwarded.
Each cached object pays its MEM-24 logical charge on admission, including its
entire shared payload backing, property and track-name capacity, and its record
with list growth allowance. Each holder pays independently. Cache admission
shares the payload range. Eviction refunds the original charge.

To admit a new group at `cache_groups`, the relay evicts the incoming
track's lowest group ID. It also evicts from that track alone to meet
`per_track_cache_bytes`. For `cache_bytes`, it includes the incoming charge
when choosing the nonempty track furthest over its equal share, then evicts
that track's lowest group ID. At insertion, a group at
`max_objects_per_group` skips the incoming object. These limits govern
caching independently of live forwarding. `RelayEvent.Evicted` reports the
scope, track, groups and bytes (`cache_bounded_and_fetch_served`).
The cache excludes unknown and timed-out ranges (§7.1).

The relay serves FETCH entirely from cache. Where §3.2.3 calls for fetching
unknown objects upstream, this profile reports an evicted or unseen range as
End of Unknown Range (§11.4.2) and continues with available objects. The
subscriber sees `Event.Unknown`. The relay treats payloads as opaque under
§7.9 and needs no SFrame key.

## MOQ-7: Memory and bounds

The session or track pays for each table at creation. Every table has a bound from
`Limits` or `RelayLimits`. The caller supplies both and the driver's `max_links`. The session bounds tracks with
`Limits.tracks`, filter ranges per subscription with `Limits.filter_ranges`
and outstanding updates per request with MAX_REQUEST_UPDATES. The control
limit in MOQ-2 is `Limits.control_bytes`.

`read_limits` resolves `Limits` once from the Place's settings, over the
defaults below, and refuses a value outside its bound by name
(SPEC-RULE-1128). `link_session` runs the same check, then compares
`session_bytes(limits)` with the caller's grant and returns
`Grant(Capacity)` with the price and the grant before any session state
exists. No limit is clamped: a control limit below the §9.1.8 minimum of
65,535 bytes, zero tracks, a zero object size, a zero buffer allowance and a
zero timeout cap are each refused. Zero requests and zero early streams are
accepted profiles (`funded_session`).

`session_bytes` is the sum of:

- two `max_buffered` allowances, one for pending writes and one for duplicate
  evidence;
- one `control_bytes` buffer for the peer control stream;
- a request record and a `control_bytes` buffer for each of `requests`;
- a parked stream record for each of `max_early_streams`;
- a guard record and a publisher record for each of `tracks`.

`publisher` prices `most` sessions at `publisher_bytes(limits, most)` and
refuses a smaller grant. The MOQ-8 bridge includes that price in its unit
reservation and the pool refuses the listener before it spawns.

The reservation does not cover inbound object reassembly or the tombstones
of finished and timed-out subgroups. The session bounds each stream's buffer
by `object_bytes`, but the number of open data streams is the link's stream
credit, which the driver registration owns. Pricing them needs a per-session
stream bound, which this profile does not have. The relay has no opener
grant for the same reason: `RelayLimits` bounds the cache, not the relay's
session, track, advertisement and subscription tables. Its cache split
(equal share by track, lowest group evicted first) and the order between
subscriptions (MOQ-5, QUIC scheduler ties) stay fixed.

| Limit with a profile default | Default | Applies to |
| --- | ---: | --- |
| [`place.moq.requests`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L5) | 32 | Live request streams |
| [`place.moq.tracks`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L8) | 16 | Published tracks and guarded tracks |
| [`place.moq.control_bytes`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L12) | 65,536 bytes | One control message |
| [`place.moq.object_bytes`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L16) | 262,144 bytes | One object payload |
| [`place.moq.filter_ranges`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L18) | 8 | Filter ranges on one subscription |
| [`place.moq.early_streams`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L21) | 16 | Data streams parked before their request |
| [`place.moq.max_timeout_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L24) | 5,000 ms | Every delivery timeout |
| [`place.moq.max_buffered`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L28) | 8,388,608 bytes | Pending writes, and separately duplicate evidence |
| [`place.moq.duplicate_entries`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/settings.hirsel#L32) | 1,024 | Retained object evidence per track |
| MAX_REQUEST_UPDATES advertised in SETUP | 16 | Outstanding updates per request |
| `MAX_PROPERTIES` | 65535 bytes | Encoded properties on one object |
| Payload read-ahead | 256 bytes | Stream buffer growth after object header decode |

Subgroup and FETCH reads grow on demand toward the MOQ-12 object-header
bound, including properties and framing. MOQ-12 gives the result when an
incomplete header reaches that bound. An observed FIN in an
incomplete object closes the session with TRUNCATED_OBJECT.
[Subgroup decode](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/data_rx.hirsel#L325),
[subgroup read limit](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/data_rx.hirsel#L263),
[FETCH decode and read limit](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/data_rx.hirsel#L415).
A declared payload above `Limits.object_bytes` yields FIELD_LENGTH_EXCEEDED
at header decode. Otherwise the growth target is the smaller of
`length + payload read-ahead` and `Limits.object_bytes`. The length alone
reserves no payload storage (`object_bytes_and_no_preread_reserve`).

`Limits.max_buffered` applies independently to pending writes and duplicate
evidence in each session. Pending writes pay for each chunk's retained
allocation and record, plus one record per queued stream. Partial raw writes
keep their charge. Complete handoff releases the MoQ charge, and QUIC pays
for the backing it retains. If a write cannot fit, MoQ resets the stream with
DELIVERY_TIMEOUT and drops its queue. The FETCH writer reports `Limit`.
MOQ-5 deadlines still apply.

`read_limits` sets `Limits.duplicate` from `place.moq.duplicate_entries`.
The guard binds the entry limit at session creation and charges the
whole backing, properties and record until retirement, independently of relay
eviction. It compares a duplicate against retained evidence before admitting
a new entry. If the entry limit or byte limit cannot fund new evidence, the
session closes with INTERNAL_ERROR before delivering the object. A malformed
track releases its held object bytes. Closing the session releases both budgets.

## MOQ-8: The SFU bridge

The bridge is a virtual subscriber in the RTC-10 pool. Each bridged layer of an
accepted down-track publishes under namespace `(room, participant)` and track
name `<kind>/<section>/<rid>`. The section distinguishes same-kind publications.
A new participant epoch can reuse the name with a fresh subscription and group IDs.

The bridge follows the accepted control order, routes on the down-track target
and accepts RTP only for the publication's owner generation. It sends wanted
masks and key requests to the publisher's home. `Pool.bridge` configures a
native QUIC publisher with optional WebTransport on the same socket. A native
SETUP address, when supplied, must match the listener. CONNECT must match the
listener's authority and path, pass its origin policy and negotiate MoQ.
SUBSCRIBE requires an installed, routable track. This publisher answers FETCH
with REQUEST_ERROR(NOT_SUPPORTED) during and after publication (relay FETCH, MOQ-6).
It gives the same answer to PUBLISH and to the four MOQ-14 requests.

The per-layer jitter window uses `BridgeConfig.window`. The bridge drops a
frame that exceeds the layer's `max_frame_bytes`. Before extending a full
window, the bridge releases eligible frames. If the packet still cannot fit,
it drops and counts the backed-up window. Video waits for a fresh keyframe
after either drop. A keyframe starts a group. Each completed frame yields one
object. Opus needs no RTP marker. Video retains the marker while waiting for
an earlier packet. Depacketization produces contiguous frame bytes that the
bridge shares as the object payload. Publisher SFrame ciphertext passes
through unchanged. The bridge holds no SFrame keys.

On an accepted Revoke the RTC-7 socket fence covers the revoked generation.
The bridge stops offering the affected tracks and discards their buffered RTP.
Acknowledgment waits for all covered tracks and queues.

- Pending subscriptions receive DOES_NOT_EXIST. Active subscriptions end with
  PUBLISH_DONE.
- Open subgroup streams reset at the header boundary under MOQ-4. All their
  queued application bytes are dropped, including on a WebTransport stream
  blocked on its transport header.
- Queued datagrams for the track are purged, scoped to the CONNECT on
  WebTransport. Only the prefix committed to UDP counts as sent. The bridge
  abandons the staged suffix and removes requeued work before the next poll.

After acknowledgment, no object bytes from that generation leave the bridge
socket, even on retransmission. The fence preserves other publications. Bytes
already committed to UDP and copies held by relays lie outside the fence.
Detach and room close fence every covered track. Suspension purges pending
room payloads and holds delivery until every cause clears. Established
subscriptions stay open.

## MOQ-9: What a session refuses

| Condition | Result |
| --- | --- |
| Native ALPN negotiation fails | `no_application_protocol` |
| WebTransport refuses CONNECT | `Closed` with the HTTP status, or PROTOCOL_VIOLATION for pin rejection |
| CONNECT succeeds with the wrong application protocol | MoQ closes with PROTOCOL_VIOLATION |
| QUIC DATAGRAM is unavailable | Setup refuses the connection (§6.2) |
| Peer exceeds the bidirectional stream credit in MOQ-2 | QUIC STREAM_LIMIT_ERROR |
| Control length exceeds the MOQ-2 limit | FIELD_LENGTH_EXCEEDED (§9) |
| Namespace violates the field count or nonempty-field rule | INVALID_TRACK_NAMESPACE (§8.7) |
| Object ID delta overflows on a subgroup or fetch stream | DELTA_ENCODING_OVERFLOW (§§11.3.1, 11.4.1) |
| Application rejects a request at the session or relay | REQUEST_ERROR with the application's code |

## MOQ-10 to MOQ-14: Records, bounds and relay requests

**MOQ-10. Cached group ends.** A scoped track may retain one final
object ID per cached group, charged with that group to `cache_groups`,
`per_track_cache_bytes` and `cache_bytes`. A repeated end consumes no
additional record. MOQ-6 eviction refunds the end record with the group.
If the group cannot be admitted, the cache keeps no separate end record.
A FETCH covering an evicted group reports End of Unknown Range. Law
`cache_group_ends_follow_eviction`.

**MOQ-11. Session track records.** Each session admits at most
`Limits.tracks` distinct tracks in its receive guards and at most
`Limits.tracks` in its publisher records. A guard keeps MOQ-3 evidence
across requests for that track until session close. A publisher record
survives the last request while the track is published or the relay can
still forward it. Withdrawal or closure of the publisher's session releases
its record once the relay detaches that publisher and its requests, streams
and queued sends have drained or been cancelled. A downstream subscriber
continues on the same subscription if another authorized publisher serves
the track. If the last publisher leaves, the relay ends the subscription
with PUBLISH_DONE(TRACK_ENDED) (§12.4). Admission reserves the required record before accepting a
request. When that table is full, an opener requiring a new record receives
REQUEST_ERROR(UNAVAILABLE). A local publication requiring a new record
returns `Limit`. Existing tracks continue at capacity. Law
`session_track_record_lifetimes`.

**MOQ-12. Object-header bounds.** After the stream header,
the largest legal subgroup object header is `MAX_PROPERTIES + 4 × 9`
(65,571 bytes). Figure 27 permits four vi64 fields for the object ID delta,
properties length, payload length and, for an empty payload, status.
For FETCH the bound is `MAX_PROPERTIES + 6 × 9 + 1` (65,590 bytes).
Figure 29 permits six vi64 fields for the flags, group ID delta, subgroup ID,
object ID delta, properties length and payload length. Priority adds
one byte. Section 8.1 permits nine bytes even for a small vi64 value.
Each receiver admits a complete legal header up to its bound. If the
header is still incomplete at that bound, it closes the session with
MALFORMED_OBJECT (§12.2) without waiting for more bytes or FIN. Law
`stream_headers_fit_or_refuse_at_bound`.

**MOQ-13. Relay registration and object time.** The owner calls
`relay_add(mut r: Relay, take s: Session) -> u32` after a successful MOQ-2
SETUP decision. That decision supplies the relay scope
(`one_upstream_per_track`). The session emits
`Event.Received(object: Object, header_at: u64)` once it has the object.
`header_at` is the instant the last header byte made that object header
decodable, even if the stream opened earlier or its request arrived later.
The timestamp and the relay timer use the same suspend-inclusive monotonic
clock in nanoseconds.
For a datagram it is the datagram arrival time. The relay measures each
downstream object timeout from that stamp through transport handoff (§5.2).
Law `relay_object_timeout_from_header`.

**MOQ-14. Relay request decisions.** The relay serves all seven
request openers (§1.6). The following variants of `Event` carry the four
additional decisions. `RelayEvent` has the same four variants with
`session: u32` and `scope: Scope` prepended to their fields. The application
answers with `accept` or `relay_authorize`. Until it grants the request,
the relay exposes no matching name, status or object and initiates no
upstream request. A denial follows MOQ-9. Each grant applies only within
the requesting session's SETUP scope.

| Request and event variant | Result on grant |
| --- | --- |
| TRACK_STATUS · `TrackStatus(id: RequestId, track: codec.TrackName, include_properties: bool, token: Option[Bytes])` | Determine status as for SUBSCRIBE, using a qualifying upstream subscription or querying a matching publisher (§§7.5, 9.12). Return TRACK_STATUS_OK with applicable LARGEST_OBJECT and requested track properties, then FIN. A failed lookup returns REQUEST_ERROR and FIN. The query creates no downstream subscription and sends no objects. |
| PUBLISH_NAMESPACE · `PublishNamespace(id: RequestId, prefix: codec.Namespace, token: Option[Bytes])` | Send REQUEST_OK and register this publisher for tracks under the tuple prefix. Route matching subscriptions per §7.7. Withdrawal or session close removes this advertisement. |
| SUBSCRIBE_NAMESPACE · `SubscribeNamespace(id: RequestId, prefix: codec.Namespace, token: Option[Bytes])` | Send REQUEST_OK, then NAMESPACE for each matching published namespace. Send NAMESPACE and NAMESPACE_DONE as the set changes, using suffixes relative to the prefix (§§4.2, 9.14–9.16). Cancellation ends notifications. |
| SUBSCRIBE_TRACKS · `SubscribeTracks(id: RequestId, prefix: codec.Namespace, params: List[codec.Param], token: Option[Bytes])` | Send REQUEST_OK. For each matching existing or future publication, apply §§3.6 and 7.7, including track filters and exclusion of the subscriber's own publications. Send PUBLISH on its own stream with SUBSCRIBE_TRACKS_ID, or PUBLISH_SKIPPED on the request stream. Cancellation ends new offers and preserves established subscriptions. |

`SubscribeTracks.params` carries the validated §9.17 parameters other than
the separately exposed token. Section 3.6.2 defines which parameters apply
to each resulting PUBLISH. Law `relay_request_decisions`.

## Laws

- [MoQ law declarations](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/hirsel.hcfg)
- [Codec, scheduling and relay laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/laws.hirsel)
- [MoQ end-to-end encryption laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/moq/e2ee_laws.hirsel)
