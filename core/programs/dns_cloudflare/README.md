# dns_cloudflare

Cloudflare as a DNS-01 provider of `certs@1`
([certs.md, CERT-4](../../../docs/spec/certs.md#cert-4-challenges)), through the v4 DNS
records API. It is a pure step function over a call value: it holds no state and sends
nothing. The caller carries each request, and in-tree that caller is `certs.present`,
`certs.clear` and `certs.lookup`.

## The credential grant

```hirsel signatures dns_cloudflare/dns_cloudflare
pub type Provider: send { zone_id: String, address_zone: Option[String], token: Secret, ttl: u32 }
pub fn share(p: Provider) -> Provider
```

`zone_id` is the zone's identifier. `token` is an API token with the `Zone.DNS: Edit`
permission on that zone. It is the operator's grant to the Place as an entry, and is
never written in source. It is sent only as `Authorization: Bearer`, inside a protected
header, so its bytes never pass through this package.

## The step contract

```hirsel signatures dns_cloudflare/dns_cloudflare
pub fn call(p: Provider, op: Op, name: String, value: String) -> Call
pub fn address(p: Provider, op: Op, name: String, ip: Ip) -> Call
pub fn next(p: Provider, c: Call) -> Next
pub fn step(take c: Call, status: u16, take body: Bytes) -> Call
```

`call` starts a `Present`, `Clear` or `Lookup` of the TXT value `value` at `name`. `next`
is the request to send now, `Send(fetch)`, or where the call ended: `Done(found)` says
whether a TXT record of the value is at the name, and `Failed(error)` is a refusal (the
status and the first error's code), a reply that is not the v4 envelope, or a name whose
TXT records do not fit in one page. `step` reads the reply to the request `next` returned.

- **The lookup** lists the zone's records with `type=TXT`, `name=<name>` and the largest
  page. It reads each record's id, type, name and content. Content matches with or without
  the quotes of a character-string.
- **Present** reads first. If a record of the value is there, it is done. Otherwise it
  creates one.
- **Clear** reads first. It deletes a record of the value by the id the read found, then
  reads again, until none is left.

Because each call reads before it writes, a call sent twice creates nothing twice and
deletes nothing that is not there. That is why `certs@1` can resolve a doubtful call by
its lookup.

## Address records

`address` does the same three operations for an A or AAAA value selected by the
IP family. The grant's `address_zone` must name the apex or enclose the record
name. Missing or out-of-zone grants return `OutsideZone` before sending.
Cloudflare creates or deletes a record by its address and keeps other addresses at
the name.
