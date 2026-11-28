# SFU cascade

The directory, cascade adapter, router and K10 harness use suspend-inclusive
time for leases and monotonic time for transport and media.

`sfu_cascade` lets one room span several SFU nodes. Participants join the node nearest
them; the nodes relay each published layer between them over [QUIC](quic.md). It lives in
`core/programs/webrtc_sfu/cascade` as part of the SFU, because
its state is the router's: down-tracks, layers, fences. It extends [RTC-10](webrtc.md)'s
pooled service; a node that cascades no room behaves exactly as RTC-10 says.

The room directory is `RoomDirectory` (CAS-1). The cascade implements an
in-memory directory for the laws and K10 harness.

## CAS-1: Topology and the directory contract

- **Star per room.** Each room has one **home** node and any number of **edge** nodes. Every
  edge links to the home; edges never link to each other for that room. The home forwards a
  layer from one edge to another. Two hops at most, no loops, and one place where a fence
  starts.
- **One link per node pair.** A cascade link is one QUIC connection between two nodes, shared by
  every room the pair has in common. Rooms are multiplexed on it by a link-local room
  number assigned by the home; link numbers, like RTC-10's `RoomId`, are never reused on a
  link.
- **The directory contract.** The directory is linearizable per room. For each room it holds
  `(home: NodeId, term: u64)`, where the directory term rises each time the home changes, the end of the
  home's term lease, and the room's **fence table**: every `(participant, epoch)` fence a
  home of the room has committed. For each node it holds its address and its pins. A node
  acts as home only for a term the directory gave it, and every link message about a room
  carries the room's term; an edge refuses any message with a term lower than the highest it
  has seen for that room. So two homes in different terms cannot both drive an edge.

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

  - `claim(room, n, seen)` makes `n` home in term `seen + 1`, by compare-and-set on `term`:
    `Stale(t)` if the term is no longer `seen`, and `Held(until)` while the old term's lease
    may still be held (below). The new home reads the fence table with the term.
  - `renew(room, n, term, seq)` renews `n`'s term lease and answers the lease length in
    milliseconds, `Stale` if `term` is not current.
  - `commit_fence` appends a fence with a compare-and-set on the directory term.
    It returns `Stale` if the home has lost the term. A production directory must retain
    committed fences for the lifetime of the room.
  - `sim_directory` keeps the same table for the lifetime of its in-memory
    instance and allows simulation of unavailability and delay.

- **The home's term lease.** A home holds its term only under a lease from the directory,
  counted as CAS-5 counts an edge's lease: from the moment the home sent its `renew`, for the
  length the directory answered. The directory counts it from when it answered, by its own
  clock. A home routes media of the room, and grants edges leases, only while its term lease
  holds, and every grant it gives an edge is shrunk so that it ends before the home's own
  term lease can (CAS-5). `claim` answers `Held` until the old term's lease has provably
  ended by CAS-5's rule, `lease_ms × (1 + d) / (1 − d)` of the directory's clock after its
  last answer to `renew`, rounded up. So a home cut off from the directory stops forwarding,
  and so do its edges, before a new home can act, and a new home's `revoke` never races an
  old home that still forwards.

## CAS-2: Links

