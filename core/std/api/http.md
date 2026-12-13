# HTTP

[API overview](../API.md). [Specification](../../../docs/spec/http.md).
[Outbound HTTP/1.1](http_client.md).

`defaults()` sets ceilings of 512 sockets, HTTP connections, first-phase
connections and sockets per source IP. It sets a `http1.HEAD_MAX` (32 KiB) head
bound, an 8 KiB output buffer, 64 fields, a 256 KiB handler budget, 16 refusal workers and a 64-event
supervisor inbox. Upgrades and event streams are disabled.

`Listeners(listeners, source)` serves plain HTTP. `TlsListeners(listeners,
https.terminator(take server), source)` serves HTTPS. `Exchanges(routes,
exchanges, source)` publishes the router's method and path patterns on
`routes` and takes one request stream at a time from the producer. The
producer supplies the expected method and target and a completion callback.

For TCP, TLS and exchanges, set `source` to `None` to charge the transport peer or provide a shared
`SourcePolicy` to classify each parsed head. An error from the policy is the
HTTP refusal status. Set `trusted_pre_head_max` to reserve a shared pool of
pending first heads from peers in the policy's trusted prefixes. The server
counts those sockets against its global limits and moves each reservation to
the resolved IP before dispatch. `serve_ingress` accepts the same
`PromotionConfig` as `serve_with_promotion_context` over any `Ingress` and a
`router.Router[S]`.

