# SFU cascade

Cascade uses QUIC version 1. RFC 9000 (May 2021) specifies streams and
ordering in [§2](https://www.rfc-editor.org/rfc/rfc9000#section-2), stream
states in [§3](https://www.rfc-editor.org/rfc/rfc9000#section-3), and flow
control in [§4](https://www.rfc-editor.org/rfc/rfc9000#section-4). RFC 9221
(March 2022) specifies DATAGRAM negotiation and framing in
[§§3–4](https://www.rfc-editor.org/rfc/rfc9221#section-3).
[QUIC](quic.md) owns the transport profile, including authentication, congestion
control and datagrams. Hirsel defines the room protocol carried over it.

## CAS-1: Topology and the directory contract

Participants can join the nearest SFU node. Each room forms a star with one
home and any number of edges. An edge links only to the home for that room.
The home relays media between edges, so a layer crosses at most two links.
A node pair shares one QUIC connection across all its rooms. The home assigns
a link-local room number to each attachment. The edge opens the room stream
only after matching the home's reply to its attach request, using the number
in that reply. A link never reuses a room number.

The serving directory Place uses [FLT-5](fleet.md#flt-5-dedicated-directoryk-places-archetype-b)
for linearizable claims and renewals. Its room key includes the bound directory
namespace and all 32 bytes of the room name. Only the directory can confer the
home role. An edge refuses traffic below the highest term it has seen for the room.
A verified lookup identifies the current home and term. A node lookup supplies
its address, enrolled identity and peer pins.

Beside the lease row, the room keeps its admitted ID limit `N = RoomLimits.ids`,
highest reserved epoch `H` (initially zero), fence revision and one maximum
revoked epoch per fenced ID. These survive term changes, lease payload replacement,
room close and writer reopen. Before activation, reserve capacity for all `N`
maxima. A full table can still raise any maximum.

Only the serving home reserves epochs, on activation before its first admission
and on block exhaustion. In one transaction under its live lease and term it
advances `H` by a positive block size, refusing overflow before it issues the
block. After durable success it uses `(old H, new H]` once in increasing order.
Every join, including an edge join, gets the lowest free canonical ID below `N`
and the next epoch. A lost reservation reply burns the uncertain interval.
Ledger loss or succession burns the unused suffix. On conversion from a local
room, retire unproven local admissions and issue fresh canonical admissions.
On succession, gate old-term traffic and reattach or readmit seats before serving
them. A delayed revoke stays bound to its original admission, ID and epoch.

A fence transaction verifies the bound holder, current term and lease, ID range
and authority for the original admission, including on a duplicate. It stores
the greater of the submitted and recorded epochs and advances the nonwrapping
revision when the image changes. If the maximum already covers the revoke, it
still owes the CAS-4 barrier.

For a fence image, read the header and cover the entire ID range `[0,N)` in
bounded, disjoint key ranges. Each page transaction checks the requested
`(term, fence revision)` and returns every stored pair in its range in ID order.
A successful page encodes a four-byte result tag, a four-byte list count and
two `u64` values per pair. Limit the range width to
`floor((runner.DONE_MAX − 32 − 4 − 4) / 16)` IDs under Runner's returned-payload
bound. A changed term or revision restarts the image. Before routing or granting
an edge lease, verify complete coverage in the same term and revision, install
the image and reconcile any intervening fence commit in room order. [Runner reply bound](../../core/programs/runner/RUNNER-SPEC.md)

## CAS-2: Links

```hirsel signatures webrtc_sfu/cascade
pub type NodeId: key + cross = NodeId(Inline[u8, 16])
pub type PeerPins: send {
    node: NodeId,
    pins: List[quic.handshake.Pin]
}
pub type LinkLimits: key + cross {
    mtu: u64,
    rooms: u32,
    layers: u32,
    link_bytes: u64,
    lease_ms: u32,
    drift_ppm: u32,
    guard_ms: u32,
    drain_events: u32,
    send_batch: u32,
    congestion_step_ms: u32,
    congestion_recover_ms: u32
}
pub type CascadeLink: cross {
    bind: Addr,
    unit: u16,
    node: NodeId,
    limits: LinkLimits,
    certificate: Bytes,
    key: Secret,
    algorithm: SignAlg,
    cert_pins: List[(NodeId, Inline[u8, 32])],
    max_connections: u32,
    transport_bytes: u64
}
pub opaque type LinkHub
pub opaque type CascadeAdapter
pub type CascadeError = Term(u64) | Router(router.RouterError)

pub fn read_link(input: Bytes, envelope: std.data.Limits) -> Result[LinkLimits, std.data.Report]
pub fn hub_bytes(limits: LinkLimits, max_connections: u32) -> u64
pub fn link_hub(local_node: NodeId, r: Random, limits: LinkLimits, take identity: quic.handshake.Identity, take bindings: List[PeerPins], max_connections: u32, grant: u64) -> Result[LinkHub, LinkError]
pub fn cascade_adapter(clock: Clock, unit: u16, local_node: NodeId, limits: LinkLimits) -> CascadeAdapter
pub fn begin_revoke(mut a: CascadeAdapter, mut hub: LinkHub, mut dir: RoomDirectory, room_name: Bytes, participant: u64, epoch: u64, head_boot_ns: u64) -> Result[u64, CascadeError]
pub fn poll_revoke(mut a: CascadeAdapter, mut hub: LinkHub, room_name: Bytes, fence_seq: u64, boot: router.BootNs) -> bool
```

**Peer identity.** Both nodes present a certificate and negotiate ALPN
`hirsel-cascade-1`. Under QUIC-3 the dialer pins the directory entry of the
intended peer. The acceptor sets `client_pins` to the union of its listed
`PeerPins`. An unknown certificate fails the handshake before any stream opens.

Each side sends one wire version 2 `Hello` on the link control stream. A version
mismatch closes the link with `ERR_MALFORMED_CTRL`. The receiver verifies the
same certified ledger owner as FLT-5, including possession of its launch key on
this connection. The directory binding maps the 16-byte cascade `NodeId` to
the enrolled `u64` node and the authenticated `quic.peer_pin`. Both must match
the certified owner and, on a dialed link, the intended peer. A mismatched identity or pin,
a second `Hello`, or any other control message before a verified `Hello`
closes the link with `ERR_BAD_PEER`. Room bytes arriving before verification
stay unread under QUIC flow control.

**Pool and participant admission.** A node uses the optional `Pool.cascade`
virtual door, with or without `Pool.bridge`. [RTC-10](webrtc.md) owns the door
limit, pool attachment and single-node service. A node with no cascaded room
behaves exactly as RTC-10 specifies. Unit 0 orders room changes and
accepts remote publication and fence proposals. The adapter observes that
accepted order through `router.Observer`. For an edge join, the RTC-8
adapter requests a canonical `(participant, epoch)` on the room stream. CAS-1 governs the assignment. The edge waits for the answer before admitting the join.

**Streams.** Stream frames contain a variable-length tag, a variable-length
body length and the body. [Wire message definitions](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/wire.hirsel)
give the tags and field encodings. Room-scoped control messages carry
`(room_num, term, seq)`. The sequence is per room, stream and direction.
The receiver applies messages in order and acknowledgments name the sequence
they cover. A `Score` carries the participant, epoch and publication slot followed by
the score and murmur words. The receiver rejects a body missing the slot.
A participant can publish multiple audio tracks in the same epoch.

| Stream | Initiation and priority | Traffic |
| --- | --- | --- |
| Link control | The dialer opens one bidirectional stream at urgency 0. | Hello, room attach and detach, layer announcements, lease requests and grants, fences, fence tables and their acknowledgments. |
| Room | Each attachment opens one bidirectional stream at urgency 1. Its opening frame identifies the room. | Participant admission, subscriptions, wanted masks, switch requests, scores and active-speaker levels, sender reports and NACKs. |

CAS-7 defines the scope of a stream error.

**Media datagrams.** Each datagram carries one RTC-5 RTP packet after SRTP
removal, prefixed by the room number and layer number as two big-endian
`u32` fields (8 bytes). QUIC protects the link. Nodes forward an SFrame
payload as ciphertext. The sender uses the room number as its QUIC-7 datagram
tag so it can drop the room's queued media.

Before its first datagram for a layer, the sender announces the room, term,
sequence, layer number, participant, epoch, kind and RID on the control
stream. The layer number permanently identifies that participant, epoch and
encoding within the attachment. Numbers increase within a room number and
term. After assigning the largest `u32` layer number, the sender must detach
and reattach the room under a fresh room number before assigning another
layer number. A receiver drops and counts datagrams for an unannounced layer.

On the link, RTP header-extension IDs follow the RTC-1 `Ext` order starting
at 1. Payload types follow the RTC-2 codec order starting at 96. The sender
rewrites to this [canonical table](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/canon.hirsel).
The receiver treats the layer as a publication negotiated with that table
and applies the RTC-5 subscriber rewrite.

The link's DPLPMTUD-validated payload must reach
[`place.cascade.mtu`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L5) to carry
media. The standalone link opener binds that path floor after validating it.
The sender also checks that the RTP packet plus its cascade header fits the
link's validated QUIC-7 `max_datagram_payload`.
If either check fails, the sender refuses and reports the media. It neither
splits the packet nor carries it on a stream.

## CAS-3: Forwarding

A node subscribes upstream when its first local down-track needs a layer
and unsubscribes when its last one leaves, under RTC-6. An edge's upstream
node is the home. The home's upstream node for a publication is the edge
that publishes it. For each remote publication, an edge sends the union of
its units' wanted masks whenever that union changes. The home includes each
edge in the publication's demand. For a publication from an edge, it sends
that union to the publishing edge.
On each link a node forwards one copy of each packet whose encoding is both
wanted by the peer and within the link's congestion ceiling. The receiving
node fans it out locally. The subscriber's node switches layers at keyframes.

A node never reflects a publication toward its source. Loss of a link,
detachment or replacement of a peer withdraws that peer's demand. Inbound
delivery and repair share the RTP payload. Fan-out adds no payload copy per edge.

- Each node answers its local subscribers' NACKs from its RTP-7 history.
  For a missing packet it requests the sequence number once from the upstream
  node on the room stream. That node replies by datagram if it has the packet.
  The home never relays a NACK across a second link.
- An edge sends PLI and FIR requests to the home, which applies the RTC-6
  per-publication throttle.
- QUIC-6 bounds each link. When QUIC counts a congestion drop, the sender
  sheds the highest forwarded layers first on that link, at most one encoding per
  [`place.cascade.congestion_step_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L17).
  It restores one encoding after
  [`place.cascade.congestion_recover_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L20)
  without a drop or another change. Other links and local allocations keep their
  layers. The two timers move only the link's encoding ceiling. CAS-5 lease
  deadlines and the control stream's priority do not read them.
- The home forwards RTCP sender-report timing on the room stream. Subscribers
  on every node see one consistent RTC-4 clock per publication.

## CAS-4: The cross-node fence

A completed revoke extends RTC-7 to every node in the room. Once it completes,
no node routes the participant's media at a fenced epoch.

1. The home commits the authorized revoke through CAS-1 before returning its
   fence sequence. A stale term returns `Error(Term(t))` and the caller submits
   the original admission's revoke to the current home. Directory unavailability
   returns `Error(Router(Suspended))`.
2. The home applies RTC-7 across its units. Unit 0 sends the successful revoke
   order to the cascade door only when it is the last outstanding unit. The
   adapter purges staged media, repair and queued datagrams for the fenced
   generation before it processes the wire fence.
3. The home sends `Fence(participant, epoch, seq)` to each linked edge in the
   room's CAS-5 grant ledger. Each edge applies the same local ordering and
   purge before acknowledging. At both ends, ingress drops datagrams whose
   layer identifies a fenced epoch, including packets already in flight.
4. `poll_revoke` reports global completion when the local fence holds and every
   outstanding grant has a covering acknowledgment or has expired under CAS-5.
   Disconnected edges count. RTC-8
   retains the outer revoke ticket through global completion and reports
   `Fenced` once for the original admission. For an edge-originated revoke,
   the edge forwards the request to the home and matches the global completion
   to that ticket before reporting. A delayed completion cannot settle a new ticket.

## CAS-5: Partitions fail closed

**Clocks.** The directory, home and edges share the partition's FLT-5 D2 drift
assumption and use suspend-inclusive boot clocks for leases and commit eligibility.
QUIC, socket deadlines and media timing use monotonic time. The deployment must
qualify its common `d = drift_ppm / 10⁶`, including across suspend. If the
clock rate can exceed the default envelope, choose a larger qualified bound.
The lease profile (`lease_ms`, `drift_ppm`, the renewal interval and `guard_ms`)
is a fixed `LinkLimits` profile and no settings document changes it. The
directory, the home and each edge take their drift bound independently, and the
standalone runtime bounds no stall between an eligibility check and the
physical send. A value read by one Place can establish neither premise for
the other nodes, so a link opener has nothing to check it against.
After a frozen boot clock resumes, two homes can forward for up to the remaining
old lease under D2.

**Term lease.** A successful FLT-5 D6 cascade claim puts the room in
`AwaitingLease`, with zero forwarding time. Enabling leases installs no deadline.
The home may renew during fence-table installation. Media and edge grants require
both the complete CAS-1 installation and a successful renew whose send-anchored
deadline still holds. Apply D1 to every result. A lost renew reply cannot extend
the last proven deadline. For a cascade lease of `T` milliseconds the D3 wait
is `W(T) = ceil(T × (1+d) / (1−d))` whole milliseconds.

**Edge lease.** An edge may forward a room's media, to local subscribers or
over the link, only while it holds an edge lease from the home. It requests
renewal at the renewal interval, using a strictly increasing sequence. The
home echoes that sequence in its grant. Let `Lh` be the home's `lease_ms`.
If `R` milliseconds remain on the home's own term lease at grant time,
the grant's `remaining` is
`min(Lh, floor(R × (1 − d) / (1 + d)) − guard_ms)`.
The home sends no grant for a nonpositive result.

The edge accepts a grant only for a request it sent. Its deadline is that
request's send time on its lease clock plus `min(lease_ms, remaining)`,
using its own `lease_ms`. The edge rounds its remaining time down to whole
milliseconds. A delayed grant therefore cannot extend the lease
from a later request's send time. The home measures from when it sent the
grant. The edge holds at most `remaining / (1 − d)` of real time after the
grant. The home holds at least `R / (1 + d)`. Every edge lease therefore
ends before the home's term lease, and the term lease ends before the
directory admits another claim. A home cut off from the directory, and each
of its edges, stops forwarding before a new home can act.

**UDP commit.** Each media unit checks the edge lease on an edge and the term
lease on the home. At socket handoff a batch carrying the room's media is
eligible only when `now + guard_ms ≤ deadline`. A failed check drops queued
link datagrams and batched packets for local subscribers. Expiry, revocation
and term advance also discard uncommitted staged output. If an admitted
batch finishes committing within `guard_ms` of its check, no room media
commits to UDP after expiry. [NET-16](net.md) owns partial commits and
deadline checks between send windows.

On expiry the edge applies RTC-7 suspension with cause `Lease`. All room
forwarding, to local subscribers and over the link, stops until a new lease.
Local ICE and DTLS stay up.

**Partition fence.** The home records grants by room, term, certified grantee
and attachment. At each grant it retains the maximum of the outstanding
exclusion deadlines, even across changes to `lease_ms`. Each deadline is the
actual send instant in nanoseconds plus the whole-millisecond `W(Lh)` for that
grant. From fence send until acknowledgment the home withholds grants to that
attachment. An attachment with no grant in the term owes no wait. Detach or
link loss alone discharges no grant. A table acknowledgment on a new connection
settles only the grant obligation whose owner, attachment and covering revision
it proves. A replacement owner cannot acknowledge its predecessor's grant.

An unacknowledged edge is safe at its last outstanding exclusion deadline.
The home then closes the room on that link. The edge sent its request before
the grant, so even the slowest edge clock expires within `Lh / (1 − d)` of real time after the grant.
Rounding the home's wait up covers that interval even on the fastest home
clock. The UDP commit assumption covers batches already handed off.

For every dropped edge the router emits `Event.Severed(room, node)` and the
RTC-8 adapter reports it to the application.

Under the clock and send assumptions above, the CAS-4 completion bound
adds the CAS-1 directory commit time, the home's RTC-7 barrier time and
the longest applicable edge wait.

- For answering edges, take the slowest acknowledgment. Each takes one
  CAS-2 control-stream round trip plus that edge's RTC-7 barrier time.
- For an unreachable edge, the last grant precedes the fence send. The
  partition wait adds at most the greatest outstanding `W(Lh) / (1 − d)`
  milliseconds of real time after the send.

CAS-1 sets no time limit on a directory commit. RTC-7 bounds a lost wake
by the receive poll deadline but requires each unit to finish its current
turn. Neither the duration of that turn nor the CAS-2 round trip has a
time bound in this chapter.

## CAS-6: Memory and bounds

For every cascade attach, including a room's attachment to an additional link,
the RTC-10 pool ledger charges `cascade_room_cost(RoomLimits, LinkLimits)`
on the cascade virtual door. The charge covers layer tables,
sequence windows, room-stream buffers, RTP-7 histories and the home's
outstanding grant ledger entries. Keep each outstanding entry charged until
CAS-5 discharges it. Budget fence installation and transfer against the room's
actual CAS-1 ID limit. QUIC-9 owns the link's transport cost.
An attach beyond `LinkLimits.rooms` or `LinkLimits.layers` returns a named
refusal. A node drops and counts datagrams it cannot route immediately.

A standalone hub reserves `hub_bytes(LinkLimits, max_connections)` at open:

```text
seq(1, send_batch × 1,472) + seq(UdpTx, send_batch) + seq(quic.Output, send_batch)
  + seq(LinkEvent, drain_events + 2 × max_connections)
```

`seq` is the charge-v1 sequence price. `link_hub` first refuses a profile
outside its bounds with `LinkError.Setting` naming the setting, then a grant
below this price with `LinkError.Grant`, and only then creates the endpoint.
`start_cascade` adds the price to the cascade unit's and refuses a smaller
unit grant before it starts the unit. QUIC stages at most
[`place.cascade.send_batch`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L14)
packets before a send.

Each `process_events` call or `drive_links` round is one drain. It emits at most
[`place.cascade.drain_events`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L10)
stream and media events across all links, plus at most one close and one
readiness report per connection. Media datagrams count in arrival order. One
that arrives after the count is spent is dropped and counted. Readable streams
share what is left: every link's control stream first, then room streams, and
each drain starts one link later than the last. Remaining frames resume on the
next drain. The timeout drain carries no datagrams, so control streams
progress every turn. Drain work is linear in bytes read. When more than one
maximum frame of unread bytes is buffered, the node stops reading that stream
from QUIC. The driver hands each drain's events to the adapter before the
next drain.

`LinkLimits.rooms`, `layers` and `link_bytes` stay fixed. A link's control
and room transmit queues hold whatever QUIC has not yet accepted and have no
bound, so a link's bytes are not a function of its profile.

## CAS-7: Faults

A malformed message on the link control stream closes the connection. A
malformed message on a room stream detaches only that room. Link loss ends
all attachments on that link at both ends. CAS-5 governs outstanding grants
and suspension.

On attach, link loss or a stale term the edge reads the verified directory.
While attached or contesting a room, it schedules a refresh every edge renewal
interval, earlier when a `Held` retry is due. With timely service this bounds
the delay to the next scheduled lookup. Restoring forwarding also requires any
residual exclusion, claim and renew, fence installation and the link handshake.

On reconnection the edge takes a fresh room number. The home sends the complete
CAS-1 image in chunks within the peer frame and pair limits. The edge installs
it and acknowledges the complete revision for this attachment. Order intervening
fences before its first grant. Masks, sender reports and subscriptions follow on
the new room stream.

On seeing a higher term a node suspends the room with RTC-7 cause `Term`,
ends its old-term leases and discards staged room output. The edge detaches from
the old home and clears `Term` only after installing the table and receiving
a valid lease for the new attachment. The new home clears `Term` when both
CAS-5 activation conditions hold.

## CAS-8: Topology and capability exclusions

CAS-1 fixes the topology. Cascade does not relay MoQ. [MOQ-6](moq.md) owns
MoQ relays. An edge does not record. RTC-9 recording runs on the room's
home. A participant moving to another node must rejoin with a higher epoch.
The move requires an authenticated RTC-8 admission for the prior generation.
Only the CAS-1 home allocates the new epoch. A participant hint confers no
admission authority.

## Not built

Until a cascade directory authority is available, starting the serving pool
with `Pool.cascade` set returns `ServeError.CascadeUnavailable`.
The serving Place belongs with the SFU in the realtime repository after cut 3.

## Settings

| Name | Default | Applies to |
| --- | --- | --- |
| `LinkLimits.rooms` | 64 | Rooms per link |
| `LinkLimits.layers` | 256 | Layers per link |
| `LinkLimits.link_bytes` | 1,048,576 bytes | Initial connection credit and transport send budget |
| `LinkLimits.lease_ms` | 2,000 ms | Per-link lease cap |
| Edge renewal interval | `lease_ms / 3` | Time between renewal requests |
| `LinkLimits.drift_ppm` | 1,000 ppm | Assumed rate bound for directory, home and every edge |
| `LinkLimits.guard_ms` | 5 ms | UDP send guard and transitive lease margin |
| [`place.cascade.mtu`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L5) | 1,400 bytes | Minimum validated datagram payload |
| [`place.cascade.drain_events`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L10) | 256 | Stream and media events per drain |
| [`place.cascade.send_batch`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L14) | 64 | Staged packets per send |
| [`place.cascade.congestion_step_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L17) | 150 ms | Shortest time between sheds on a link |
| [`place.cascade.congestion_recover_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/settings.hirsel#L20) | 3,000 ms | Quiet time before a link restores an encoding |

The common drift default allows for the Linux NTP frequency term of ±500 ppm.
Linux can also adjust the tick and phase. Apple's `adjtime` slews calendar time
at 500 or 5,000 ppm, while `mach_continuous_time` reads hardware time or
absolute time plus sleep. Neither kernel establishes a total lease-clock rate
bound. [Linux NTP](https://codebrowser.dev/linux/linux/kernel/time/ntp.c.html)
[Linux frequency limit](https://man7.org/linux/man-pages/man2/adjtimex.2.html)
[Apple calendar adjustment](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/kern/kern_ntptime.c)
[Apple continuous clock](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/clock.c)

With the default link cap and guard, `W(2,000 ms) = 2,005 ms`. A home with
2,000 ms remaining may grant 1,991 ms to an edge.

## Laws

For CAS-1, succession after an uncertain reservation must issue generations
above the reserved high-water. With all admitted IDs fenced, an older authorized
revoke leaves the maximum intact and a newer one raises it. Changing the term
or revision between pages prevents a partial image from authorizing a grant.
For CAS-5, the exclusion lasts until the nanosecond grant instant plus the
rounded wait, including for a grant between millisecond boundaries. Reconnecting
at the same node with a new ledger owner leaves the old grant outstanding.


- [Cascade directory and link laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/laws.hirsel)
- [Cascade lease and revocation laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/fence_laws.hirsel)
- [Cascade forwarding laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/forward_laws.hirsel)
- [Cascade repair laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/repair_laws.hirsel)
- [Cascade fault and admission laws](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/fault_laws.hirsel)
- [Three-node qualification runner](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/webrtc_sfu/cascade/k10/run.py)
