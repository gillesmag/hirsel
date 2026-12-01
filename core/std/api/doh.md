# DNS over HTTPS

[API overview](../API.md). [DNS messages](dns.md). [HTTP client](http_client.md#fetch).

`std.doh` asks a DNS question over HTTPS
([RFC 8484](https://www.rfc-editor.org/rfc/rfc8484)) through the pooled `std.http_client`
fetch, and returns the [`std.dns`](dns.md) answer.

```
pub type DohError: send = Resolver | Fetch(http_client.FetchError) | Status(u16)
    | ContentType | TooLarge | Dns(dns.DnsError) | Mismatch
pub const MAX_RESPONSE: u64 = 65535
pub fn request_url(resolver: String, n: dns.Name, kind: dns.RrType, mut out: String) -> Result[u64, DohError]
pub fn check(status: u16, content_type: Option[Bytes], body: Bytes, n: dns.Name, kind: dns.RrType) -> Result[dns.Answer, DohError]
pub fn query(c: http_client.Client, resolver: String, name: dns.Name, kind: dns.RrType, deadline_ns: u64) -> Result[dns.Answer, DohError] waits
```

## Exchange

1. **Request.** `request_url` appends `resolver`, `?dns=` and the unpadded base64url
   ([RFC 4648 §5](https://www.rfc-editor.org/rfc/rfc4648#section-5)) of
   `dns.encode_query(n, kind, 0, None, …)`, without EDNS. The ID is 0, as RFC 8484 §4.1 asks, so equal
   questions are equal URLs and an HTTP cache can share their answers. `resolver` must be
   an absolute `https` URI ([uri](uri.md)) with no query, no fragment and no userinfo;
   otherwise `Resolver`. `query` sends `GET` to that URL with
   `Accept: application/dns-message` and no body, through `http_client.fetch` on `c`.
2. **Response.** `query` reads the decoded body into a buffer of `MAX_RESPONSE + 1`
   spare bytes. A body longer than `MAX_RESPONSE`, the largest DNS message, is `TooLarge`,
   and nothing past that byte is read. It then calls `check`.
3. **Check.** `check` gives, in order:
   - `Status(s)` for a final status other than 200;
   - `ContentType` unless the media type is `application/dns-message`, compared without
     regard to ASCII case and with parameters ignored
     ([media type](media_type.md));
     `query` passes `None`, so `ContentType`, when the response has no `Content-Type`
     field or more than one;
   - `TooLarge` past `MAX_RESPONSE`;
   - `Dns(e)` when `dns.decode` refuses the body;
   - `Mismatch` when the answer's ID is not 0, or its question's name or type is not the
     one asked;
   - otherwise the answer, whatever its `rcode`.

A failure of the fetch itself is `Fetch(e)`, carrying `http_client`'s cause unchanged.
`rcode`, `AD` and `TC` reach the caller in the `Answer`.

## Policy is the caller's

`query` asks one resolver once. The library holds no resolver list, quorum, retry,
fallback or cache, and reads no DNSSEC. A caller that wants two resolvers to agree asks
each and compares the answers itself. The open registry does this: it asks two pinned
resolvers and refuses enrollment unless both return the proof
([registry](../../../docs/spec/registry.md)). The pool's limits, redirects and trust apply
as for any fetch.

- **Authority.** `c` carries the pool's `Net` and trust
  ([fetch authority](http_client.md#fetch)); the resolver's host must be in its `Resolve`
  and `Connect` rules. `request_url` and `check` are pure.
- **Charging.** The fetch's own charges, the URL and query of at most 12 + 255 + 4 bytes,
  and a response buffer of `MAX_RESPONSE + 1` bytes, admitted before the request is sent.
- **Replay.** `query` passes no replay point of its own; the fetch's network operations
  record theirs, and the encoding and decoding are recomputed.

## Laws

Cases sit in `core/std/tests/dns.hirsel`, with the codec's.

| Law | Bug it catches | Oracle |
|---|---|---|
| **DH1** request URL | a non-zero ID, padded or standard base64, or a wrong parameter name | `request_url("https://dnsserver.example.net/dns-query", name("www.example.com"), A, …)` appends the RFC 8484 §4.1.1 GET URL, given below. |
| **DH2** response gate | an error page or an oversized body decoded as an answer | `check` of a valid answer with status 404 gives `Status(404)`; with `text/html` gives `ContentType`; with `Application/DNS-Message; charset=x` gives the answer; with 65,536 bytes gives `TooLarge`. |
| **DH3** answer bound to the question | an answer to another question accepted | `check` of a valid answer whose ID is 1, whose question names another name, or whose type is `AAAA` for an `A` query gives `Mismatch`. |

The RFC 8484 §4.1.1 request URL:

```text
https://dnsserver.example.net/dns-query?dns=AAABAAABAAAAAAAAA3d3dwdleGFtcGxlA2NvbQAAAQAB
```

## Open items

- **POST.** RFC 8484 §4.1 also allows `POST`. `query` uses only `GET`, the cacheable form;
  a `POST` variant waits for a consumer whose resolver refuses `GET`.
