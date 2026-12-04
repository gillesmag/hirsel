# Ingress policy

`source` selects the normalized IP key used by admission. `net.Prefix` configures trusted
ingress policy, separate from Net's direction and port authority. `SourceHeader` names the
one field a trusted peer uses: `ForwardedFor` reads X-Forwarded-For and `FlyClientIp` reads
Fly-Client-IP. There is no default. Untrusted peers' forwarded fields are ignored. Trusted
peers must supply exactly one selected field with one canonical IP literal, and the other
field is ignored. Fly sends X-Forwarded-For as a list, so a Fly deployment selects
`FlyClientIp`. Missing, repeated, list-valued or malformed fields return HTTP 400. IPv4
mapped IPv6 addresses share their IPv4 key. IPv6 spelling follows RFC 5952.
Canonical address parsing uses inline storage. Configure CIDRs with
`std.net.parse_unmapped_prefix` to represent mapped IPv6 CIDRs as IPv4.

`policy(take prefixes, header, pre_head_max)` supplies this resolver to `std.http`. With
`Some(n)`, at most `n` sockets from trusted peers wait for their first head without a source
key, and the first head always claims its source slot, even when it names the peer itself.
`None` charges each trusted socket to its peer until the first head. The server applies
it to each request head and updates the per-source reservation before it runs
the handler. Runner also applies `source_for_head` with `ForwardedFor` to WebSocket upgrade heads
before accepting an upgraded connection.

This adapts Go's reverse proxy replacement policy and Rust's typed IP and
prefix comparisons. Goose's hypothetical socket sketch supplies no ingress
policy.

`source_for_head(bytes, head, peer, ingress, header)` applies the same source policy to a parsed head. It borrows the existing head and performs no I/O.

`trusted(peer, ingress)` checks the transport peer against the ingress prefixes,
including the IPv4 form of an IPv4-mapped IPv6 peer.
