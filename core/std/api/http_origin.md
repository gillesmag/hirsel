# HTTP upgrade origin policy

Build `OriginPolicy` with `origin_policy(take origins, require_origin)`. An
entry that cannot be parsed as a serialized origin returns `InvalidOrigin`
with its zero-based index. `native_origin()` supplies an empty allowlist and
permits a missing Origin.

`origin_allowed` tests a single field value or its absence against the
[upgrade rules](../../../docs/spec/http.md#websocket-origin-policy). HTTP/1
checks for repeated fields before applying the same policy as WebTransport.
