# Front claims

[API overview](../API.md). [Source](../edge_claim.hirsel). [URIs](uri.md).

`std.edge_claim` holds the Front's rules for which public names and paths a route
may claim ([the edge feed](../../../docs/spec/launch.md)). A plan, a catalog and the
edge's own routes table all check their rows here, so each one refuses the same rows.

```
pub type EdgeChallenge: key + send = Http01 | TlsAlpn01 | Dns01
pub type EdgeClaimName: send { name: String, challenge: EdgeChallenge }
pub type EdgeClaimPath: send { prefix: Option[String], private: bool }
pub type EdgeRouteError: send = EdgeNoNames | EdgeInvalidName(String) | EdgeNameTaken(String)
    | EdgeInvalidListener(String) | EdgeInvalidPolicy | EdgeChallengeForIp(String)
pub opaque type EdgeRouteClaims
pub fn edge_route_claims() -> EdgeRouteClaims
pub fn claim_http(mut claims: EdgeRouteClaims, names: List[EdgeClaimName], paths: List[EdgeClaimPath]) -> Result[(), EdgeRouteError]
pub fn claim_whole(mut claims: EdgeRouteClaims, names: List[EdgeClaimName]) -> Result[(), EdgeRouteError]
pub fn claim_origin(mut claims: EdgeRouteClaims, names: List[EdgeClaimName]) -> Result[(), EdgeRouteError]
pub fn route_shadows(left: String, left_private: bool, right: String, right_private: bool) -> bool
pub fn contains_path(parent: String, child: String) -> bool
pub fn claim_path(prefix: Option[String]) -> String
pub fn prefix_valid(prefix: Option[String]) -> bool
pub fn canonical_path(path: Bytes) -> bool
pub fn name_valid(name: String) -> bool
pub fn bind_address(addr: Addr) -> bool
pub fn turn_bind_allowed(addr: Addr, lifetime: u32) -> bool
pub fn check_stream_listener(listen: String) -> Result[Option[Addr], EdgeRouteError]
pub fn check_turn_listener(listen: String, lifetime: u32) -> Result[Option[Addr], EdgeRouteError]
pub type EdgeSiteRoute: send { destination: String, path: EdgeClaimPath }
pub type EdgeSite: send { names: List[EdgeClaimName], routes: List[EdgeSiteRoute] }
pub type EdgeSiteError: send = EdgeSiteEmpty | EdgeSiteRefused(String, EdgeRouteError)
    | EdgeSiteUnknown(String) | EdgeSiteWidens(String, String)
pub fn site_destinations(site: EdgeSite) -> List[String]
pub fn claim_site(mut claims: EdgeRouteClaims, site: EdgeSite) -> Result[List[String], EdgeSiteError]
pub fn select_site(site: EdgeSite, selected: List[String]) -> Result[List[String], EdgeSiteError]
```

## Claims

- **Names.** A name is exact, or `*.` followed by a name, which matches one leftmost
  label. It has at most 253 bytes, and each label holds 1 to 63 letters, digits or
  inner hyphens. An IP literal is also a name, but it cannot be proven with `Dns01`
  (`EdgeChallengeForIp`). Names are compared without regard to ASCII case. A name
  repeated within one route, or a name an earlier owner holds with another challenge,
  gives `EdgeNameTaken`.
- **Owners.** One owner holds a name either for HTTP, as a set of path prefixes, or
  whole, for a stream or TURN relay. `claim_whole` refuses a name that any other route
  already holds, and once a relay holds a name, no other claim may take it.
  `claim_origin` claims the name for HTTP with no paths: other HTTP routes may share
  the name, but a relay may not.
- **Paths.** A prefix is a [canonical path](#canonical-paths) that is `/` or does not
  end in `/`. A missing prefix is the name's fallback and claims `/`. HTTP prefixes on
  one name route by longest match. Equal prefixes collide, and so does a public
  prefix at or beneath a private one on a segment boundary (`route_shadows`), since
  the private route would deny the paths the public one claims. A private prefix
  beneath a public one denies only its own subtree and is accepted. Within one route
  each such refusal is `EdgeInvalidPolicy`; against an earlier owner of the name it is
  `EdgeNameTaken`.
- **Listeners.** A relay listener is an address and port. The unspecified address is
  refused. A TURN relay binds loopback and has a lifetime of 1 to 2³²−1 seconds.
  Every listener refusal is `EdgeInvalidListener(listen)`. A listener on port `:0` is
  not bound yet and gives `None`.

## Canonical paths

A canonical path starts with `/`. It holds no fragment, query, backslash, control
character, space or non-ASCII byte. It percent-encodes only the bytes that need it, in
uppercase hex: an encoded unreserved byte ([URI](uri.md)), `/`, `\`, `%` or control
byte is refused. It has no empty, `.` or `..` segment.
Path matching depends on this: two spellings of one path never reach different
routes.

## Sites

A site is one host's names, together with every HTTP route on them across
destinations. `claim_site` claims each destination's routes in the caller's
`EdgeRouteClaims`, which also holds the caller's other sites and relays, and returns
the destinations in order of first appearance. `select_site` returns the `selected`
destinations in the same order. It refuses an unknown destination
(`EdgeSiteUnknown`). It also refuses, rather than widening, a selection that would let
a selected public route serve a path by longest match that an omitted route served
before (`EdgeSiteWidens(selected, omitted)`). This includes a dropped private denial.

## Laws

The cases are in `core/std/tests/edge_claim.hirsel`. The Runner's catalog, site and
wire laws check the same rules through its adapter.

| Law | Bug it catches | Oracle |
|---|---|---|
| **EC1** private prefix | a public path served beneath a private one | Private `/admin` then public `/admin/tools` or `/admin`, or a private fallback then public `/docs`, is refused; public fallback then private `/ops`, and private `/admin` then public `/administrator`, are accepted. |
| **EC2** relay holds its name | HTTP and TURN under one name | A relay after HTTP on the same name, in any case, or HTTP after a relay, gives `EdgeNameTaken`; an origin admits HTTP but not a relay; distinct names are accepted; one name under two challenges is refused. |
| **EC3** canonical form | two spellings of one path or name | `/a%2a`, `/a%41`, `/a%7E`, `/a%2F`, `/a/`, `/a//b`, `/a/../b` and `/café` are refused, `/a%2A` and `/caf%C3%A9` accepted; a 253-byte name and 63-byte label are accepted, 254 bytes and a 64-byte label refused. |
| **EC4** TURN lifetime | a relay with zero lifetime or a public bind | Lifetime 0 or a non-loopback address gives `EdgeInvalidListener`; lifetimes 1 and 2³²−1 on loopback are accepted; port `:0` gives `None`; a stream on an unspecified address is refused. |
| **EC5** no widening | a partial selection that serves an omitted route's paths | With `web` at `/` and `api` at `/api`, selecting `web` alone gives `EdgeSiteWidens("/api", "web")`, and dropping a private `/ops` under `web` likewise; selecting `api` alone is accepted; the result follows first appearance. |
