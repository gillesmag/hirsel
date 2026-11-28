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
a link-local room number to each attachment. A link never reuses a number.

The directory is linearizable per room. It associates a room with its home,
term, term lease expiry and committed participant fences, and each node with
its address and certificate pins. Only the directory can confer the home
role. An edge refuses any room message with a term below the highest it has
seen for that room. CAS-2 defines how messages identify the term.

```hirsel signatures webrtc_sfu/cascade
pub opaque type RoomDirectory
pub type DirEntry {
    home: NodeId,
    term: u64,
    fences: List[(u64, u64)]
}
pub type NodeEntry {
    addr: Addr,
    pins: List[quic.handshake.Pin]
}
pub type DirError = Stale(term: u64) | Held(until_ms: u64) | Unknown | Unavailable

pub fn sim_directory(clock: Clock, drift_ppm: u32) -> RoomDirectory
pub fn read(d: RoomDirectory, room: Bytes) -> Result[DirEntry, DirError] waits
pub fn node(d: RoomDirectory, n: NodeId) -> Result[NodeEntry, DirError] waits
pub fn claim(mut d: RoomDirectory, room: Bytes, n: NodeId, seen: u64) -> Result[u64, DirError] waits
pub fn renew(mut d: RoomDirectory, room: Bytes, n: NodeId, term: u64, seq: u64) -> Result[u32, DirError] waits
pub fn commit_fence(mut d: RoomDirectory, room: Bytes, term: u64, participant: u64, epoch: u64) -> Result[(), DirError] waits
```

- `claim(room, n, seen)` compares the directory term with `seen`. A mismatch
  returns `Stale(current)`. While the old term lease may still hold, the
  directory returns `Held(until_ms)` under CAS-5. On success, `n` becomes
  home in term `seen + 1` and can read the room's fences with its term.
- `renew(room, n, term, seq)` renews the home's term lease and returns its
  duration in milliseconds. A stale term returns `Stale`. CAS-5 defines the
  deadline.
- `commit_fence` commits a participant and epoch conditional on the current
  term. A lost term returns `Stale`. The room's fence table retains every committed
  `(participant, epoch)` for the room's lifetime, including across home changes.
- `sim_directory` provides these operations in memory for the lifetime of the
  instance. Its clock, delay and availability can be controlled in simulation.

## CAS-2: Links

```hirsel signatures webrtc_sfu/cascade
pub type NodeId: key + cross = NodeId(Inline[u8, 16])
pub type PeerPins: send {
    node: NodeId,
    pins: List[quic.handshake.Pin]
}
pub type LinkLimits: key + cross {
    rooms: u32,
    layers: u32,
    link_bytes: u64,
    lease_ms: u32,
    drift_ppm: u32,
    guard_ms: u32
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

pub fn link_hub(local_node: NodeId, r: Random, limits: LinkLimits, take identity: quic.handshake.Identity, take bindings: List[PeerPins], max_connections: u32) -> Result[LinkHub, LinkError]
pub fn cascade_adapter(clock: Clock, unit: u16, local_node: NodeId, limits: LinkLimits) -> CascadeAdapter
pub fn begin_revoke(mut a: CascadeAdapter, mut hub: LinkHub, mut dir: RoomDirectory, room_name: Bytes, participant: u64, epoch: u64) -> Result[u64, CascadeError] waits
pub fn poll_revoke(mut a: CascadeAdapter, mut hub: LinkHub, room_name: Bytes, fence_seq: u64, boot: router.BootMs) -> bool
```

**Peer identity.** Both nodes present a certificate and negotiate ALPN
`hirsel-cascade-1`. Under QUIC-3 the dialer pins the directory entry of the
intended peer. The acceptor sets `client_pins` to the union of its listed
`PeerPins`. An unknown certificate fails the handshake before any stream opens.

Each side sends one `Hello` on the link control stream. The receiver checks
that `quic.peer_pin` belongs to the claimed `NodeId` and, on a dialed link,
that the identity matches the intended peer. A mismatched identity or pin,
a second `Hello`, or any other control message before a verified `Hello`
closes the link with `ERR_BAD_PEER`. Room bytes arriving before verification
stay unread under QUIC flow control.

**Pool and participant admission.** A node uses the optional `Pool.cascade`
virtual door, with or without `Pool.bridge`. [RTC-10](webrtc.md) owns the door
limit, pool attachment and single-node service. A node with no cascaded room
behaves exactly as RTC-10 specifies. Unit 0 orders room changes and
accepts remote publication and fence proposals. The adapter observes that
accepted order through `router.Observer`. For an edge join, the RTC-8
adapter requests a canonical `(participant, epoch)` on the room stream. Only
the home assigns it. The edge waits for the answer before admitting the join.

