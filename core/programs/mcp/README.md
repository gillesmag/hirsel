# MCP over Streamable HTTP

The server accepts both Streamable HTTP session and per-request clients on the
same endpoint. At 2026-07-28, requests carry their own version, identity and
capabilities, and clients can use `server/discover` and `subscriptions/listen`.
Clients using a 2025 revision send `initialize`, then
`notifications/initialized`, and attach the assigned `Mcp-Session-Id` to later
requests. Sessions end at their configured lifetime or on HTTP DELETE.
The server returns HTTP 404 for requests on unknown or ended sessions.
[MCP specification](https://modelcontextprotocol.io/specification/2026-07-28)

The client speaks 2026-07-28 and the Streamable HTTP session revisions
2025-11-25, 2025-06-18 and 2025-03-26. The table in `rpc.supported` drives the
server's per-request advertisements, the client's offer and its session
validation. `client.connect` follows the 2026-07-28 backward-compatibility rules:

1. It probes with a `server/discover` request at 2026-07-28.
   - A reply means the server serves requests statelessly at that revision.
   - A -32020, -32021 or -32022 error comes from a 2026-07-28 server.
     A -32022 error's `supported` list chooses the version.
   - Any other JSON-RPC error, or a 400, 404 or 405 without one, falls back
     to `initialize` at the newest session revision in the table.
2. The server answers with its chosen session revision. The client checks it
   against the session entries, sends `notifications/initialized` and expects 202.

The `Session` keeps the version and the `Mcp-Session-Id` from the initialize
response. Every later request sends them as `MCP-Protocol-Version` and
`Mcp-Session-Id`. A 404 on a request that carried a session ID is
`SessionExpired`, and the caller calls `connect` again. Per-request `_meta`,
`Mcp-Method`, `Mcp-Name` and `Mcp-Param-*` belong to 2026-07-28 only.
Every call returns a `Reply` with the HTTP status, all response headers (`reply_header`
looks one up) and the result. The client does not open the GET stream,
resume with `Last-Event-ID` or use the HTTP+SSE transport.
[2025-11-25 transports](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports)

## Request identity and mounting (SPEC-RULE-1128)

Each mounted POST, GET and DELETE checks the Origin allowlist and verifies the
credential on that request before touching a session or dispatching an RPC.
Supply a verifier of type
`fn(Option[String], App) -> Option[server.Admitted[Ctx]] waits`.
It receives the bearer from Authorization or the decoded `token` query
parameter. Missing credentials reach the verifier as `None`. A public
endpoint may admit an anonymous caller. Malformed or multiple credentials and
a verifier refusal return HTTP 401 with the server's `challenge` as
`WWW-Authenticate` (`Bearer` unless `mount_bearer` set it). Session IDs and
progress tokens play no part in verification. Use verified HTTPS when sending
credentials.

An `Admitted` carries the caller's `principal` bytes and the tool context.
A session belongs to the principal whose request opened it. A request from
any other principal gets HTTP 404 for that session, as if it did not exist,
and cannot end it. A public endpoint's callers share one principal (empty
bytes).

## Bearer JWT admission

`server.mount_bearer` makes an endpoint an OAuth protected resource
(MCP Authorization 2025-06-18, RFC 9728) whose tokens a jwtbind verifier
checks. The jwtbind issuer's `aud` is the resource identifier: an absolute
http(s) URL with no query or fragment.

- The endpoint is mounted at the path of `aud`. The RFC 9728 metadata
  document is mounted at `/.well-known/oauth-protected-resource` followed by
  that path. For `https://mcp.example/mcp` the document is at
  `/.well-known/oauth-protected-resource/mcp`.
- The document lists `resource`, which is `aud`, and `authorization_servers`,
  which is the issuer's `iss`.
- Every 401 carries
  `WWW-Authenticate: Bearer resource_metadata="<document URL>"`.
- jwtbind refuses a token whose `aud` is not this resource (RFC 8707). It
  also refuses another `iss`, an expired token, an unknown `kid` and a bad
  signature.
- A token jwtbind binds becomes the principal: the issuer byte followed by
  `sub`. Sessions are bound to it.

