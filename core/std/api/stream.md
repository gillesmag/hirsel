# HTTP streams

[HTTP](http.md). [Specification](../../../docs/spec/http.md#2-stream-ownership).

`lease(milliseconds)` constructs the positive lifetime used by `http.Config.lease`.
Zero returns `Error(ZeroLease())`. `DEFAULT_LEASE` is 300,000 ms.

`spec(request, status, bounds, state, producer)` encodes the initial state
and reserves a prefix for the response head in one block. `header` adds a
response field. Refusal to enter the byte bound returns Allocation. A refused
allocation in the body raises Capacity. Return `Stream(spec)` from a route with a `stream_bytes`
allowance. The supervisor admits the group before the first response byte.

The producer is a function that takes a `Seed` and calls
`produce(take seed, next)`. The `next` function mutates its decoded state
and returns one nonempty event, `None` at EOF, or an error. The producer
starts after the first head byte, decodes the state once in its own task and takes one of two credits
before entering the event's byte and step bounds. The writer releases a
credit after sending the complete event.

HTTP/1.1 uses one chunk per event and a terminating chunk. HTTP/1.0
delimits with a close. HEAD sends just the head. A committed
`text/event-stream` gets heartbeat comments while the writer and queue
are idle, and `Cache-Control: no-store` and `X-Accel-Buffering: no` unless
its fields set them. A producer that fails, or returns an empty or oversized
event, ends the stream without the terminating chunk. For non-relayed streams without an
explicit length, the lease begins at the first response byte and covers the
whole stream. An observer joins the producer and returns its cause chain to the transport owner. The group cancels and joins its children on exit.

`spec_owned` moves a sendable owning callback into the admitted producer.
The callback receives the stream's clock and the caller's optional directory
grant. It can call `produce_owned` with already-owned state. Each item follows
the same credit, byte and step bounds as `produce`, and a disconnected peer
cancels the producer. The callback may capture plain functions selected by
the route configuration.

`spec_contextual(request, status, bounds)` reserves a regular producer stream
whose state comes from `http.serve_with_promotion_context`. Its `PromotionConfig.make_stream` factory
receives the originating connection's supervisor state after a slot is
available. It can return `None` to refuse promotion. Pass the typed result to
`drive_contextual(take work, take state, producer)` in that server's driver.
The producer `fn(take Seed, Clock, take P) waits` can call `produce_owned`
with a `send` state that holds capabilities or resources. The normal stream
credit, byte, step, lease and cancellation rules apply. Use `needs_context`
to detect offers that require a supervisor factory, including managed streams.

`hold_send_credit(mut spec, take credit)` attaches one `http.SendCredit` to a
stream specification. The spec carries the credit through preparation and
promotion; it returns when the last wire owner settles: a finished stream, a
disconnected peer or a refused promotion. A duplicate attachment refuses and
keeps both credits with their owners.

`spec_relay(request, status, bounds, take fields, take upstream, idle_ms)`
relays an upstream response whose head the handler has read with
[`http_client`](http_client.md): it moves the live `Connection` into the
stream and writes the handler's status and `fields`, each checked as
`header` checks one. Append `http_client.relay_fields(upstream, mut fields)` to forward the
upstream's end-to-end fields; the [`hirsel.ai/s3`](https://github.com/hirsel-lang/s3) object route passes the few
it chose. The producer reads at most `event_max`
rounded down to 8 bytes per credit, each read under a deadline `idle_ms`
from its start, and writes each read as one chunk: the client's decoded body
equals the upstream's, with no heartbeat. Only upstream's clean end sends the
terminating chunk; a read error, a cut body, the idle deadline, a client
close, the lease or a stop close without it, and every end drops the
connection, closing upstream. It refuses `InvalidStream` unless the
connection is at a fresh response head and `event_max` is at least 8. On an
upstream failure before its head, answer `http_client.gateway_status(error)`
(502, or 504 for `Deadline`) instead
([HTTP response outcomes](../../../docs/spec/http.md#http-10-outcomes)).

`spec_fixed(request, status, length, bounds, take pull, take driver)`
gives a stream an explicit `Content-Length`. The driver receives the pull
endpoint as a resource argument and can call `produce_pieces`. A `Read` on
that endpoint asks for a nonempty prefix of up to `length` bytes at `offset`
and is answered with a `Slice`: `slice(take backing, at, len)` names a range
of a `Shared[Bytes]` backing, and `slice_bytes` reads it in place. A
`produce_pieces` item is a `Piece`, either `Made(bytes)` or `Lent(slice)`.
The writer sends a lent slice straight from its backing, so no stage between
the source and the socket copies it; its length, not its backing, counts
against `event_max`, and the backing stays charged where it was made. The writer
sends raw bytes, refuses any item that would overrun the length, and
suppresses heartbeat comments. After each completed write, including the head,
the owner allows up to `Config.write_ms` for the next item. Each write has its
own `Config.write_ms` deadline. A timeout, read failure or fence can close
this response before its advertised length is delivered. `content_length`
returns the explicit length when one was set.

`spec_relay_fixed(req, status, length, room, take fields, take upstream, idle_ms)`
accepts a fresh response whose validated framing is exactly `ContentLength(length)`.
A mismatch returns `InvalidStream` before promotion. It uses the same upstream
producer, credits and finite lease as `spec_relay`. The client receives one
Content-Length field. If upstream ends early or a write fails, the connection
closes with the declared length unmet.

For both relay constructors, `http.relay_deadline(req)` is the absolute
listener deadline, measured from request head completion with the stream
lease. `limit_relay_deadline(mut spec, until)` narrows it to an earlier
application deadline. Waiting for downstream credit consumes only this total
lifetime. Each credited upstream read receives its own progress allowance.