**Streams.** Stream frames contain a variable-length tag, a variable-length
body length and the body. [Wire message definitions](../../core/programs/webrtc_sfu/cascade/wire.hirsel)
give the tags and field encodings. Room-scoped control messages carry
`(room_num, term, seq)`. The sequence is per room, stream and direction.
The receiver applies messages in order and acknowledgments name the sequence
they cover.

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
term. If a room would use more than 2³² layer numbers in one term, it
detaches and reattaches under a new room number. A receiver drops and counts datagrams for an
unannounced layer.

On the link, RTP header-extension IDs follow the RTC-1 `Ext` order starting
at 1. Payload types follow the RTC-2 codec order starting at 96. The sender
rewrites to this [canonical table](../../core/programs/webrtc_sfu/cascade/canon.hirsel).
The receiver treats the layer as a publication negotiated with that table
and applies the RTC-5 subscriber rewrite.

DPLPMTUD must validate enough datagram payload for the room's largest admitted
RTP packet plus its cascade header. The payload floor is `MIN_MTU_PAYLOAD`.
Until the path qualifies, the node refuses and reports media on the link.
It neither splits a packet nor carries it on a stream.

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

- Each node answers its local subscribers' NACKs from its RTP-12 history.
  For a missing packet it requests the sequence number once from the upstream
  node on the room stream. That node replies by datagram if it has the packet.
  The home never relays a NACK across a second link.
- An edge sends PLI and FIR requests to the home, which applies the RTC-6
  per-publication throttle.
- QUIC-6 bounds each link. When QUIC counts a congestion drop, the sender
  sheds the highest forwarded layers first on that link. Other links and
  local allocations keep their layers.
- The home forwards RTCP sender-report timing on the room stream. Subscribers
  on every node see one consistent RTC-4 clock per publication.

## CAS-4: The cross-node fence

A completed revoke extends RTC-7 to every node in the room. Once it completes,
no node routes the participant's media at a fenced epoch.

0. The home calls `begin_revoke`. It commits the fence through CAS-1 before
   returning a fence sequence. A stale term returns `Error(Term(t))` and the
   caller revokes at the new home. Directory unavailability returns
   `Error(Router(Suspended))`.
1. The home applies RTC-7 across its own units.
2. Once its local fence holds, the home sends `Fence(participant, epoch, seq)`
   on the control stream of every linked edge in the room's CAS-5 grant
   ledger. Disconnected edges still count toward completion.
3. Each edge applies RTC-7 before acknowledging the sequence. At both home
   and edge, the fence covers ingress as well as output. A datagram already
   in flight is dropped on arrival if its layer identifies a fenced epoch.
4. `poll_revoke(room, fence_seq, boot)` first returns `true` when the local
   fence holds and every edge in the ledger has acknowledged or is safe
   under CAS-5.

## CAS-5: Partitions fail closed

**Clocks.** The directory, home and edges use suspend-inclusive
`std.clock.boot_ns` for leases and commit eligibility. QUIC, socket deadlines
and media timing use monotonic time. Each lease clock's rate must stay within
`d = drift_ppm / 10⁶` of real time. Wall clocks need no alignment. A node
holding a lease must not pause a VM whose boot clock stops during the pause.

**Term lease.** The home may route room media or grant an edge lease only
while it holds the directory term lease. Its deadline is the time it sent
`renew` plus the duration returned. The directory measures from its answer.
For a lease of `x` milliseconds define `W(x) = ceil(x × (1 + d) / (1 − d))`.
The directory refuses another claim until `W` of the duration it returned
has passed on its own clock after its last answer.

**Edge lease.** An edge may forward a room's media, to local subscribers or
over the link, only while it holds an edge lease from the home. It requests
renewal at the renewal interval, using a strictly increasing sequence. The
home echoes that sequence in its grant. Let `L` be the home's `lease_ms`.
If `R` milliseconds remain on the home's own term lease at grant time,
the grant's `remaining` is
`min(L, floor(R × (1 − d) / (1 + d)) − guard_ms)`.
The home sends no grant for a nonpositive result.

The edge accepts a grant only for a request it sent. Its deadline is that
request's send time on its lease clock plus `min(lease_ms, remaining)`,
using its own `lease_ms`. A delayed grant therefore cannot extend the lease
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

