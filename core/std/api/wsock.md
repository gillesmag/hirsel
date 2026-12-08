# WebSocket socket driver

The socket server admits the transport peer. Runner applies its [forwarded-source policy](../../programs/runner/ingress_policy.md) when it owns ingress.

`defaults(take origin)` requires a [WebSocket origin policy](../../../docs/spec/http.md#websocket-origin-policy).
It supplies max_frame 262144, pending_max 1024 and upgrade/Hello/
close/idle durations 5000/10000/5000/30000 milliseconds. `pending` allocates
one bounded token channel. `acquire` returns a Pending resource or None for
HTTP 503. The resource returns its token on timeout, refusal, allocation
failure or cancellation. The runner calls `hello_accepted` only after decoding
and admitting Hello; `welcomed` clears the separate Hello deadline.

`server` consumes a Socket and pending lease, validates the bounded request
and source, writes the 101 response and returns `Upgraded` with the
read-ahead length. Its reader keeps
only the request's frame read-ahead, copied into storage of exactly its length
and charged to the connection; the `http1.HEAD_MAX` request buffer is released. Its timers start Hello at the completed 101. `server_with` calls a
source policy after sanitization and before 101, under the original accept
deadline; refusal is 503. `hello_deadline` exposes the fixed Hello deadline to
the runner owner. `refuse_socket` sends a bounded HTTP refusal while keeping
its socket halves inside wsock. `client` takes a connected stream's read and
write halves. A plain TCP client passes `net.split` of its socket. A `wss://`
client ([RFC 6455 §3](https://www.rfc-editor.org/rfc/rfc6455#section-3)) passes
the halves that `tls.connect` returns. `client` runs
[`websocket.open`](websocket.md#client) for `GET` of its `target` (a Place's
`/hirsel`, or `/place/<key>/hirsel` through a Front) offering hirsel.12 and
the revision-neutral hirsel, with sixteen bytes from host.random for its challenge,
and requires the server to select one of them. A server on another wire revision
selects hirsel and closes 4405, which the session's first read reports. Its `bearer` is a
token the program holds, sent as the
request's `Authorization: Bearer`. `client_sealed` takes a `Secret` instead and has
`tls.send_secret` place it, which is `Network(Denied)` before any byte on halves that
are not TLS under a name the secret covers. A 4xx or 5xx answer is `Http(status)`, a head over
`http1.HEAD_MAX` is `Http(431)`, and any other refused opening is `Http(400)`.
It keeps response read-ahead the same way. It returns `Connected` and a client encoder.

An owner receiving HTTP fragments can call `upgrade_head` with the complete
head to validate the offer, origin and forwarded source. It returns the selected
revision flag, source IP and 101 response, or an HTTP status. `refusal_head`
returns the corresponding response bytes as a string.

`Config.origin` applies to socket upgrades, including `server_with_site`.
An origin refusal sends 403 before 101 and returns `Http(403)` without an
`Upgraded` socket. Native-only listeners can pass `http_origin.native_origin()`.
A `Revision` upgrade passes the same origin and source checks, then writes the 101
and Close 4405 `WireRevision`, releases the stream as a refusal does and returns
`Protocol(4405)` without an `Upgraded` socket.

`server_with_site` serves GET and HEAD on the listener before upgrading.
It passes the path without query or fragment to the site selector and uses the
same path for upgrade routing. It streams regular files with one buffer of at
most 8192 bytes, capped by `Config.max_frame`. HEAD sends the GET headers with
no body. `server_with_site_report` accepts stderr authority for one diagnostic
per asset failure. Runner supplies it through `operate_report`.

Set `Site.dir` to a stable directory grant containing only public files and
`Site.path` to the build directory's relative path under that grant. Each
request resolves its files against that path, so replacing the build directory
changes what the next request serves.

With `Site.sdk: true`, the site also serves `/sdk/<name>/<module>` from that path.
The generated `sdk/<name>/modules.json` allowlist must name the requested module.
Place-specific bindings occupy their own named directories. Sibling Places
import a single copy of the browser runtime from `/sdk/client/`.

`read` drives the pure decoder over the ReadHalf. An idle reader holds no
receive buffer: `refill` returns its input, waits with `host.recv_ready`
([socket operations](../../../docs/spec/net.md#net-1-socket-operation-declarations)), and
only then checks out an 8192-byte loan for one `recv_bounded`. The loan is
charged to the limit current in the calling task, so a
connection pays for a loan only while it holds one; there is no shared buffer
pool. A receive that times out before the deadline is stale readiness: the
loan returns and the reader waits again. A refused loan is `Allocation`.
`settle` trades a loan that still holds unread read-ahead for storage of only
the unread tail, for an owner about to park the reader.
The first incomplete message starts an absolute deadline of `Config.assembly_ms`
milliseconds. The default is 30,000 and the accepted range is 1 through
18,446,744,073,709. Arriving bytes and interleaved controls leave that deadline
fixed. Completion clears it, and any subsequent incomplete message starts its
own deadline. A socket wait uses the earlier of the caller and assembly
deadlines. Assembly expiry returns `Protocol(1001)` before accepting more
bytes. A local reader checks expiry when it regains control from its inbox.
`awaiting_message` is true on a live reader when the input is exhausted at a
message boundary. The reader can refill immediately there. Read-ahead and
incomplete messages go through the decoder first.
`decode_buffered` and `refill` separate parsing from socket waits. Assembly
allocates in the task calling `decode_buffered`. The runner moves the reader to
its shared transport allocation task for this step, refills in the reader
child, and settles there before waiting for read credit, so loans and tails
are charged to the reader child. Moving the resulting message preserves its allocation charge.

`outbound` and `encode` run at the allocating owner. Every encode appends one
frame to a caller-owned `mut out: Bytes` after the Outbound and before the frame
inputs, returns `Result[(), Error]`, and leaves `out` at its entry length on an
Error. The client encoder requests four fresh host.random bytes on every frame,
including controls. Each encode reserves payload+14 bytes before it writes, so a
fresh buffer holds at most round8(max_frame+14) charged bytes. `encode_with` is
the server's encode for a codec value of known exact length:
`websocket.binary_head` writes the header and the codec writes the payload behind
it in the same buffer, so the payload is never copied. `encode_parts` writes
already encoded components through an append callback in the same buffer. A
writer that produces any other length fails closed with 1011. A refused
reservation is Capacity; a caller that wants it as a value calls
`list.try_reserve(mut out, n + 14)` first. `stage` takes ownership of one such
buffer for the sole Writer. Busy returns the offered bytes unchanged. `flush`
commits send prefixes and retains its cursor across TimedOut. Completion clears
the buffer, keeping its capacity, and an owed Pong is encoded into it.
`pong` records an inline control debt, even while a frame is blocked. It drains
after that frame and before accepting new data. Repeated Pings may coalesce to
the latest payload as RFC 6455 5.5.2 permits. The WriteBuffer operations expose
the same machine without sockets for the shared protocol-law harness.

`timers`, `activity`, `closing`, `close_sent`, `due` and `until` keep the owner's
protocol state. until chooses the earliest protocol or caller deadline. Activity
renews idle without changing Hello or Close. due emits an idle Ping, then Close
1001 after another silent interval. closing fixes its first absolute deadline;
further Close events never extend it. The owner gives that deadline to both
children, flushes Close through the writer, then cancels and joins the children
at expiry. A validated peer Close plus a flushed Close completes immediately.
After the reader returns ownership, wsock.finish calls net.finish with the same absolute deadline. It shuts down output and drains raw input before final TCP close, preserving the flushed Close when input remains unread. At deadline, cancellation and joins release any children still holding halves.

`core/programs/wire/echo.hirsel` is the text/binary protocol endpoint on loopback
18089. Its Autobahn configuration uses a 16 MiB frame cap and a 96 MiB reader reservation, bounds its notice channel at one item,
and cancels and joins its reader and close timer. Its client_probe entry is an
independent entropy/handshake/masking fixture against port 18090. The echo's
protocol upgrade releases pending admission immediately; it has no runner Hello.
The runner default remains 256 KiB, including its 1009-above-cap law. The protocol suite uses the explicitly configured 16 MiB cap.

Prior art: ADAPTED Goose coroutines.md:975-1012's parser/I/O separation, replacing
its hypothetical fixed pool with reader-funded buffers. ADAPTED tungstenite
0.29 protocol/mod.rs:668-673's additional Pong, keeping it behind committed
prefixes and ahead of new data. Its unbounded close lifetime becomes one absolute
deadline. Tests use RFC 6455 hand bytes, the shared law walker and independent
Autobahn verdicts.

`read` can return Need when one or more non-final frames completed without a
complete message. The reader records this as activity and continues assembly;
it does not decode or publish an application message. A partial frame alone
never renews idle. Timers use checked absolute timestamp arithmetic; an
unrepresentable deadline raises Overflow rather than silently shortening the
configured duration. The idle_probe fixture uses a 250 ms interval to qualify
fragment activity against real sockets.

The in-process Dialer carries WebSocket bytes on two bounded connections
(RUNNER-SPEC §14.11). `local_client` sends a Dial with a receive client and an
answer client. The Dial carries the session's `credential`, the value an upgrade's
`Authorization` would hold: at most `DIAL_CREDENTIAL_MAX` bytes of a valid field value,
and `local_upgrade` returns it in `Upgraded.credential` as a network upgrade does. It returns Connected on 101, Http(code) on refusal, or Eof if
the inbox closes before an answer. Each put sends at most RECEIVE_LOAN_BYTES.
The receiver applies the configured maximum to the complete WebSocket frame.

Runner's Front owns both connections. Once the Place admits the local session,
`local_upgrade` starts the Wire reader, writer and timers on its exchange.
`admitted_client` starts the client framing on the corresponding admitted transport
and draws a fresh mask for each frame. The source for authentication is loopback. The host acknowledges the dial and
transfers bytes on the common Front stream. Direct `local_server` callers can
also admit a dial on bounded connections.
