# HTTP/1.1 client

[API overview](../API.md). [Operations and contracts](../http_client.hirsel).

`Request(method, target, headers, body)` describes one origin request. The
target is an origin-form path and optional query, or `*` for OPTIONS.
Each `Header(name, value)` has a token name. Use `Public(bytes)` for an
ordinary field and `Protected(prefix, credential)` for a field ending in a
`Secret`. For example, the public prefix for bearer authorization is
`string.as_bytes("Bearer ")`. The credential's source must supply bytes
suitable for an HTTP field value. The connection writes Host from its
explicit authority, including a port when supplied. The body mode is
`Fixed(length)`, `Chunked`, `ChunkedTrailers(plan)` or `Segments(list)`, a whole body given with the
request. A `Segment` is `Plain(bytes)` or `Sealed(credential, coding)`, whose
`Secret` the runtime writes `Raw` or `Form`-urlencoded. An OAuth refresh body is
`Segments([Plain("grant_type=refresh_token&refresh_token="), Sealed(token, Form)])`
with a `Content-Type: application/x-www-form-urlencoded` field
([client request bodies](../../../docs/spec/http.md#http-17-client-request-bodies)). The writer owns the
framing fields and refuses caller-supplied Host, Content-Length,
Transfer-Encoding, Trailer, Expect and Upgrade. A protected Connection field
ends reuse because the client cannot tell whether it asks the peer to close.

`idempotency_key(mut headers, key)` adds a quoted hexadecimal `Idempotency-Key`
field for binary keys. It refuses an empty key or a duplicate field.

`dial(net, address, authority, clock, request, deadline_ns)` connects to a
numeric `Addr` under the caller's Net grant and writes the first request
head. `attach` takes an already connected socket and writes the same head.
`https(net, address, authority, name, trust, clock, request, deadline_ns)`
also verifies the TLS peer for `name` under the supplied `trust` policy and
offers HTTP/1.1 through ALPN. The address, Host authority and TLS verification
name are explicit. Both transports return the same `Connection`.
`open(net, address, authority, clock, deadline_ns)`,
`open_tls(net, address, authority, name, trust, clock, deadline_ns)` and
`open_presenting(net, address, authority, name, trust, chain, key, clock, deadline_ns)`
return an idle connection before sending a request. `open_presenting` is `open_tls`
that presents `chain` and proves `key` (`tls.connect_presenting`).
`start(mut connection, request, deadline_ns)` writes another request on a
reusable connection. `start_continue` writes the same head with
`Expect: 100-continue` for a `Fixed(n)` body with n > 0 or a chunked one, and
refuses any other body with `InvalidRequest`. `await_continue(mut connection,
wait_ns)` then waits up to `wait_ns`, inside the connection's deadline, and
returns `Continued` after a 100, `FinalHead` when a final head comes first, its
body readable as after `finish_request` and the connection closed at its end,
or `Unanswered` when the wait runs out. After `Continued` or `Unanswered` the
body goes as usual. `write(mut connection, bytes)` sends a body fragment.
`write_segments(mut connection, segments)` sends one chunk of a `Chunked`
upload made of segments; a chunk with no plain byte is `InvalidRequest`,
and so is `write_segments` on a `Fixed` upload. A `Segments` body is sent by
`start`, so `write` on it is `State`.
`finish_request(mut connection, body_max)` completes the upload and reads
the final response head. A fixed-length upload must send exactly its
declared length. A chunked upload sends one chunk per nonempty write and
ends with a zero chunk and no fields. For `ChunkedTrailers(plan)`,
`finish_request_trailers(mut connection, fields, body_max)` instead writes the
validated terminal block, followed by the same final-head read. This mode
refuses protected head fields and sealed chunks. If a terminal field is invalid
after the head was sent, the connection closes without a zero chunk. The duplex
relay does not upload declared trailers.

Set `accept_trailers(mut connection, true)` while idle to offer the peer
`TE: trailers` and `Connection: TE` on the next request. In this mode raw `TE`
and `Connection` fields are refused. After the final response head, attach a
prepaid `http.capture_trailers` with `watch_trailers` before the first body
read. After zero, `take_trailers` returns the owned fields once, with no I/O.
The transport-free equivalents are `reader_watch_trailers` and
`reader_take_trailers`, where `End` is the EOF boundary. Neither enabling `TE`
nor reading a declaration automatically captures fields. See
[HTTP/1.1 terminal fields](../../../docs/spec/http1-trailers.md).

`duplex(take connection, tasks, take source, pull, take block, body_max, pull_bytes, timing)`
receives the final head while forwarding a fixed or chunked upload. Each call to
`pull` fills the empty block and returns its decoded byte count, with zero at EOF.
`pull_bytes` bounds extra allocations in the source task. Both directions use the
earlier of the connection deadline and `UploadTiming.deadline`. `UploadTiming.write_ms`
bounds a blocked upstream write and renews after each successful send. A wait for
source data consumes only the absolute deadline. An early final returns a fresh response and retires the
upstream connection after its body. The exchange is never replayed.

`head(connection)` borrows the current `ResponseHead`. Its status, HTTP
minor version, reason and ordered fields remain available during body reads.
`advertised_length(head)` returns the validated Content-Length as an `Option[u64]`,
including on HEAD and 304 responses. An absent field gives `None`.
Field names and values retain their wire spelling. The parser skips interim
1xx responses and refuses protocol switching. HEAD, 204 and 304 have no
body. Other responses use Content-Length, chunked coding, or a clean EOF
from the transport.
The client refuses other transfer codings.

`read(mut connection, mut into)` appends up to the supplied buffer's spare
capacity and returns the number of bytes appended. Zero means body EOF.
A buffer with no spare capacity, such as a fresh `list.new()`, returns
`NoSpace` without reading; reserve room first with `list.with_capacity`.
After `NoSpace`, supply another buffer or clear the current one to resume.
Pass a buffer with spare capacity on the call that checks for EOF.
`body_max` bounds the total decoded bytes, including for close-delimited
bodies. The connection copies payload already buffered during the head read
once. It receives subsequent payload directly into the caller's buffer,
limited by the current payload span and spare capacity. Body reads allocate
no storage. A connection starts with 8192 bytes of wire storage and grows it
on demand while reading a head, up to `http1.HEAD_MAX` (32768). Its final-head
storage holds up to that same limit, with up to 64 fields. It consumes chunk extensions and
validates trailers without returning them as body data. Read to EOF before starting
another request. The client keeps bytes read ahead for the next exchange and
reports whether `reusable(connection)` permits it. Close-delimited bodies
and `Connection: close` end reuse.

The absolute monotonic deadline covers connect, the TLS handshake, upload,
the response head
and every body read. The owning task can be cancelled with `task.cancel`.
`close(take connection)` releases both socket halves and may abandon a
partial request or response. Errors distinguish invalid requests, connection
state, insufficient output space, connect, write, read,
malformed head, protocol switching, body framing, size limits, deadline and
cancellation. A refused allocation raises `Capacity`. A wire or deadline
failure makes the connection unusable. Writes can have committed a prefix on failure.
`request_started(connection)` reports whether the last `start` committed
any request bytes. It also reports true if a send carrying a Secret, in a
protected header or a protected body segment, failed: the client cannot
distinguish zero from a partly committed send.

The transport-free `Reader` accepts bounded fragments with `feed` and an
EOF signal with `end_input`. `parse_head` reports when a final head is
available. `read_buffered` reports `NeedInput`, `Data(n)` or `End` and
preserves the next message's bytes. The connection-level operations above leave DNS,
redirects, decoding and pooling to callers. [Fetch](#fetch) below adds them in one
call. Cookies stay with callers.

The writer sends a request with protected fields or protected body segments
as one [`tls.send_secret`](tls.md) message, so the runtime writes the
`Content-Length` or chunk size that counts the secrets. Every secret must cover
the stream's name before any byte is sent; otherwise, and on plain TCP, the
request gives `Write(Denied)` with nothing sent. `encode_request` writes public
heads into a caller-supplied buffer and also refuses protected fields and
segments; for an all-plain `Segments` body it writes the head and the caller
sends the body. The 8192-byte head buffer holds the public bytes of the head
and of a body that holds a secret. Secret bytes go directly to the TLS provider.

`render_request` writes the method, target and supplied fields to a
caller-supplied byte buffer. `render_error` writes the HTTP error category
followed by the same request description. Both write `[secret]` in place
of credential bytes.

For an event-stream response, feed the decoded body bytes to the
[server-sent events decoder](sse.md).

To relay a response from a server handler, read its head, then pass the
connection to [`http.response_relayed`](http.md) and add the fields to send with
`http.header`. `fresh_response(connection)`
is true while the head has been read and no body byte has.
`relay_fields(connection, mut out)` appends the head's end-to-end fields in order,
dropping RFC 9110 §7.6.1's hop-by-hop fields, every field `Connection` names,
`Content-Length`, `Date`, and any field the server writer would refuse.
`gateway_status(error)` is the status a gateway answers for an upstream
failure before its head: 504 for `Deadline`, 414 for `TargetTooLarge`, 431 for
`FieldsTooLarge`, otherwise 502.

To relay a server request, `relay_request(request, headers)` builds the upstream
`Request` from the target in origin form (`http.origin_target`) and the body framing the
connection validated (`http.request_framing`). `preflight(authority,
request, expect)` encodes the exact head the client would send, generated `Host`,
`Expect`, `Content-Length` and `Transfer-Encoding` fields included, and returns its byte
length. A request line longer than the 8192-byte head buffer gives `TargetTooLarge`; a
head whose fields do not fit, or more than 62 supplied fields (61 with `Expect`), gives `FieldsTooLarge`.
Both come before any dial, so a gateway refuses an unrepresentable head with no upstream
exchange.

## Fetch

The normative rules are in
[client fetch, redirects, decoding, and reuse](../../../docs/spec/http.md#http-18-client-fetch-redirects-decoding-and-reuse).

`fetch` sends one request to an `http` or `https` URL. It takes a connection from a pool,
follows redirects, decodes a gzip, deflate or zstd body, and returns the final response.
`upload` sends a request whose body the caller streams over the same pool. Both are built
from the connection operations above, which stay the tool for `Upgrade` and anything else
they do not do.

```
pub type Redirects: key + send = Follow(u8) | Return
pub type Limits: send {
    redirects: Redirects,
    body_max: u64,            // decoded body bytes
    max_window: u64,          // zstd window a response may demand
    conns_max: u16,           // connections dialing, leased or idle, over all origins
    waiters_max: u16,         // fetches that may wait for a connection
    idle_ns: u64,             // how long an idle connection may be reused
    decode: bool,             // offer and remove gzip, deflate and zstd
    continue_ns: u64          // how long upload_continue waits for 100 (Continue)
}
pub fn limits(body_max: u64) -> Limits
pub opaque type Pool
pub type PoolError = Settings(LimitError) | Budget(Capacity) | PoolSize | Identity(u64)
pub fn pool(n: Net, c: Clock, tasks: Tasks, take trust: Trust, cfg: Limits) -> Result[Pool, PoolError]
pub type Identity { names: String, chain: List[Bytes], key: Secret }
pub fn pool_presenting(n: Net, c: Clock, tasks: Tasks, take trust: Trust, take identities: List[Identity], cfg: Limits) -> Result[Pool, PoolError]
pub opaque type Client: send
pub fn handle(p: Pool) -> Client noalloc
pub fn share(cl: Client) -> Client noalloc
pub opaque type Endpoint: send
pub fn endpoint(cl: Client, base_url: String) -> Result[Endpoint, FetchError]
pub type Fetch: send { method: String, url: String, headers: List[Header], body: List[Segment] }
pub type Call: send { method: String, target: String, headers: List[Header], body: List[Segment] }
pub type ContentCoding: key + send = Gzip | Deflate | Zstd
pub type CodingError: send = Unsupported | Flate(flate.FlateError) | Zstd(zstd.ZstdError)
pub type FetchError: send = Http(Error) | Uncertain(Error) | Url(uri.Error) | Scheme | UserInfo | Resolve(NetError) | NoAddress | Location | TooManyRedirects | CrossOriginSecret | CrossOrigin | Coding(CodingError) | Busy | Gone
pub opaque type Response: send
pub fn fetch(cl: Client, req: Fetch, deadline_ns: u64) -> Result[Response, FetchError] waits
pub fn call(e: Endpoint, req: Call, deadline_ns: u64) -> Result[Response, FetchError] waits
pub fn fetch_all(cl: Client, mut out: Bytes, req: Fetch, deadline_ns: u64) -> Result[ResponseHead, FetchError] waits
pub fn get(cl: Client, mut out: Bytes, url: String, deadline_ns: u64) -> Result[u16, FetchError] waits
pub fn fetch_head(r: Response) -> View[ResponseHead] in r
pub fn fetch_url(r: Response) -> View[String] in r
pub fn fetch_coding(r: Response) -> Option[ContentCoding]
pub fn fetch_read(mut r: Response, mut into: Bytes) -> Result[u64, FetchError] waits
pub opaque type Upload: send
pub fn upload(cl: Client, method: String, url: String, headers: List[Header], length: Option[u64], deadline_ns: u64) -> Result[Upload, FetchError] waits
pub type Expected: send = Proceed(Upload) | Answered(Response)
pub fn upload_continue(cl: Client, method: String, url: String, headers: List[Header], length: Option[u64], deadline_ns: u64) -> Result[Expected, FetchError] waits
pub fn upload_write(mut u: Upload, data: Bytes) -> Result[(), FetchError] waits
pub fn upload_finish(take u: Upload) -> Result[Response, FetchError] waits
```

```hirsel
let p = result.unwrap(std.http_client.pool(n, c, tasks, System, std.http_client.limits(1 << 20)))
let cl = std.http_client.handle(p)
let mut headers: List[std.http_client.Header] = list.new()
list.push(mut headers, std.http_client.Header(name: "Authorization", value: Protected(string.into_bytes("Bearer "), secret.share(token))))
let req = std.http_client.Fetch(method: "GET", url: "https://api.example.com/v1/items", headers: take headers, body: list.new())
let mut r = std.http_client.fetch(cl, req, host.mono_ns(c) + 10_000_000_000)?
let mut buf: Bytes = list.with_capacity(65536)
while std.http_client.fetch_read(mut r, mut buf)? != 0 {
    let capacity = list.capacity(buf)
    if list.len(buf) == capacity { list.reserve(mut buf, capacity) }
}
```

A server creates a `Pool` and gets its first `Client` with `handle`. A
`serve_with_factory` callback can borrow that client and call `share` to return a
client for each connection's handler state. All handles use the same connections,
waiter queue and limits. The pool owns `Net` and `Trust`.

`pool_presenting` is `pool` with a table of client identities. Each `Identity` names
comma-separated TLS-3 patterns (`api.example.com`, `*.example.com`, an IP literal), a
leaf-first chain and its key. Construction narrows each key to
`mtls_client_id(<names>)` and drops the caller's holder; `Identity(i)` is the first entry
whose narrowing is refused or which repeats an earlier entry's pattern. Every `https` hop,
redirects included, presents the entry with the most specific pattern covering its host
(exact, then the longest wildcard), or nothing when none covers it. An idle connection is
reused only by a hop that selects the same entry. A server that asks for no certificate
gives `Http(Connect(Tls(Unrequested)))`; one that refuses the certificate gives
`Uncertain(Receive(Tls(Protocol(d))))` at the first receive. See [client
identity](../../../docs/spec/http.md#http-18-client-fetch-redirects-decoding-and-reuse).

`get(cl, mut out, url, deadline_ns)` and `fetch_all(cl, mut out, req, deadline_ns)`
append the whole decoded body to `out`, growing it up to `body_max` bytes, and return
the status or the head.

**Endpoint.** `endpoint(cl, base_url)` checks an origin-only URL (`https://api.example.com`
or the same with a path of `/`, and no query or fragment) once. `call(e, req, deadline_ns)`
then sends `req.target`, which must begin with `/`, to that origin without parsing a URL.
An `Endpoint` can reach that origin and no other: a redirect elsewhere ends the call with
`CrossOrigin` before anything is sent there. Hand a handler an `Endpoint` when it should
reach one service.

**Limits.** `limits(body_max)` gives the derived defaults and the caller's body bound,
which has no universal value:

| Field | Default | Derivation |
|---|---|---|
| `redirects` | `Follow(10)` | Go (`stopped after 10 redirects`), reqwest (`Policy::limited(10)`) and Python (`max_redirections = 10`) all stop at 10. RFC 9110 §15.4 asks only that a client detect loops, and 10 is the common bound. |
| `max_window` | 8,388,608 (2^23) | RFC 9659 §3: for the zstd content coding, decoders MUST support windows up to 8 MB and encoders MUST NOT exceed it. 2^23 covers 8 MB under either reading, so no conforming response is refused. |
| `conns_max` | 100 | Go's `DefaultTransport.MaxIdleConns`. Here it bounds every connection, not only idle ones, so the pool's reservation has a fixed size. |
| `waiters_max` | 256 | Bounds the waiter table that the reservation pays for. A fetch that finds it full gets `Busy` at once instead of a wait with no bound. |
| `idle_ns` | 90 s | Go's `IdleConnTimeout` and reqwest's `pool_idle_timeout`. |
| `decode` | `true` | |
| `continue_ns` | 1 s | Go's `Transport.ExpectContinueTimeout` in `DefaultTransport` and curl's `CURLOPT_EXPECT_100_TIMEOUT_MS`. RFC 9110 §10.1.1 sets no wait, and a server that ignores the expectation costs the upload this long. |

**Requests.** `url` is an absolute RFC 3986 URI ([uri](uri.md)) with scheme `http` or
`https` (`Scheme` otherwise) and no userinfo (`UserInfo`). Its host is at most 255 bytes.
Credentials go in `Protected` headers, never in a URL that a redirect, a render or a log
could copy. The fragment is not sent. The target is the path (`/` when empty) and the
query. `body` is the whole body as segments
([client request bodies](../../../docs/spec/http.md#http-17-client-request-bodies)), so `fetch` can
send it again on a 307 or 308 redirect or a retry. An empty body sends no body for GET,
HEAD, DELETE, OPTIONS and TRACE, and `Content-Length: 0` for any other method
(RFC 9110 §8.6). The header rules are `start`'s.

**Reading.** `fetch` returns once the final response head is read. `fetch_head` borrows it,
with the wire's fields unchanged, including `Content-Encoding` when a coding was removed.
`fetch_coding` says which coding was removed. `fetch_url` is the URL of the last hop.
`fetch_read` is `read`'s contract (spare capacity, `NoSpace`, `Ok(0)` at the end) over the
decoded body. When it returns the end, the connection goes back to the pool if nothing
was received past the body, and is closed otherwise. A response with no body bytes goes
back before `fetch` returns. Dropping a `Response` before its end closes its connection
and frees its slot at once, without waiting.

**Streamed uploads.** `upload(cl, method, url, headers, length, deadline_ns)` takes a pooled
connection for the URL's origin and sends the request head: `Content-Length: n` for
`Some(n)`, chunked for `None`. `upload_write(mut u, data)` sends the next body bytes straight
from `data`, so a body of any size needs only the storage the caller reads it into.
`upload_finish(take u)` ends the body and returns the `Response`, read with `fetch_read` like
any other and parked at its end.

```hirsel
fn put_file(cl: std.http_client.Client, url: String, mut source: HostFile, size: u64, deadline_ns: u64) -> Result[std.http_client.Response, std.http_client.FetchError] waits {
    let mut u = std.http_client.upload(cl, "PUT", url, list.new(), Some(size), deadline_ns)?
    let mut piece: Bytes = list.with_capacity(65536)
    while result.unwrap(host.read(mut source, mut piece)) != 0 {
        std.http_client.upload_write(mut u, piece)?
        list.clear(mut piece)
    }
    std.http_client.upload_finish(take u)
}
```

A streamed body cannot be sent again, so `upload` follows no redirect and retries nothing
once a request byte has left: a redirect is returned as the response, with its `Location`
field for the caller to act on. A `Some(n)` body takes exactly n bytes: a write past n is
`Http(InvalidRequest)` and sends nothing, and `upload_finish` before n is
`Http(InvalidRequest)` and closes the connection. Dropping an `Upload` closes its connection
and frees its slot at once. The `Upload` holds one pool slot from `upload` until its
response ends or is dropped. A failed write or finish is `Uncertain(e)`.

`upload_continue` asks the server first, with `Expect: 100-continue`
([HTTP-18](../../../docs/spec/http.md#http-18-client-fetch-redirects-decoding-and-reuse)). It
returns `Proceed(u)`, to stream as above, once the server sends 100 or `continue_ns` passes
with no answer. When the server answers first, for example with a 307 to another location
or a 413, it returns `Answered(r)` and no body byte has left, so the caller can send the
body elsewhere or not at all. A 417 is handled inside: the head goes again without the
expectation and the result is `Proceed`.

```hirsel
fn put_asking(cl: std.http_client.Client, url: String, mut source: HostFile, size: u64, deadline_ns: u64) -> Result[std.http_client.Response, std.http_client.FetchError] waits {
    match std.http_client.upload_continue(cl, "PUT", url, list.new(), Some(size), deadline_ns)? {
        Proceed(take u) => {
            let mut streaming = take u
            let mut piece: Bytes = list.with_capacity(65536)
            while result.unwrap(host.read(mut source, mut piece)) != 0 {
                std.http_client.upload_write(mut streaming, piece)?
                list.clear(mut piece)
            }
            std.http_client.upload_finish(take streaming)
        },
        // The server answered first, a 3xx included: `source` is still unread.
        Answered(take r) => Ok(take r),
    }
}
```

- **Authority.** The pool's `n` needs a `Resolve` rule covering every host name a request
  and its redirects reach, and a `Connect` rule covering every address and port
  ([net.md](../../../docs/spec/net.md)). A redirect to a host the grant does not cover is
  `Resolve(Denied)`, or `Http(Connect(Denied))` for an address. `c` reads deadlines and
  idle ages. `trust` verifies every `https` hop. A `Protected` header or `Sealed` segment
  still passes the secret sink check ([secrets](../../../docs/spec/tls.md#tls-5-secrets)) on each hop's verified name. A `Client` carries the
  pool's authority, and an `Endpoint` narrows it to one origin.
- **Failures.** Each `FetchError` names one cause. `Http(e)` is the connection's own error
  on any hop, including `TooLarge` for either body bound and `Deadline`, which also ends
  a wait for a connection. `Uncertain(e)` is that error after request bytes left and
  before any response byte: the server may have acted on the request, and only the caller
  can decide whether to send it again. A request on a reused connection that fails before
  any response byte with `Write(_)`, `Receive(_)` or `MalformedHead` goes once more on a
  fresh connection when no request byte left, or when its method is GET, HEAD, OPTIONS or
  TRACE ([HTTP-18](../../../docs/spec/http.md#http-18-client-fetch-redirects-decoding-and-reuse)).
  An `Idempotency-Key` field does not make a request eligible. `NoAddress` means the name resolved to no address. `Location`
  is a redirect whose `Location` field is repeated, is not a URI reference, or resolves
  to a URL `fetch` refuses. `TooManyRedirects` and `CrossOriginSecret` enforce the redirect
  and secret-origin limits.
  `CrossOrigin` is an endpoint's redirect to another origin. `Busy` means every
  connection is in use and `waiters_max` fetches already wait. `Gone` means the `Pool`
  was dropped. `Coding(e)` is a body that cannot be decoded. A refused allocation raises
  `Capacity`. Cancellation and the deadline end the fetch as on a connection, and the
  response's connection is closed.
- **Charging.** `pool` takes ownership of its trust value and admits, under the limit
  current at the call, its coordinator task with a reservation of `conns_max` × (2 ×
  `http1.HEAD_MAX` + 32768 + r) + 8192 bytes, where r is the trust value's roots, plus its channels and tables
  (see the [fetch specification](../../../docs/spec/http.md#http-18-client-fetch-redirects-decoding-and-reuse) for the exact terms). `Error(c)` makes nothing. That reservation pays for
  every connection: its two `http1.HEAD_MAX` buffers for wire data and the response
  head, its 8192-byte request encoding buffer, its TLS state on the host's side, its lease and its origin key. A
  handler that exits while its connection is idle in the pool leaves no charge behind.
  A fetch admits under the caller's limit its URL, rebuilt headers, one reply channel,
  the copy of the head it keeps, and for a decoded response an 8192-byte encoded-input
  buffer and decoder storage. Flate uses a 32 KiB window and fixed tables. Zstd uses at
  most `max_window` of history, fixed tables and buffers for blocks of at most 128 KiB
  (RFC 8878 §3.1.1.2.4). `handle` and `share` add a sender without allocating.
  `endpoint` also admits its parsed origin.

  A hop takes O(header bytes + URL bytes) steps of its own, plus host calls. Choosing
  a connection takes O(`conns_max`) steps in the pool's task, and serving waiters
  O(`waiters_max`). Decoding is O(encoded input + decoded output).
- **Replay.** `fetch` passes no replay point of its own. Each resolve, connect, send,
  receive, channel message and Clock read passes its own, and decoding is recomputed.
  Pool choices depend only on those values, so a replay reuses the same connections.

### Prior art

- Go `net/http` (`/tmp/ref-go`, go 8eaf19e): `redirectBehavior`
  (`src/net/http/client.go:496`), the stop after 10 (`client.go:839`), dropping content
  headers when the body is dropped (`client.go:822-823`), draining at most `2 << 10` bytes
  of a redirect body (`client.go:717`), sensitive headers kept for subdomains
  (`shouldCopyHeaderOnRedirect`, `client.go:1009`), pool defaults
  (`src/net/http/transport.go:54-55,62`), gzip only and never for HEAD or ranges
  (`transport.go:2395-2406`).
  ADOPTED: the limit of 10, the drain bound, the pool default of 100 and the idle timeout,
  and the HEAD and range exceptions. REPLACED: Go turns every non-GET/HEAD method into GET on
  301 and 302. Here only POST changes, as RFC 9110 §15.4 describes. REPLACED: Go forwards
  `Authorization` and `Cookie` to subdomains. Here any change of origin strips them.
- reqwest (`/tmp/ref-reqwest`, reqwest 11ea959): `Policy::limited(10)`
  (`src/redirect.rs:163`), `remove_sensitive_headers` on a change of host, port or scheme
  (`redirect.rs:239-252`), `pool_idle_timeout` 90 s (`src/async_impl/client.rs:306`), and
  gzip, zstd and deflate decoding behind features (`async_impl/client.rs:64-67`).
  ADOPTED: the exact-origin rule and the three codings. ADAPTED: reqwest strips a fixed
  list. Here every `Protected` header is stripped too, because its type says it holds a
  credential.
- Python `urllib.request` (`/tmp/ref-cpython`, cpython 32b51e3,
  `Lib/urllib/request.py:621-624`): `max_repeats = 4` and `max_redirections = 10`, and
  content headers dropped on a redirect (`request.py:652`). NOT TAKEN: the per-URL repeat
  count, since the hop limit already ends a loop.
- Goose (`/tmp/ref-goose`, goose d5ae5bb) has no HTTP client.

### Open

- **One owner per client.** `Client` is `send` and used through `mut`, so one task owns a
  pool. A server whose many tasks fetch either gives each task a client or runs a client
  task behind a channel. A shared pool would need a core primitive, and that decision
  belongs to the concurrency spec.
- **Encoded-bytes allowance.** The fixed 131,072-byte framing allowance refuses a
  gzip response with larger optional header fields, or with many tiny members. No server
  in common use sends one. Raising the allowance is reversible.
- **`x-gzip` and raw deflate.** `x-gzip` is accepted as `gzip` (RFC 9110 §8.4.1.3), and
  `deflate` must be zlib-wrapped (RFC 9110 §8.4.1.2), so raw deflate is refused as
  `Coding`. Some old servers send raw deflate, and browsers fall back to it. Never
  offering `deflate` in `Accept-Encoding` would avoid the issue, and that change is
  reversible.

### Operator pool settings

`read_pool_settings` decodes a `host_http_client.PoolSettings` document.
`bind_limits` applies it to the author's `Limits`. `pool` checks the limit ranges
and reserves the channels, tables and dial capacity before starting the pool. The pool
keeps the bound limits for its lifetime. See the [operator settings](../../../docs/operator-settings.md#host-http-client-redirects).

`set_chunk_work(mut connection, work)` sets the cumulative chunk-control
allowance on a fresh response before its first read. `limit_response` keeps
it. Exhaustion returns `TooLarge` and retires the connection.

`transform_fixed(take connection, max_input, work_bytes, context, transform)`
checks the fresh fixed framing, reads the exact payload and settles its
decoder before invoking `transform(bytes, context)`. The input, codec scratch
and output share one byte grant. Encoded output may exceed `max_input` while
it fits the grant. `Transfer` carries a framing or transport error, `Workspace`
carries refused byte capacity and `CodecFailed` carries the transform's causes.
The returned output retains its allocation charge. To bound aggregate transform
storage, acquire `http.read_slot` before conversion and attach that permit
to the owned response with `http.hold_read`. The listener's `reads_max`
applies across plan generations. With a stable per-slot ceiling `B` on
`work_bytes`, outstanding transform storage is bounded by `reads_max × B`,
including outputs waiting to be written. Completion and cancellation return
the slot.