```hirsel signatures webrtc_sfu/cascade
pub type NodeId: key + cross = NodeId(Inline[u8, 16])
pub type PeerPins: send {
    node: NodeId,
    pins: List[quic.handshake.Pin]
}
pub const MAX_EVENTS_PER_DRAIN: u64 = 256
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

A cascade link is mutually authenticated: each side presents its node certificate and pins the
other's from the directory's `NodeEntry.pins`, through `quic`'s `client_pins` (the union of
listed `PeerPins`) on the accepting side and the pin list on the dialing side (QUIC-3). An
unknown peer is refused at the handshake, before any stream opens. A link uses ALPN
`hirsel-cascade-1`.

On `Hello`, the receiver binds the link's `NodeId` to the authenticated certificate:
`quic.peer_pin` must appear in the claimed node's `NodeEntry.pins` (`PeerPins`), and on a
dialed link `Hello`'s `NodeId` must equal the dialed peer. A mismatched pin or peer, a
second `Hello`, or any other control message arriving before a verified `Hello` closes the
link with `ERR_BAD_PEER`. Room streams are not read until `Hello` is verified: QUIC orders
nothing across streams, so a room stream's bytes may honestly arrive first, and they wait
unread, held by flow control, until the link's `Hello` binds its peer.

**Attachment to the pool.** Cascade attaches to RTC-10 through `Pool.cascade` as an optional
`VirtualUnit` door (alongside or independent of `Pool.bridge`, within the 64-door cap). The
cascade virtual unit task (`adapter_io.start_cascade`) owns the node's cascade UDP socket,
`LinkHub`, and `CascadeAdapter` over `router.Observer`; Unit 0 orders room changes (`Order`,
`CascadeOrder`) and accepts remote publication/fence proposals (`CascadePropose`), while media
and demand flow over the inter-unit media inboxes (`Carry.Media`, `Carry.RemoteMedia`,
`Carry.Demand`, `Carry.Layers`, `Carry.Key`, `Carry.Sender`).

**Canonical participants.** A room's home owns its participant identities. A participant who
joins at an edge is admitted by the edge's RTC-8 adapter, but its `(participant, epoch)` is
assigned by the home: the edge asks over the room's stream and admits only with the answer.
Edges never allocate participant ids of their own, so a fence names one participant on every
node.

Each link carries:

- **One link control stream**, bidirectional, opened by the dialing node, at urgency 0 so no
  room's traffic is ahead of it: link hello, room attach and detach, lease requests and
  grants (CAS-5), fences and their acknowledgements (CAS-4), and layer announcements (below).
  A malformed message on it closes the link.
- **One room stream per attached room**, bidirectional, opened at attach at urgency 1.
  It carries participant admissions, subscriptions, wanted masks, switch requests,
  scores and active-speaker levels, sender reports, and NACKs. Each room stream has
  separate stream flow-control credit. A malformed message on it detaches the
  room. Connection credit and congestion control are shared by all rooms on the
  link. Room fences travel on the higher-priority link control stream.
- Every control message carries `(room number, term, seq)`; `seq` is per room, per stream
  and per direction, so a room's messages are applied in order and an acknowledgement names
  what it covers.
- **QUIC datagrams for media.** Each datagram is one RTP packet as the router holds it after
  SRTP removal: the plaintext `Shared[Bytes]` of RTC-5, behind an 8-byte header of room
  number (`u32`) and layer number (`u32`). QUIC encrypts the link; SRTP is not reapplied
  between nodes. A room with SFrame (end-to-end) carries SFrame
  ciphertext as its payload, which the nodes cannot read, exactly as on one node. Each media
  datagram is sent with its room number as its `quic` tag, so a room's queued datagrams can
  be dropped at once (QUIC-7, CAS-5).
- **Layer numbers.** The sending node announces each layer on the link control stream before
  its first datagram: `Layer(room, term, layer_num, participant, epoch, kind, rid)`. A
  `layer_num` is bound to that `(participant, epoch)` and encoding for good, rises within a
  `(room number, term)`, and is never reused; a room that would pass 2^32 layer numbers in
  one term is detached and reattached under a new room number. A datagram whose layer is not
  announced is dropped and counted.
- **Canonical RTP metadata.** On a link, packets use one cascade table of header-extension
  ids and payload types, fixed in `core/programs/webrtc_sfu/cascade/canon.hirsel`: extension ids are
  the order of RTC-1's `Ext` variants from 1, and payload types are RTC-2's codec formats in
  order from 96. The sending node rewrites each packet into the table as RTC-5 rewrites for a
  subscriber, and the receiving node treats a link layer as a publication whose agreed
  formats and extmaps are the table, so its own RTC-5 rewrite for each local subscriber is
  unchanged.
- **Link MTU.** A link carries media only after DPLPMTUD has validated a path MTU that fits
  the largest RTP packet the room admits plus headers (1,400 bytes of datagram payload by
  default). Until then, or if the path cannot, the link is refused for
  media and reported: splitting an RTP packet over datagrams or falling back to a stream
  would add latency or head-of-line blocking that the room's clients never agreed to.

## CAS-3: Forwarding

- **One copy per layer per node.** A node subscribes upstream to a layer when its first local
  down-track needs it and ends the subscription when its last one leaves, as RTC-6's
  dynacast already decides per publication. The home sends each layer once over each link
  that subscribed it, and an edge fans it out locally through its own router.
- **Layer choice.** Each edge reports, per remote publication, its node's wanted mask: the
  union of its units' RTC-6 local wanted masks, sent on the room stream whenever it changes.
  The home takes each edge's mask as one more unit's `Wanted` in its own union, and forwards
  over a link exactly the encodings in that edge's mask. So an edge with one subscriber on
  the low layer and another on the high one receives both. A remote publisher's layers are
  switched at keyframes as local ones are, by the node where the subscriber is.
- **Repair is edge-local.** Each node keeps its own RTP-12 histories for the layers it
  receives, and answers its local subscribers' NACKs from them. A packet a node lacks is
  asked of its upstream node once per sequence number over the room stream; the upstream
  answers from its own history with a datagram, or not at all. A NACK never crosses two
  links: the home answers from its own history. PLI and FIR from an edge go to the home,
  which rate-limits them per publication as RTC-6 does for local subscribers.
- **Congestion.** The link's QUIC controller (QUIC-6) bounds the link. When a link's datagrams
  are dropped for congestion (counted by `quic`), the sending node lowers the layers it
  forwards over that link, highest first, as RTC-6's bandwidth estimate does for one
  subscriber. A congested link costs the rooms on that link, not other links.
- **Sender reports.** The home forwards each publication's RTCP SR timing over the room
  stream so edge nodes rewrite timestamps the same way the home does (RTC-4), and
  subscribers on any node see one consistent clock per publication.

**Distribution-adapter ownership and media handoff.** RTC-10 owns pool
registration and router state. `CascadeAdapter` runs as the pool's
`VirtualUnit` distribution adapter over the accepted-order `router.Observer`.

- `router.Router` owns local and remote-origin (`Origin.Remote(via)`) publications,
  local down-tracks, wanted-mask unions (`pause_delay_ms`), `Keyframes` PLI/FIR throttling,
  `fenced` high-water marks (including absent-id `Revoke` entries up to `RoomLimits.ids`),
  `causes` (`Signaling | Lease | Term`), and `lease_deadline_ms` / `lease_guard_ms`.
- `cascade` owns strictly inter-node distribution: `RoomDirectory` (CAS-1), `LinkHub` mTLS QUIC
  links and room streams (CAS-2), canonical RTP PT/extmap rewrite (`canon.hirsel`), the cross-node
  grant ledger and partition lease timers (`fence.hirsel`, emitting `router.Change.{Revoke,
  Suspend, SetLease}` onto Unit 0 instead of mirroring fence/suspend state), strictly edge-local
  1-hop RTP-12 repair (`repair.hirsel` over `History[quic.PayloadSlice]`, no duplicate PLI
  throttle), per-link congestion layer ceilings (`LinkCongestion`, capping only the congested link
  without mutating other links or local allocations), and exact `cascade_room_cost` (`cost.hirsel`,
  charged to the cascade virtual unit door via `signal.reserve_cascade`).
- **Outbound media and staged send fence:** The cascade virtual unit receives `router.Carried.Media`
  from the home unit, verifies `observer_routing_allowed` and `!observer_fenced`, rewrites once via
  `canon.rewrite_from_media` into a `quic.PayloadSlice`, records a shared handle in edge-local
  repair history, and for each subscribed edge whose `(edge.wanted_mask & link_ceiling)` includes
  the encoding, prepends the 8-byte `(room_num, layer_num)` header into a `quic.FramedSlice`
  (`quic.framed_prepend_inline`, zero payload copies per edge) and passes it to `quic.send_datagram`.
  The virtual unit stages QUIC output via `stage_links`, rechecks `enforce_leases` right before
  `send_staged`, and discards any uncommitted staged batch (`discard_staged`) alongside
  `drop_room_datagrams` on lease expiry, revocation, or term advance.
- **Inbound media:** `link.on_datagram` strips the 8-byte `(room_num, layer_num)` header from
  `quic.Event.Datagram` via `quic.payload_trim_front` (zero copies) and posts `Carry.RemoteMedia`
  holding that `quic.PayloadSlice` to Unit 0 (`router.inject_remote_media` -> `router_route.spread`).
- **Wanted masks and demand:** Remote edge `WantedMask` updates are unioned by `CascadeAdapter`
  and posted via `Carry.Demand` into `router_dynacast`'s single per-publication union (joining
  both dynacast demand and Unit 0 fan-out, while masking out `Origin.Remote(via)` to prevent
  reflection); local `Carry.Layers` updates for remote publications drive upstream `WantedMask`.
  Link loss, edge detach, and peer replacement recompute demand so dead edges never pin layers.

## CAS-4: The cross-node fence

The home calls `begin_revoke` to commit the fence and obtain the fence sequence.
Completion comes from `poll_revoke` once no node of the room will route that
participant's media at a fenced epoch, the same guarantee as RTC-7 across nodes.

0. The home commits the fence to the directory with `commit_fence(room, term, participant,
   epoch)`, a compare-and-set on its term. If it fails with `Stale(t)` the node is no longer
   home and `begin_revoke` returns `Error(Term(t))`; the caller revokes at the new home,
   which already has the fence table. The built directory reports unavailability as
   `Error(Router(Suspended))` from `begin_revoke`. The production directory must
   establish the commit before the operation can complete. So
   a home that fails after completion cannot take the fence with it: the next home reads it with
   its term (CAS-7).
1. The home applies RTC-7 on its own units.
2. It sends `Fence(participant, epoch, seq)` on the link control stream of every link in the
   room's grant ledger (CAS-5), after its own fence holds. Every link: not only those it
   believes involved, for the reason RTC-7 gives for units.
3. An edge applies RTC-7 locally, with one addition: datagrams from the link whose layer
   belongs to the participant at a fenced epoch are dropped when taken, like an inter-unit
   message in RTC-7 step 4. It then acknowledges `seq`.
4. `poll_revoke` returns `true` when every edge in the ledger has acknowledged, or when CAS-5
   makes an unacknowledged edge safe.

Both ends of a link drop a fenced participant's media at ingress: the edge as step 3 says,
and the home for datagrams arriving from edges, whose layer numbers map to a fenced
`(participant, epoch)` once step 1 holds. Media of the participant already in a link's
datagrams before a node's fence point may still arrive, and that node drops it, because its
fence is set before it acknowledges.

CAS-5 applies RTC-7 suspension with cause `Lease` or `Term`.

## CAS-5: Partitions fail closed

A fence must not wait forever for an edge it cannot reach, and it must not return while that
edge might still be forwarding. Leases resolve both. Below, `d` is
`drift_ppm / 10⁶` and `L` is `lease_ms`.

- **The lease clock.** The directory, home and edges read lease time from
  `std.clock.boot_ns`, which counts host suspend using `CLOCK_BOOTTIME` on Linux and
  `mach_continuous_time` on macOS. The adapter and media units check deadlines against
  that clock. QUIC, socket deadlines and media timing use monotonic time. Pausing a VM
  whose boot clock does not count the pause falls outside `drift_ppm`. Cascade nodes
  must not be paused that way while they hold a lease.
- **Leases.** An edge may forward media of a room (to its local subscribers and up the link)
  only while it holds a lease from the home. It asks for renewal every `L / 3` with
  `LeaseRequest(room, term, seq)`; `seq` rises with each request. The home answers
  `LeaseGrant(room, term, seq, remaining)`, echoing the request's `seq`. The edge applies a
  grant only if its `seq` is that of a request it sent, takes the lease's start to be the
  moment it *sent that request*, by its own lease clock, and holds the lease until that start
  plus `min(L, remaining)`. A late grant for an older request therefore never extends a lease
  from a newer request's start. The home counts the lease from the moment it *sent the
  grant*, by its own clock.
- **Transitive leases.** A home's grant must end before its own term lease can. With `R` the
  milliseconds left on the home's term lease when it grants, `remaining` is
  `floor(R × (1 − d) / (1 + d)) − guard_ms`, and no grant is sent when that is not positive.
  The edge's lease then ends, in real time, at most `remaining / (1 − d)` after the grant,
  and the home's term lease lasts at least `R / (1 + d)` of real time after it, which is no
  sooner.
- **Commit eligibility.** Each media unit holds the room's lease deadline:
  the edge lease on an edge and the term lease on the home. At handoff to the
  socket, a batch carrying the room's media is eligible for commitment only if
  `now + guard_ms ≤ deadline`. If this check fails, the unit drops the room's
  queued link datagrams and batched packets for local subscribers.
  The lease proof assumes that any batch admitted on this check finishes
  committing to UDP within `guard_ms` of the check. Under that bounded-send
  assumption, no room media is committed to UDP after expiry. NET-16 specifies
  partial commits and deadline checks between send windows. The default
  `guard_ms` is 5 ms.
- **Expiry.** When an edge's lease ends without renewal, the edge also applies RTC-7 suspend
  with cause `Lease` to the room on its own units. It forwards nothing of the room, in either
  direction, until a new lease. Local ICE and DTLS stay up, as suspend keeps them, so
  recovery needs no new handshakes.
- **No renewal across a pending fence.** From the moment the home sends a fence to an edge, it
  grants that edge no lease renewal for the room until the edge acknowledges the fence.
- **The grant ledger.** The home keeps, per room, every edge it has granted a lease in the
  current term, with the time it sent the last grant. An edge leaves the ledger only when it
  has acknowledged every fence sent to it and detached, or when its last grant is older than
  the wait below. Losing the link or the edge detaching does not remove it: CAS-4 waits on
  every edge in the ledger, linked or not.
- **The fence across a partition.** The home treats an edge as safe when it
  acknowledges, or when `ceil(L × (1 + d) / (1 − d))` of the home's lease clock
  has passed since the last grant before the fence. In the latter case the home
  closes the room on that link. The edge counts from its request, which preceded
  the grant, so its lease ends within `L / (1 − d)` of real time from the grant.
  With the home clock fast by `d`, the wait still covers that time. The home rounds
  its wait up and the edge rounds its remaining time down. After this wait the
  edge is no longer eligible to commit room media. The bounded-send assumption
  above also covers batches already handed off.
- **What the caller sees.** The first `poll_revoke` that returns `true` reports
  completion after every edge is safe. The router emits `Event.Severed(room, node)`
  for each dropped edge. RTC-8's adapter reports this to the room application.
- **Bound.** Under the scheduling, clock and send assumptions above, the bound is the directory commit, plus the slowest
  edge's RTC-7 bound plus one link round trip when every edge answers. When one cannot, the
  home's wait is `ceil(L × (1 + d) / (1 − d))` of its own clock after the last grant, which
  is at most `L × (1 + d) / (1 − d)²` of real time, plus 1 ms of rounding; the last grant
  came before the fence, so that bounds the time after the fence is sent. The default `L`
  is 2,000 ms.
- **Clock rate.** The proof assumes that every node's lease clock rate stays
  within `drift_ppm` (default 200 ppm) of real time. There is no assumption about wall-clock
  agreement. A node whose clock runs faster than that breaks the guarantee. This is the same
  assumption leases make in Chubby and in etcd's leader lease.

## CAS-6: Memory and bounds

A link is charged at attach: per room, its layer table, its sequence windows, its room
stream's buffers and its RTP-12 histories for the layers it may receive, from the room's
`RoomLimits` (RTC-10's `room_cost` gains a `cascade` term per link). The link itself is
charged QUIC-9's cost, and the home's grant ledger one entry per edge per room.
`limits.rooms` and `limits.layers` bound what one peer node can ask for, and an attach past
either is refused by name, as RTC-10 refuses an Open. Datagrams a node cannot route at once
are dropped and counted, never queued, as RTC-5's ingress does. Stream frame extraction
advances a read offset in place and compacts only once at least half the buffer is
consumed, keeping drain work linear in bytes read. Each `process_events` call (and so each
`drive_links` round) drains every readable stream once and emits at most
`MAX_EVENTS_PER_DRAIN` (256) events per stream; frames past the cap stay buffered and resume
on the next call. A stream is not read from QUIC while more than one maximum frame of
unread bytes is buffered, so flow control, not the receive buffer, absorbs a backlog.
Datagrams sit outside the cap: each is one QUIC event already bounded by QUIC-9.

## CAS-7: Faults

- A link's loss (idle timeout, reset, a QUIC error) ends its rooms' attachments on both
  sides, but not the home's grant ledger (CAS-5). The edge's leases run out and it suspends
  those rooms. When the link returns the edge reattaches under new link-local room numbers,
  in this order: the home sends the room's whole fence table on the link control stream,
  the edge applies it and acknowledges, and only then does the home send the room's first
  `LeaseGrant` on the new link. Masks, SRs and subscriptions follow on the new room stream.
  An edge therefore never forwards a room's media under a lease while missing a fence the
  room has.
- A malformed message on a room stream detaches that room from the link and leaves the
  link's other rooms running. A malformed message on the link control stream closes the
  link.
- A home change (a new term in the directory) ends every lease of the old term. The new home
  reads the room's fence table with its term from `claim`, applies every fence on its own
  units before it routes, and sends the table to each edge before granting it a lease, as
  on reattach. Edges that see the new term detach from the old home and attach to the new
  one.

## CAS-8: Topology and capability exclusions

- Edge-to-edge links, trees and meshes.
- Cascading MoQ relays; MoQ has its own relay ([MoQ](moq.md) MOQ-6).
- Recording on an edge; recording stays on the home (RTC-9).
- Moving a participant between nodes mid-session: they rejoin with a higher epoch on the
  other node, as RTC-8 rejoins.
- Each node pair has one cascade link, owned by one unit (CAS-2).

## Laws

- [Cascade directory and link laws](../../core/programs/webrtc_sfu/cascade/laws.hirsel)
- [Cascade lease and revocation laws](../../core/programs/webrtc_sfu/cascade/fence_laws.hirsel)
- [Cascade forwarding laws](../../core/programs/webrtc_sfu/cascade/forward_laws.hirsel)
- [Cascade repair laws](../../core/programs/webrtc_sfu/cascade/repair_laws.hirsel)
- [Cascade fault and admission laws](../../core/programs/webrtc_sfu/cascade/fault_laws.hirsel)
- [Three-node qualification runner](../../core/programs/webrtc_sfu/cascade/k10/run.py)