**Partition fence.** For each room and term the home keeps a grant ledger:
every edge it has granted a lease and the time of its last grant. From sending a
fence until acknowledgment, the home grants that edge no renewal for the
room. An edge leaves the ledger only after detaching and acknowledging
every fence sent to it, or after the last grant's wait expires. Link loss
or detachment alone cannot make an edge safe.

An unacknowledged edge is safe once `W(L)` has elapsed on the home's lease
clock since the last grant before the fence. The home then closes the room
on that link. The edge sent its request before the grant, so even the slowest
edge clock expires within `L / (1 − d)` of real time after the grant.
Rounding the home's wait up covers that interval even on the fastest home
clock. The UDP commit assumption covers batches already handed off.

For every dropped edge the router emits `Event.Severed(room, node)` and the
RTC-8 adapter reports it to the application. Under these scheduling, clock
and send assumptions, when every edge answers the completion bound is the
directory commit plus the slowest edge's RTC-7 bound and one link round
trip. For an unreachable edge, its last grant precedes the fence send. The
partition wait therefore costs at most `L × (1 + d) / (1 − d)²` of real
time plus 1 ms for rounding after the fence is sent.

## CAS-6: Memory and bounds

At attach, RTC-10 charges `cascade_room_cost(RoomLimits, LinkLimits)` on the
cascade virtual door for each room on a link. The charge covers layer tables,
sequence windows, room-stream buffers, RTP-12 histories and the home's
ledger entry per edge and room. QUIC-9 owns the link's transport cost.
An attach beyond `LinkLimits.rooms` or `LinkLimits.layers` returns a named
refusal. A node drops and counts datagrams it cannot route immediately.

Each `process_events` call or `drive_links` round drains every readable
stream once, up to `MAX_EVENTS_PER_DRAIN` events per stream. Remaining frames
resume on the next call. Drain work is linear in bytes read. When more than
one maximum frame of unread bytes is buffered, the node stops reading that
stream from QUIC. Datagram events use the separate QUIC-9 bound.

## CAS-7: Faults

A malformed message on the link control stream closes the connection. A
malformed message on a room stream detaches only that room. Link loss ends
all attachments on that link at both ends. CAS-5 governs outstanding grants
and suspension.

On reconnection the edge reattaches with fresh link-local room numbers.
For each room the home sends its entire fence table on the control stream.
The edge applies it and acknowledges. Only then may the home send the first
`LeaseGrant`. Masks, sender reports and subscriptions follow on the new
room stream. An edge never forwards a room's media under a lease while
missing a fence the room has.

A new directory term ends all old-term leases. The new home reads the fence
table with its term and applies it locally before routing. Each edge detaches
from the old home when it sees the new term. It attaches to the new home
under the same fence-table and lease ordering as on reconnection. A node
that sees the new term applies RTC-7 suspension with cause `Term` to the room.

## CAS-8: Topology and capability exclusions

CAS-1 fixes the topology. Cascade does not relay MoQ. [MOQ-6](moq.md) owns
MoQ relays. An edge does not record. RTC-9 recording runs on the room's
home. A participant moving to another node must rejoin with a higher epoch
under RTC-8.

## Settings

| Name | Default | Applies to |
| --- | --- | --- |
| `LinkLimits.rooms` | 64 | Rooms per link |
| `LinkLimits.layers` | 256 | Layers per link |
| `LinkLimits.link_bytes` | 1,048,576 bytes | Initial connection credit and transport send budget |
| `LinkLimits.lease_ms` | 2,000 ms | Lease duration |
| Edge renewal interval | `lease_ms / 3` | Time between renewal requests |
| `LinkLimits.drift_ppm` | 200 ppm | Maximum lease-clock rate error |
| `LinkLimits.guard_ms` | 5 ms | UDP send guard and transitive lease margin |
| `MIN_MTU_PAYLOAD` | 1,400 bytes | Minimum validated datagram payload |
| `MAX_EVENTS_PER_DRAIN` | 256 | Events per readable stream per call |

## Laws

- [Cascade directory and link laws](../../core/programs/webrtc_sfu/cascade/laws.hirsel)
- [Cascade lease and revocation laws](../../core/programs/webrtc_sfu/cascade/fence_laws.hirsel)
- [Cascade forwarding laws](../../core/programs/webrtc_sfu/cascade/forward_laws.hirsel)
- [Cascade repair laws](../../core/programs/webrtc_sfu/cascade/repair_laws.hirsel)
- [Cascade fault and admission laws](../../core/programs/webrtc_sfu/cascade/fault_laws.hirsel)
- [Three-node qualification runner](../../core/programs/webrtc_sfu/cascade/k10/run.py)
