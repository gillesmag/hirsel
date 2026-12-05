# Simulated partitions

[Simulated UDP](udp.md). [Simulation network](net.md).

`sim.partition` draws network partition schedules from a `sim.world.Plan` and applies them
to running `sim.udp` and `sim.net` providers. The model follows
TigerBeetle's packet simulator: each partition splits the nodes into two
sides, either both ways or one way.

```hirsel
pub type Mode: send = Connected | UniformSize | UniformPartition | IsolateSingle
pub type Symmetry: send = Symmetric | Asymmetric
pub type Episode: send { starts_ns: u64, ends_ns: u64, side: List[bool], open: Option[bool] }
pub type Schedule: send { mode: Mode, symmetry: Symmetry, episodes: List[Episode] }
pub fn schedule(mut plan: sim.world.Plan, nodes: u64, start_ns: u64, span_ns: u64) -> Schedule
pub fn blocked(s: Schedule, from: u64, to: u64, at_ns: u64) -> bool
pub fn healed_ns(s: Schedule) -> u64
pub fn show(s: Schedule, mut out: String)
```

`schedule` is a pure function of its arguments and the plan's draws. It
draws a mode and a symmetry. `Connected` draws no partition, so a plan can
serve as a control; a scripted word of zero draws `Connected`, so shrinking
a `sim.world.Script` toward zero words shrinks toward no partition. Every other mode draws one to three partitions. The span is
cut into that many equal slots. A partition starts in the first half of its
slot and lasts a quarter to a half of the slot, so the network is whole
between partitions and after the last. Each partition draws its own split:

- `UniformSize` draws a side size from 1 to `nodes - 1` and fills that side
  from a shuffle.
- `UniformPartition` puts each node on a side by a fair draw, and moves one
  node across if every node landed on the same side.
- `IsolateSingle` puts one node alone on its side.

`nodes` must be at least 2 and `span_ns` at least 12.

`blocked` says whether traffic sent from node `from` to node `to` is cut at
`at_ns`. Nodes on the same side always reach each other. Across the split, a
`Symmetric` partition blocks both directions. An `Asymmetric` one blocks
only the traffic sent from the side other than `open`. Each partition covers
`[starts_ns, ends_ns)`. `healed_ns` is the end of the last partition, or
zero when there is none. `show` appends a one-line description for a
failure's repro.

## Applying a schedule

```hirsel
pub opaque type Faults: send
pub fn faults(take s: Schedule, take ips: List[Ip], udp: Option[Net], tcp: Option[Net]) -> Faults
pub fn step(mut f: Faults, at_ns: u64) -> Result[(), NetError] waits
pub fn partitioned(f: Faults, at_ns: u64) -> bool
pub fn cuts(f: Faults) -> u64
pub fn restore_all(mut f: Faults) -> Result[(), NetError] waits
```

Node `i` is address `ips[i]`, on the `sim.udp` provider serving `udp` and
the `sim.net` server for `tcp`, whichever are given. `step` brings each
directed link to the schedule at `at_ns`, changing only links whose state
differs from what this value last set. A link it blocks gets a
[`sim.udp.link`](udp.md#directed-links) `Cut` and a
[`sim.net.cut`](net.md#changing-partitions-during-a-run) `Stall`. A link it
no longer blocks is restored, which also clears any other setting on that
link. Call `step` as virtual time advances, for example once per round of a
law's loop. `partitioned` reports whether `at_ns` is before the schedule
heals, so a law can count its liveness budget from the heal. `cuts` counts
the directed links `step` has cut, so a law can witness that its run
reached a partition.
`restore_all` restores every link the value has cut.
