# Graceful TCP completion

`finish(take write_half, take read_half, clock, deadline_ns)` composes the
existing half releases and recv. It first releases the WriteHalf, which sends
SHUT_WR without closing the descriptor while the ReadHalf is alive. It then
drains raw TCP bytes with an 8192-byte scratch buffer to EOF, Reset or the
unchanged absolute deadline, and finally releases the ReadHalf.

`FinishError` reports `Network(NetError)`. If the deadline expires, the
result is `Network(TimedOut)`, even if the peer keeps sending. A refused
scratch allocation raises `Capacity` and cleanup releases the read half.

The clock is checked between successful reads, so try-first core operations
cannot extend the composite deadline. Cancelled task cleanup still releases
the remaining half. Finishing sends no application protocol frame and does
not acknowledge application delivery. The protocol writer must flush its Close
before calling finish.

This composes the socket half ownership rules with no provider ABI change.
It follows TCP half-close/drain practice in Go and Tokio; ordinary drop alone
cannot prevent unread input from making final close reset the connection.
Goose's hypothetical socket sketch has no graceful completion operation.

## TCP addresses and peer selection

`net.local_addr(socket)` and `net.peer_addr(socket)` return the connection's
local and remote IP address and port. `net.listener_addr(listener)` returns the
listener's bound address, including the port selected from the matching grant after a port-zero
listen. These operations borrow their handles
([socket operations](../../../docs/spec/net.md#net-1-socket-operation-declarations)).

`std.net.accept_from(mut listener, peer, until)` accepts a connection from an
expected IP address and port, closing other accepted connections. It preserves
the original deadline across accepts.

`std.net.read_exact(mut reader, mut out, count, until)` reserves `count` bytes
in `out` and appends `count` bytes from `reader` under one absolute deadline. It
returns `Ok(true)` once all `count` bytes arrive, `Ok(false)` if the stream ends
before `count` bytes, or `Error(NetError)` on failure or timeout. `Ok(false)`
and `Error` leave `out` at its entry length.

## Name lookup

`std.net.lookup(n: Net, mut out: List[Ip], name: String, until: Until) -> Result[(), LookupError] waits`
reserves room in `out` for 16 more addresses under the current limit, calls `host.resolve`
([name resolution](../../../docs/spec/net.md#net-11-name-resolution)) and appends the addresses
in resolver order, up to `out`'s spare capacity. `LookupError = Network(NetError) | NoAddress`.
An error leaves `out` at its entry length.
`NoAddress` is a name with no address, which `host.resolve` reports as `Ok(0)`, so callers
of `lookup` do not mistake an empty result for success. That is how Go's `LookupIP` reports
"no such host". Call `host.resolve` directly to choose the bound.

- **Authority.** A `Resolve` rule of `n` must cover `name`. Otherwise the result is
  `Network(Denied)` and no query is sent. Connecting to a result still needs a `Connect`
  rule.
- **Charging.** The list admits room for 16 `Ip` values once, and refunds it on
  failure. The host operation admits nothing.
- **Failures.** `Network(Aborted)` on cancellation while waiting, `Network(TimedOut)` at
  `until`, `Network(Unreachable)` for a temporary resolver failure, and
  `Network(Other(code))`. A refused list allocation raises `Capacity`.
- **Replay.** One `RESOLVE` issue and delivery. A replay returns the recorded addresses
  without a query.

## Numeric addresses and prefixes

`net.parse_ip(text: String) -> Result[Ip, ParseIpError] noalloc` accepts IPv4 dotted
quads and the IPv6 text forms in RFC 4291 §2.2. IPv4 octets are decimal and
forbid leading zeroes. IPv6 allows leading zeroes within a group, one `::` for
one or more zero groups, and a final dotted quad in place of two groups.
`net.parse_addr(text: String) -> Result[Addr, ParseIpError] noalloc` accepts `v4:port`
and `[v6]:port` with a decimal port in `0..=65535`. Both parsers require the
whole input to match and report `Invalid(byte_offset)` on refusal.

`LOCALHOST_V4`, `LOCALHOST_V6`, `UNSPECIFIED_V4`, and `UNSPECIFIED_V6` name
the loopback and wildcard addresses. `localhost(port)`, `localhost_v6(port)`,
`unspecified(port)`, and `unspecified_v6(port)` pair them with a `u16` port.

`v4_bits(ip)` and `v6_bits(ip)` return `Option[u32]` and
`Option[(u64, u64)]`, respectively. Each returns `None` for the other family.
`from_v4_bits(bits)` and `from_v6_bits(high, low)` construct the matching
address. The numbers are in network order, with the high IPv6 half first.

`net.push_ip` appends dotted IPv4 or RFC 5952 IPv6 spelling, including dotted
mapped IPv6.
`net.parse_canonical_ip` also accepts mapped IPv6 in canonical all-hex
spelling and performs no heap allocation.

`net.prefix(ip, bits)` and `net.parse_prefix(text)` check the length for
the address family and clear host bits. `net.network` and
`net.prefix_length` give the first address and prefix length.
`net.contains` and `net.overlaps` compare addresses only within one
family. `net.push_prefix` appends the canonical network address and
decimal length. `unmap_v4(ip)` returns the IPv4 form of an IPv4-mapped IPv6
address and returns other addresses as supplied. `parse_unmapped_prefix`
requires a canonical address and subtracts 96 from a mapped prefix's length to
produce the IPv4 prefix. A mapped length below 96 is invalid.

## Address refusals

`std.net.push_error(mut out, error, direction, address)` appends the attempted endpoint, for
example `Denied: Connect IPv4 192.0.2.7 port 443`. For a rejected UDP batch,
`net.denials(n).last_missing` identifies the first uncovered destination in that batch
until another missing-rule refusal on the same provider replaces it.

## Shared receive credit

`std.net.shared_add_credit(mut s, take r, key, credit)` registers a read half with a
byte allowance. Each take spends its returned byte count. `std.net.shared_credit(mut s,
key, credit)` replaces the remaining allowance. Set it to zero to pause one member
while other members continue, then set it to the next allowance to resume.
Both operations return `Result[(), NetError]`. [Shared receives](../../../docs/spec/net.md#net-20-shared-receives)
