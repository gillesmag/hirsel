# Router

[HTTP](http.md). [Specification](../../../docs/spec/http.md#http-11-router-and-raw-handlers).

`builder` starts a route table. `add(mut builder, method, pattern, take route)`
adds a route with an HTTP method and path pattern. `raw(handler)` supplies
a route with the server's body limit. Set a route's `body_max` to lower it.
The limit applies to the total decoded bytes of a chunked body.
Set `upgrade_bytes` to declare how many bytes an upgraded protocol on
the route may reserve. Set `stream_bytes` to bound a stream group's
reservation on the route. `raw(handler)` creates an ordinary response route.
Set `steps` to bound the handler's source steps. Exhaustion closes that
connection and releases the request region and responder.

`set_admission(mut builder, method, pattern, admission)` sets limits on an
existing registration and returns false if the method and pattern are absent.
`RouteAdmission.requests_max` counts handlers through reply and drain, including
connections promoted from the route until they close. `upgrades_max` counts
successfully promoted upgrades until they close. `None` uses the server-wide
limits. `Some(0)` refuses the corresponding work on this route.
`chunk_work` sets the initial control-octet allowance and the credit earned
per decoded payload byte for the selected request. A route starts with
`http.DEFAULT_CHUNK_WORK`.

`request_segments(mut out, raw_path)` splits a raw request path at slashes,
percent-decodes each segment and appends the segments to `out`. An error
leaves `out` at its entry length. `allow(router, mut out, path, all)` appends
the Allow value for `path`, or for every route when `all` is set.
Patterns match decoded path segments. A literal can contain percent escapes.
`{name}` captures a single nonempty segment. Final `{name...}` captures
the remaining segments after the preceding slash. Use `http.capture` and
`http.capture_tail` to read those values during the handler.

`build(take builder)` refuses overlapping patterns for the same method
unless one matches a strict subset of the other's paths. The final table
is immutable. It indexes literal paths by method and decoded segments.
A literal hit takes precedence over parameter routes for that method. The
most specific matching parameter route wins regardless of order.

HEAD selects an explicit HEAD route if one matches, then falls back to GET.
A `CONNECT` route takes the pattern `*`, which matches every authority-form
target. Any other CONNECT pattern returns InvalidPattern.
Both responses omit the body. An unrouted path gives 404. A path with routes
for other methods gives 405 with Allow. OPTIONS * gives 204 with the server's
Allow. Allow includes HEAD wherever GET is available.
