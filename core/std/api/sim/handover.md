# Simulated TCP handover

Use a world-level `Net` from `hirsel test --sim` to exercise
[NET-21](../../../../docs/spec/net.md#net-21-live-tcp-handover) across Units.
The world handles one replacement at a time.

Before starting a replacement, call `std.sim.handover.configure(n, setting)`
with `SetAllowances(tcp_kernel_bytes: limit)` to set the candidate's TCP
budget or `SetOsProfile(Linux)` or `SetOsProfile(Darwin)` to select the
simulated host profile.

The predecessor calls `std.sim.handover.start(n, mode, fault)`. Choose
`WarmOverlap` to run both generations together or `EscrowAcrossReap` to
hold the offered sockets across the predecessor's exit. Use `Healthy` for
a normal replacement or select a fault such as `KillNewBeforePrepared`.
The predecessor opts in to exporting with `handover.wait_request`. A
candidate's claim against a predecessor that has not opted in since its own
activation fails with `Aborted` before any request, and the predecessor keeps
its sockets. A fresh Unit calls `handover.claim` as the candidate. If the candidate
rejects the batch after reap, another Unit can claim it for the reopened
predecessor.

Both control calls return `Result[(), NetError]`. A successful start records
the scenario. The offer and claim operations determine its outcome.