`UnixIngress(take listener, take source)` takes one owned `UnixListener` and an
`Arc[SourcePolicy]`. Bind the listener with `host.listen_unix` under the socket's
named grant. The resolver receives `UnixPeer` on each head. TCP, TLS and
exchanges supply `IpPeer(ip)`. Attach a connector's header policy to its
restricted listener. Socket access and forwarded fields are caller policy.
On Unix, `trusted_pre_head_max` applies before attribution regardless of
`prefixes`. With `None`, `conns_max` bounds those heads. Stopping closes the
listener. The caller owns retirement of its socket node under
[NET-13](../../../docs/spec/net.md#net-13-unix-streams).

Pass a `Stderr` grant after `Tasks` at each serving entry. The connection closes after a failed handler. If the final head has yet to start, the client receives an empty 500. Admission refusal before route selection gets an empty 503. The server reports the registered method and pattern, ordered cause kinds and sites, and budget counts on the diagnostic stream after closing the socket.

`Config.lease` is a [`stream.Lease`](stream.md). Set it with
`stream.lease(milliseconds)` or use `stream.DEFAULT_LEASE` (300,000 ms).

`serve(take ingress, clock, tasks, errors, take config, take routes, take state)`
serves HTTP/1.1 and HTTP/1.0 on an `Ingress`, usually `Listeners(take listeners, None)` from `Net`. The supplied
`Tasks` capability owns the acceptors, connection tasks and refusal
workers. The supervisor reserves the refusal workers at startup, admits
each connection at spawn, and keeps its reservation through the last
request and linger. It admits the socket before reading a head and
updates the per-IP count before running a handler when the policy changes the source.

`serve_with_stop` also takes a receiver for one absolute monotonic
deadline. The supervisor commits the stop in the same inbox that commits
idle/active transitions. It closes admission, cancels idle connections and
shortens active exchanges to that deadline. A promoted stream finishes
its current output and closes. An upgraded protocol can read the deadline
from its socket. At the deadline any remaining socket task is cancelled.

`TlsListeners(take listeners, https.terminator(take server), None)` serves HTTP/1.1 over TLS 1.3 in
every form that takes an `Ingress`. Each connection runs the handshake under
its first-head deadline. It chooses the identity by the client's server name.
The ingress requires `refuse_max` to be zero, since a refusal would be plaintext.
Any other value, including the default, gives
`Error(TlsConfiguration("HTTPS requires refuse_max = 0"))`. A socket over a cap
is closed with no response. See [HTTPS identities](https.md).

For HTTPS with per-connection state, pass the ingress to
`serve_connection_ingress`. A CONNECT route there can hold a state that owns a
channel end and still tunnel over TLS. The first argument is
`TlsListeners(take listeners, https.terminator(take server), None)`, and the rest are the same as for
any other ingress.

`serve_with_factory` uses the same supervisor and creates a sendable state
value for each admitted connection. The supervisor calls the factory within
`state_bytes`. Live state allocations stay charged there until they drop.
If the factory exhausts `state_bytes` or fails, only that socket is refused: it
gets the 503 from a free refusal slot or is closed, and other connections keep
being served. Effects the factory performed before failing are not undone.
`serve` and `serve_with_stop` share one state allocation.

Choosing handler state: every handler gets a read-only view of the state.
Read-only state (configuration, a lookup table, a template set) is a
`shareable + send` value passed to `serve`. Handlers on every connection
read it in place, and it needs no owning task and no channel. Only state
that changes needs an owning task. A `Sender` to that task is a resource
and is not `shareable`, so pass such state through `serve_with_factory`:
the factory gives each connection `channel.sender(calls)` and shares the
read-only part with `arc.share(table)`. `serve_connection_ingress` does the same over
an `Ingress`, and a `serve_planned` server keeps the sender in its per-connection `C`.

`serve_planned_traced` lets the connection context open a trace when the complete
request head arrives. Its socket owner calls the trace's finish function once
with the request outcome and payload counts. A route may use `request_binding`
to record the outcome of an authorization binding it already performed.

```hirsel
type Pages: shareable + send { titles: Map[String, String] }

fn title(req: std.http.Request, scratch: Region, mut out: std.http.Responder, pages: Pages) ->
    Result[std.http.Outcome, std.http.HandlerError] {
    let Some(name) = std.http.capture(req, "name") else {
        return std.http.empty_reply(404, false)
    }
    match map.get(pages.titles, name) {
        Some(found) => Ok(Reply(std.http.response(200, std.http.copy_bytes(string.as_bytes(
            found)), false)?)),
        None => std.http.empty_reply(404, false),
    }
}
```

`serve_with_connection_plan` calls `request_done` after handling and writing a
request. The supervisor keeps a private retirement value for each admitted
connection. After the owner ends, the supervisor checks that value and, if
retirement is pending, runs it in a task that keeps the connection slot.
`serve_with_stream_factory` accepts the same connection lifecycle callbacks
alongside its stream factory.

`serve_with_promotion_context(take listeners, clock, tasks, errors, take config, take routes, promotion, take stop)`
accepts a `PromotionConfig` with named fields. Supply `make_state`, `make_stream`
and `drive`. Set `lifecycle` to `promotion_defaults(state_bytes)` for zero
stream-context bytes and idle lifecycle hooks. Set an unused `retired` or
`make_session` callback to `None`.

`serve_planned` takes a `Latest[P]` and a `PlanServing[P, S, C, Q, U]`. Each complete
request head reads the current plan. The `routes` and `state` functions share its router
and handler state. The stream and contextual upgrade factories receive the same plan.
Keep the publishing handle to call `latest.publish`. An idle keep-alive connection
uses the next publication for its next head. Listener configuration, source resolution
and pre-head reservations belong to the ingress. Size its supervisor with
`planned_supervisor_bytes`, passing the same `connection_bytes`. The publisher funds
the root and all live generations.

A planned handler gets a `PlannedState[S, C]`: `shared` is the head's `Arc[S]` from the
plan, and `connection` is the connection's own `C: send`. The supervisor calls
`make_connection` once per admitted connection, within `connection_bytes`, so `C` can
hold a `channel.sender` to an owning task, a lease slot or any other resource.
`C` stays with the connection across heads and plan publications; between heads the
connection holds only `C`, never a plan. `request_done: Option[fn(C, RequestEnd) waits]`,
when set, runs once per head, after its reply is written or abandoned and after the head
has dropped its plan and router, and sees the connection's `C`, so it can release what
the handler parked there. A hook that waits never holds a replaced generation. `C` lives
as long as the socket: when a head becomes a stream or an upgrade, `request_done` sees
`Transferred` before the promoted owner takes `C` and the head's plan, which it holds
until it ends. `make_stream` and `make_session` borrow that `C` mutably, beside the plan,
before the owner starts. `retire_connection: Option[fn(take C) waits]`, when set, takes
`C` once the connection and any promoted owner have ended, however they end: return,
trap, or cancel at the stop deadline. It runs in the supervisor's retirement task under
the same deadline and budget as other connection retirement, and the HTTP or promoted
slot stays held until it returns. `connection_bytes` covers three `C`s: the connection's
two guards and its one-slot channel home to the supervisor. Use `C = ()`,
`connection_bytes: 0`, `make_connection: fn() {}`, `request_done: None` and
`retire_connection: None` when a plan's shared state is enough.

A planned server can supply a `body_policy` with a step allowance and a
non-waiting `decide(plan, head)` function. After lookup, the function borrows the
captured plan and selected entry. The head supplies the method, effective authority,
canonical origin target and validated framing. Return `KeepCap` to accept the
registered limit, `LowerCap(n)` to use the smaller limit, or `RefuseBody` to send
413 and close. A step or allocation refusal closes with 503. Temporary allocations
use the remaining handler byte budget. Admission checks a known length before
dispatch or Continue and applies the same cap to streaming reads. With
`body_policy: None`, the entry's static limit applies.

Build `routes` with [router](router.md). A raw handler receives an anchored
`Request`, a scratch `Region`, a mutable `Responder` and a read-only
view of shared state. The region's allocations
count against `handler_bytes` and the region closes when the handler exits.
Copy data into owned values to keep it in a reply. The handler returns
`Reply(Response)`, `Stream(Spec)`, `Upgrade(Spec)` or an error.
Streams and upgrades transfer the socket to a task admitted by the
supervisor. [Streams](stream.md) · [Upgrade](upgrade.md)
`websocket_upgrade(request, origin, subprotocol, reserve, take session)` adapts an
already routed RFC 6455 opening request to that handover. Pass `Context(key)`
for a supervisor-supplied session or `upgrade.encoded(request, argument, run)?`
for a route-supplied codec argument. It checks the method, version, key, and upgrade tokens, plus the
client's offer when the route requires a subprotocol. It checks `origin`
before granting the handover and returns 403 for a refused Origin. It returns a refusal as
an ordinary reply (426 carries `Sec-WebSocket-Version: 13`) or adds the accept
field and any selected subprotocol to the upgrade spec. The promoted task still calls `upgrade.start`; read-ahead bytes
remain its first frame input.
On a CONNECT route, `connect_target(request)` returns the target's host and
port as a `ConnectTarget`, and `tunnel_offer(request)` admits only CONNECT.
Accept with `upgrade.tunnel` or refuse with a non-2xx reply.
The connection parses and routes one request at a time. A worker runs the selected handler. The connection services its body reads and owns the final write.

Build `OriginPolicy` with `origin_policy(take origins, require_origin)`.
`InvalidOrigin(index)` reports a malformed allowlist entry. `native_origin()`
permits a missing Origin and refuses every supplied Origin.

When sizing a server with `supervisor_bytes`, `upgrade_retained` is the maximum
previously funded connection or handler storage that one contextual session
can keep after the connection ends. Use zero for encoded targets or a sender
to a world channel already funded by the application. The estimate includes
new session-factory allocations separately under `state_max`.

`method`, `target`, `path`, `query` and `field` borrow request bytes.
`request_framing` is the body framing the connection validated before dispatch.
`origin_target` copies the target in origin form, path and query as routing read them;
an absolute-form target loses its scheme and authority, and CONNECT gives `None`.
`segments` borrows the decoded path segments. `capture` borrows a named
single segment. `capture_tail` borrows a named final capture as a slice of
decoded segments. `copy_bytes` makes an owned
copy charged to the current request. `handler_deadline` gives the absolute
monotonic deadline used by the dispatcher. `relay_deadline` gives the absolute
relay lifetime: the stream lease from head completion, capped by a drain stop.

`query_param(request, mut out, name)` looks up a decoded name, appends its
UTF-8 value to `out` and returns `Ok(true)`. An absent name gives `Ok(false)`.
A bare name or `name=` appends nothing. An error leaves `out` at its entry
length. It splits pairs before decoding, decodes `+` as a space and keeps `;` literal,
and returns `Repeated` for a second occurrence of the decoded name. It
reports malformed escapes and invalid decoded text as `Escape` and `Utf8`.
Values of unrelated parameters are skipped.

`header_at(request, index)` borrows the actual header name and value at a
zero-based index in receipt order. Repeated fields retain their own positions.

```
pub fn http.transport_peer(r: Request) -> TransportPeer
pub fn http.source_ip(r: Request) -> Option[Ip]
pub fn http.relay_fields(r: Request, mut out: List[(Bytes, Bytes)])
```

`relay_upload(mut body, take upstream, tasks, take block, response_max)` forwards the
admitted request body to a started HTTP/1 connection. Supply a buffer with nonzero
capacity. A final upstream head stops the upload even while a client read or upstream
write is blocked. The returned connection owns that head and its response body.
An unfinished request ends reuse. Errors identify the incoming body, upstream
exchange or resource reservation that failed.

`transport_peer` returns the immediate `IpPeer(ip)` or `UnixPeer`, regardless
of source attribution. For each request head, ingress alone sets `source_ip`
to the address charged for admission: the configured source policy's result,
or the immediate IP peer without a policy. IPv4-mapped addresses are reported
as IPv4. If ingress has no IP to attribute, it returns `None`. Handlers can read
this value but cannot set it; without a policy, forwarding headers do not affect it.

`relay_fields` appends end-to-end request fields in receipt order and preserves repetitions. It removes hop-by-hop fields,
names nominated by any `Connection` field and fields owned by the upstream
request writer, including `Host`, `Content-Length` and `Expect`.

`bearer_token(request)` borrows the RFC 6750 token. It returns `Ok(None)`
for an absent Authorization field and `Error(())` for a duplicate, another
scheme or invalid credentials. Scheme matching is ASCII case-insensitive.
`origin_matches(request, expected)` requires exactly one Origin field whose
value equals the serialized origin byte for byte.

`read_body(mut body, mut out)` appends all remaining decoded bytes through EOF
and honors the selected route’s `body_max`. An error leaves `out` at its entry
length. Its allocations count toward
`handler_bytes`. It preserves framing errors and the first-read 100 response.

`inline_body` borrows a short fixed-length body already in the read buffer.
`read(mut body, mut buffer)` copies decoded body bytes, including buffered
bytes, into the buffer's spare capacity and returns zero at EOF. Borrowing the
inline body leaves the read position unchanged. The first read of a pending
`Expect: 100-continue` sends 100 before receiving more body data. The
connection remembers body framing errors even when the handler catches them.

For chunked requests, reserve a `TrailerCapture` with `capture_trailers(names,
limits)` and transfer it using `watch_trailers(mut body, take capture)` before
reading. Read with spare capacity until zero, then call `take_trailers(mut body)`
once. `trailer_at` borrows a lowercase name and trimmed value in wire order.
Unrequested fields are validated but not retained, and incomplete captures are
never returned. See the [terminal field rules](../../../docs/spec/http1-trailers.md).

`response_trailered(status, plan, produce)` is a chunked reply whose terminal
fields are declared with `trailer_plan(names, limits)`. The handler's producer
flushes payload as usual and appends terminal fields with `terminal(mut sink,
name, value)`. It may compute them after the last successful flush. A refused
append poisons the block. Suppression, HTTP/1.0, or a missing positive `TE:
trailers` offer refuses the response before the proposed head is written.

The writer owns one fixed buffer and advances through an output unit by the
number of bytes the socket accepted. Write failures and expired deadlines
close the connection. After the handler returns, the connection skips any
unread inline bytes already in the buffer. It drains other unread body bytes
under the request's drain budget and deadline before parsing the next head.
A response without a body still sends a complete head. The connection assembles
the head before its first send. If the head exceeds the buffer, the connection
can send a bounded error without sending part of the original head.

`response(status, take body, close)` builds a final response for status 200
through 599, and `response_status(response)` returns its status code. `response_shared(status, take body, close)` sends a whole
`Arc[Bytes]`. `response_slice(status, take body, close)` sends a fixed-length
`stream.Slice` directly from its `Shared[Bytes]` backing. Use
`stream.slice(take backing, offset, length)` to select a range and set
`Content-Range` on a 206 response with `header`. For statuses that permit a
body, `Content-Length` is the number of selected bytes. A `HEAD` response
keeps that length and omits the body. An empty slice has length zero.
[Stream slices](stream.md).

`response_measured(status, length, take write)` sends `length` bytes that the
`BodyWriter` produces through the connection's output buffer.
`response_unmeasured(status, take write)` does the same for a body whose length is
not known before it is written: HTTP/1.1 gets `Transfer-Encoding: chunked`, one
chunk per non-empty flush, and keeps the connection. HTTP/1.0 cannot carry
chunked, so the reply has no framing field and the connection closes after the
body (RFC 9112 §6.3, §7.1). A writer that returns false leaves the body without
its last chunk, and the connection closes. A `HEAD` reply sends the same framing
fields and no body.

`response_relayed(status, take upstream, idle_ms)` makes a reply whose body is the
rest of an upstream `http_client.Connection` response
([HTTP-10](../../../docs/spec/http.md)). It needs a fresh response head and a nonzero
`idle_ms`; otherwise it refuses with `InvalidRelay` and drops the connection. The
length is upstream's: its Content-Length, unmeasured for a chunked or close-delimited
body, and on a `HEAD` exchange the length the head advertised. Set fields with
`header` and return it as `Reply`. Each upstream read waits at most `idle_ms`, each
delivered byte renews `write_ms`, and the relay lifetime `relay_deadline(req)` caps
both. Only upstream's clean end completes the body; any other end closes the
connection without the last chunk or the declared length. The upstream connection
closes when the body ends and is never reused.
`limit_relay(mut response, until)` lowers a relayed reply's lifetime to `until` and
refuses any other reply with `InvalidRelay`.

`response_typed(status, format, value)` sends
`application/json` using a prepared [JSON format](json.md). It encodes the
value once and measures the exact length before the connection streams the
JSON through its output buffer. `header(mut response, take name, take value)` appends a field
after checking HTTP field syntax. It refuses Content-Length, Transfer-Encoding
Connection, Idempotent-Outcome, Hirsel-Budget and Hirsel-Refused case-insensitively with
`HeaderReserved`. Invalid status and field syntax return `StatusInvalid` and
`HeaderInvalid` respectively. Tagged runner routes use `mark_committed` to
report a committed reply and `mark_refused` to echo the request's
Idempotency-Key with a terminal refusal kind.
While encoding the response head, HTTP returns `DateInvalid` at the Date
field when the clock falls outside `std.time.from_unix_ms`. The refusal
occurs before the writer appends any part of that field.

`empty_reply(status, close)` returns an empty final response wrapped as a handler
outcome, with the same status validation and connection-close policy.

`send_credit(take sender)` wraps one Front admission credit. The Front owns a
dedicated bounded return channel and clones only its `Sender` for each grant.
`hold_send_credit(mut response, take credit)` attaches the credit to an
ordinary response; a duplicate attachment refuses and hands the credit back, so
both grants stay owned. The response carries the credit until its last wire
owner settles: a completed write, a peer disconnect or a refused promotion. The
finalizer drops it with a non-waiting send into the class channel, whose
capacity covers every outstanding credit, so it never blocks. Credits are
separate from `ReadPermit`.

The framing selector adapts Go's `net/http/transfer.go` and
`internal/chunked.go`. [HTTP-4](../../../docs/spec/http.md) defines Hirsel's
duplicate refusal and extension grammar.
`framing(bytes, head, body_max)` reads the parsed field offsets once and returns
`Empty`, `ContentLength(n)` or `Chunked`. It rejects TE+CL, repeated or listed
lengths, invalid decimal lengths, HTTP/1.0 TE and invalid transfer-coding
lists with a `BodyError { status, close: true }`. It reads transfer codings in
field order. A non-final `chunked` gives 400 and close (RFC 9112 §6.3), as
do empty or malformed coding fields and parameters on `chunked`. A valid
unknown coding gives 501 and close when no earlier framing error applies
(§6.1). A single `chunked` selects chunked framing. A valid length above the
body cap gives 413 and close. The selector allocates nothing and performs no I/O.

`decoder(frame, head, body_max, head_max)` starts fixed storage after successful framing.
`decode(mut decoder, input)` consumes a fresh input fragment and returns one
`Data(Span)` into it, `More`, `Done` or `Failed(BodyError)`. `decoder.used` is the
consumed prefix of that call's input, including framing bytes. Pass the
unconsumed suffix to the next call. A `Data` result can leave framing bytes for
the next call. `More` consumes the input and needs more bytes; `Done` preserves
the pipelined tail. `body_eof(mut decoder)` refuses an incomplete body.

Chunk control octets consume `ChunkWork.credit`. Each decoded payload byte
earns `per_payload_byte` more credit, with saturating arithmetic. This covers
size lines, extensions, delimiters and trailers across every input fragment.
`DEFAULT_CHUNK_WORK` grants 32768 initial control octets and five per decoded
byte, enough for ordinary one-byte chunks. A route can set
`RouteAdmission.chunk_work`. Exhaustion returns 413 and closes the exchange.

`body_payload(decoder)` reports the current consecutive payload window.
It gives `None` when framing or completion needs `decode`, and `Some(0)`
when a close-delimited body has reached its limit and requires EOF.
`advance_body_payload(mut decoder, n)` accounts for payload delivered
directly into output. Call it only with a byte count within that window.

Chunk lines include CRLF in their 1024-byte bound. Chunk extensions follow RFC
9112 section 7.1.1's token and quoted-string syntax, then are discarded. Trailer
fields follow strict head-field syntax with CRLF and share the original head's
`head_max` and field-count ceilings (configured on the server, `http1.HEAD_MAX`
and 64 on the client). Syntax or forbidden fields give 400; excess trailers give
431. A failure remains sticky across further reads and EOF, so a handler
catching it cannot restore reuse. The decoder does not retain the initial head
or any unrequested value. Decoding, including into an attached prepaid capture,
allocates nothing and performs no I/O.

## Multipart form data

Call `std.http.multipart` with the request's Content-Type value and
`MultipartLimits`. Pass each decoded body block to `multipart_feed`.
For a streamed HTTP body, feed the bytes returned by `http.read`.
Call `multipart_finish` at EOF. It requires the closing delimiter, with
optional CRLF at EOF.

The boundary is case-sensitive, may be quoted and must satisfy RFC 2046
section 5.1.1. The parser discards preamble and epilogue. Each part needs
one `Content-Disposition: form-data` header with a `name` parameter.
The callback borrows ordered header fields, the name, an optional filename
and a binary body slice. Names and filenames retain their bytes after
quoted-pair decoding. The slice belongs to the parser until the callback
returns. The parser keeps the current part and any pending delimiter bytes.
It leaves content and transfer encodings for the caller.

`MultipartLimits.total` includes all decoded body bytes, even preamble,
delimiters and epilogue. `headers` counts each part's raw header block
including its terminating empty line. `part` counts each part's payload
bytes. Missing, oversized and malformed boundaries, a missing final
boundary, malformed headers and the three limit overflows have typed
errors. Each feed checks its total byte contribution before passing bytes
to callbacks. An error is sticky. Parts delivered before an error have
already been observed by the caller.

## Application sites

[Site constructors](../http-app.hirsel) borrow a host and a Place.
`site` describes the fallback and `site_path` describes a path prefix.
Pass the result to `publish` to claim the route in an [App](app.md).
Use `private_path` to deny public access under a prefix. A public path
cannot reopen a private prefix. DNS names are case insensitive. One name
can serve several disjoint HTTP paths and cannot also serve [TURN](turn.md).