Use `server.Bearer(grant: jwtbind.share_public(grant), app, admit)` as each
connection's state, and `server.bearer` as the verifier. `admit` receives the
token's bound `store.Caller` and builds the tool context. Route the endpoint to
`server.handle`, and the document to `server.protected_resource`.

Build a tool with `server.tool(name, description, format, annotations, handler)`.
Supply a `std.json.Format[A]`, such as one from `std.json.interop()`. The format
produces the advertised input schema and decodes each call. An omitted
`arguments` member is decoded as an empty object. If decoding fails, the
server returns JSON-RPC `-32602` with the decoder's path and reason before
running the handler.

A `Streamed` handler takes `(A, mut server.Call, Clock, server.Caller[Ctx])`.
An `Immediate` handler takes `(A, server.Caller[Ctx])`. Only the server can
construct a Caller. `server.context(caller)` borrows the verifier's result,
which can include a player identity and the handles that player may use.
Every progress step of the invocation receives the same caller. Keep mutable
per-call state in `call.scratch`.

Start the bounded session registry with `sessions.start` and the server's tool
catalog with `server.catalog`, and keep both owners alive while serving. Register the three methods with `server.mount` on the
application's router. Its handler delegates to `server.handle` with the
connection's MCP endpoint. In the application's connection factory,
`server.connection` creates that endpoint, sharing the registry and catalog,
and its private invocation channel.
Keep its receiver with this connection's supervisor state. On stream
admission, `server.promote` takes the verified invocation from that receiver.
Pass it and the admitted stream work to `server.drive`. Other routes may
supply their own stream context and driver. HTTP owns stream admission,
cancellation and backpressure. MCP-only listeners can pass the same routes
and verifier to `server.serve`, which installs these hooks.

Streamed handlers may yield progress steps before a final text result or tool
error. Resource handlers return text. A fixed catalog takes a function returning
its tools. A dynamic catalog (`server.Watched`) loads its tools from a file
below a directory grant. Each server keeps one copy in the catalog task:
`tools/call`, `tools/list` and every `subscriptions/listen` stream read it.
Every read stats the file and reloads it only when its size or modification
time changed, so a rewrite is seen by the next call. A rewrite of the same size
within the file system's time granularity is missed until the next change.
A `subscriptions/listen` client can opt into changes to that catalog.

Use `client.call` for discovery, listing and resource reads. Read tool
definitions with `metadata.tools`, then pass a selected definition to
`client.call_tool` so annotated arguments appear in `Mcp-Param-*` headers.
`metadata.tools` returns the valid definitions in `tools`. Each malformed one
goes to `rejected` as a `Malformed` naming the tool and the dotted field path,
such as `inputSchema.properties.q.x-mcp-header`. A bad definition never hides
the valid ones, and it is never dropped silently.
A notice callback can stop the current SSE stream by returning false.

Pass a tool catalog to `server.serve` alongside the server configuration.
The catalog builds a fixed snapshot once and shares it across requests.
For a watched file, `tools/list`, `tools/call` and subscriptions read the
same snapshot. The catalog reloads when the file's metadata changes.

The package covers discovery, tool listing and calls, resource listing
and reads, progress, cancellation, tool-list subscriptions and bearer
admission as an OAuth protected resource. Prompts, sampling, elicitation,
OAuth authorization-server and client flows, and resource subscriptions are
out of scope.
The client does not support multi-round-trip input requests.

## TypeScript SDK oracle

Install the official packages outside the checkout.

```sh
npm install --prefix /tmp/ref-mcp-sdk @modelcontextprotocol/client@2.4.0 \
  @modelcontextprotocol/server@2.4.0 @modelcontextprotocol/node@2.1.2
```

Run the Hirsel fixture entry `mcp@1/interop/main` with mode `serve` to test
the server. Grant Clock, Random, Tasks, Stdout, a scratch directory and
`Net=Listen 127.0.0.1/32 0-65535`. It prints its loopback port. Run
`node tests/sdk-client.mjs http://127.0.0.1:PORT/mcp SCRATCH_DIRECTORY`
against it. Use an empty scratch directory for each run.

To test the client, run `node tests/sdk-server.mjs` followed by the full
Hirsel run command for the same fixture with mode `client`. Grant
`Net=Connect 127.0.0.1/32 1-65535` instead of Listen. The script appends
the loopback port and checks that disconnect aborts the SDK handler.
