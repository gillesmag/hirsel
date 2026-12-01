# HTTP upgrade

[HTTP](http.md). [Specification](../../../docs/spec/http.md#http-10-outcomes).

`spec(request, protocol, bytes, take target)` checks the client's
protocol offer. `encoded(request, argument, run)` builds a target by encoding
a codec argument under `state_max`. `Encoded(list.new(), run)` passes unit.
`Context(key)` asks the supervisor for a typed session. The route's
`upgrade_bytes` limits the new task's reservation. To add protocol
headers to the 101, put field pairs in the spec's `fields`. Refusal to enter
the byte bound returns Allocation. A refused allocation in the body raises
Capacity.

Return `Upgrade(spec)` from the raw handler. The supervisor admits the
promoted transport owner before the 101 is written. A refusal returns both halves
to HTTP for a 503. The owner retains the socket until the 101 has been written.

For `Context(key)`, supply `make_session` to `http.serve_with_connection_plan`
or set `PromotionConfig.make_session` for `http.serve_with_promotion_context`. After finding an upgrade slot, the
supervisor calls the factory with `key` and the originating connection's
`ConnectionPlan.retire`. Return `None` to refuse. Return
`Some(upgrade.Session(state: channel.sender(world), run: play))` to give
`play(take socket: upgrade.Taken, take world: Sender[Command])` its own sender.
Any `S: send` fits the state field. The factory can allocate up to `state_max`.
The admitted task moves the state into `run` once. A refused spawn drops it.
For encoded targets, set `PromotionConfig.make_session` to `None`.

`tunnel(request, bytes, take target)` accepts a CONNECT request in the same way.
The connection writes `200 OK` with the spec's fields and no framing fields, and
the socket then carries the raw tunnel bytes.
[CONNECT](../../../docs/spec/http.md#http-10-outcomes).

The protocol's first call is `start(take handover)`. It decodes the argument
inside the protocol task's reservation and asks the owner to send the full 101. It then returns the
protocol socket and decoded argument. A contextual entry uses `Started[()]`
and receives its state as the second call argument. Malformed argument bytes return Decode.
A refused allocation raises Capacity before the 101 is written. `read`
consumes already buffered
tail bytes first. `write` reports the number of bytes accepted by the socket.
Call `established(mut socket)` when protocol setup completes to release the
first-phase slot. The admitted socket slot stays in use until its task ends.
When the server stops, `stop_deadline(socket)` exposes the original deadline.
Socket reads and writes issued after stop use the earlier deadline.
