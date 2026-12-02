# dns_route53

Amazon Route 53 as a DNS-01 provider of `certs@1`
([certs.md, CERT-4](../../../docs/spec/certs.md#cert-4-challenges)). It is a pure step
function over a call value: it holds no state and sends nothing. The caller carries each
request, and in-tree that caller is `certs.present`, `certs.clear` and `certs.lookup`.

## The credential grant

```hirsel signatures dns_route53/dns_route53
pub type Provider: send { hosted_zone: String, address_zone: Option[String], credentials: std.cred.Credentials, ttl: u32, poll_ms: u64 }
pub fn share(p: Provider) -> Provider
```

`hosted_zone` is the hosted zone's id, such as `Z1D633PJN98FT9`. `credentials` is the
operator's AWS credential, granted to the Place as an entry and never written in source:

- an access key id;
- the secret access key, as a `Secret` sealed for `kdf` (`s3.sigv4` of `hirsel.ai/s3` derives the signing
  key from it, and its bytes are never read);
- the session token, or `""`.

The grant needs `route53:ListResourceRecordSets`, `route53:ChangeResourceRecordSets`
and `route53:GetChange` on that zone. Requests are signed with SigV4 for `us-east-1`,
which is where the global Route 53 endpoint signs.

## The step contract

```hirsel signatures dns_route53/dns_route53
pub fn call(p: Provider, op: Op, name: String, value: String) -> Call
pub fn address(p: Provider, op: Op, name: String, ip: Ip) -> Call
pub fn next(p: Provider, c: Call, clock: Clock) -> Next
pub fn step(take c: Call, status: u16, take body: Bytes) -> Call
```

`call` starts a `Present`, `Clear` or `Lookup` of the TXT value `value` at `name`. `next`
is the request to send now, `Send(fetch, wait_ms)`, or where the call ended: `Done(found)`
says whether the value is in the name's TXT set, and `Failed(error)` is a refusal (the
status and the error document's `Code`), a reply that is not the documented shape, or a
signing failure. `step` reads the reply to the request `next` returned.

- **The lookup** is `ListResourceRecordSets` with `name`, `type=TXT` and `maxitems=1`.
  Route 53 lists from that name onward, so the name's set is the first one returned
  exactly when it exists. The lookup reads its TXT values and its TTL.
- **Present** reads first. If the value is already in the set, it is done. Otherwise it
  sends an `UPSERT` of the set with the value added, then polls `GetChange` every
  `poll_ms` until the change is `INSYNC`.
- **Clear** reads first. If the value is absent, it is done. If it is the set's only
  value, it sends a `DELETE` of the set exactly as read. Otherwise it sends an `UPSERT` of
  the other values.

Because each call reads before it writes, a call sent twice changes nothing twice. That is
why `certs@1` can resolve a doubtful call by its lookup.

## Address records

`address` does the same three operations for an A or AAAA value selected by the
IP family. The grant's `address_zone` must name the apex or enclose the record
name. Missing or out-of-zone grants return `OutsideZone` before sending.
Route 53 atomically replaces a simple address set using its exact previous values
and TTL. It refuses aliased or routed sets and polls accepted changes until `INSYNC`.
