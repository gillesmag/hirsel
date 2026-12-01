# DNS messages

[API overview](../API.md). [DNS over HTTPS](doh.md).

`std.dns` encodes a DNS query and decodes its answer
([RFC 1035 §4](https://www.rfc-editor.org/rfc/rfc1035#section-4)). It reads name
compression under loop and size limits and types the RDATA of `A`, `AAAA`, `CNAME`,
`TXT`, `MX` and `SRV`. A query can carry an EDNS `OPT` record
([RFC 6891](https://www.rfc-editor.org/rfc/rfc6891)), and an answer reports the
responder's. It does no I/O, so any transport can carry its messages; [`std.doh`](doh.md) is
one. It validates no DNSSEC: `Answer.authenticated` is the resolver's `AD` bit as sent.

```
pub type RrType: key + send = A | Aaaa | Cname | Txt | Mx | Srv
pub type Name: key + send { wire: Bytes }
pub type Rdata: send = A(u32) | Aaaa(u64, u64) | Cname(Name) | Txt(List[Bytes])
    | Mx(preference: u16, exchange: Name) | Srv(priority: u16, weight: u16, port: u16, target: Name)
pub type Record: send { owner: Name, ttl: u32, data: Rdata }
pub type Rcode: key + send = NoError | FormErr | ServFail | NxDomain | NotImp | Refused | Other(u16)
pub type Answer: send { id: u16, rcode: Rcode, authenticated: bool, truncated: bool, name: Name, kind: RrType, records: List[Record], payload: Option[u16] }
pub type DnsError: key + send = NameText | Short | TooLarge | Counts | Label | NameLength
    | Pointer | PointerLimit | RecordLength | Trailing | NotResponse | Question | Host | Opt
pub const MAX_MESSAGE: u64 = 65535
pub const MAX_POINTERS: u64 = 127
pub fn name(text: String) -> Result[Name, DnsError]
pub fn name_text(n: Name, mut out: String) -> u64
pub fn encode_query(n: Name, kind: RrType, id: u16, edns: Option[u16], mut out: Bytes) -> u64
pub fn encode_rdata(data: Rdata, mut out: Bytes) -> Result[u64, DnsError]
pub fn decode(message: Bytes) -> Result[Answer, DnsError]
```

## Names

A `Name` holds the uncompressed wire form, length-prefixed labels and the root's zero byte,
with ASCII `A` to `Z` folded to lower case. DNS compares names without regard to ASCII
case ([RFC 4343](https://www.rfc-editor.org/rfc/rfc4343)), so structural `==` on `Name`
is name equality.

- `name(text)` reads dotted text with an optional final dot. Each label is 1 to 63 bytes
  of ASCII letters, digits, `-` and `_`, so `_acme-challenge.example.com` and its kin
  parse. The wire form is at most 255 bytes. `.` alone is the root. Anything else is
  `NameText`. Use A-labels for
  internationalized names; the module does no IDNA mapping.
- `name_text(n, mut out)` appends the labels joined by `.`, without the final dot, the root
  as `.`. A label byte outside letters, digits, `-` and `_` is written `\DDD`, three decimal
  digits ([RFC 1035 §5.1](https://www.rfc-editor.org/rfc/rfc1035#section-5.1)). It returns
  the bytes appended.
- A *host name* is a name whose labels hold only the bytes `name` accepts: ASCII letters,
  digits, `-` and `_`. The root is one. An `MX` exchange and an `SRV` target must be host
  names, on encode and on decode; anything else there is `Host`. Owners and `CNAME`
  targets are not checked, since a DNS label may hold any byte.

## Encoding

`encode_query(n, kind, id, edns, mut out)` appends a 12-byte header (`id`, flags with only
`RD` set, one question, one additional record when `edns` is `Some`, none otherwise),
`n`'s wire form, `kind`'s code (1, 28, 5, 16, 15 or 33) and class `IN` (1). With
`Some(size)` it then appends an `OPT` record (RFC 6891 §6.1.2): owner the root, type 41,
class `size` (the largest UDP payload the requester reassembles), TTL 0 (extended rcode
0, version 0, `DO` clear) and no options, 11 bytes. It returns the bytes appended and
uses no compression. RFC 6891 §6.2.5 reads a size under 512 as 512; the codec writes
`size` as given.

`encode_rdata(data, mut out)` appends `data`'s RDATA and returns the bytes appended:

- `A` its 4 bytes and `AAAA` its 16, high bits first;
- `CNAME` the target's wire form;
- `TXT` each string as a length byte and its bytes;
- `MX` the 16-bit preference and the exchange
  ([RFC 1035 §3.3.9](https://www.rfc-editor.org/rfc/rfc1035#section-3.3.9));
- `SRV` the 16-bit priority, weight and port, then the target
  ([RFC 2782](https://www.rfc-editor.org/rfc/rfc2782)).

Names are written uncompressed; RFC 2782 forbids compressing an `SRV` target. It fails
with `out` unchanged: `Host` for an exchange or target that is not a host name;
`RecordLength` for `TXT` with no strings, a string over 255 bytes, or RDATA over
`MAX_MESSAGE` bytes.

## Decoding

`decode(message)` reads one response to a one-question query. Results in order:

- `TooLarge` past `MAX_MESSAGE` bytes. `Short` under 12 bytes or when a field runs past
  the end.
- `NotResponse` when `QR` is clear or the opcode is not 0.
- `Question` when `QDCOUNT` is not 1, the question's class is not `IN`, or its type is not
  one of `RrType`'s. `Counts` when the counts promise more records than 11 bytes each can
  hold in what is left.
- Names, in every section:
  - a length byte with top bits `01` or `10` is `Label`;
  - a compression pointer must point strictly before its own offset; one at or past it,
    or past the message, is `Pointer`;
  - more than `MAX_POINTERS` pointers in one name is `PointerLimit`;
  - an expanded name over 255 bytes is `NameLength`.

  Because every pointer goes strictly backward, no chain of pointers loops, and one name
  costs at most `MAX_POINTERS` jumps and 255 bytes. 127 is the most labels a 255-byte
  name holds.
- Records, in every section: an `RDLENGTH` past the message is `RecordLength`. In the
  answer section, a record of class `IN` and a type of `RrType` is typed:
  - `A` must be 4 bytes and `AAAA` 16;
  - `CNAME` must be one name that fills its RDATA;
  - `TXT` must be one or more character-strings that fill it exactly
    ([RFC 1035 §3.3.14](https://www.rfc-editor.org/rfc/rfc1035#section-3.3.14));
  - `MX` must be a 16-bit preference and one name that fills the rest;
  - `SRV` must be a 16-bit priority, weight and port and one name that fills the rest.

  Each wrong length is `RecordLength`. The `MX` exchange and the `SRV` target may use
  compression pointers, under the rules above (RFC 1035 allows them in `MX`; RFC 3597 §4
  asks a receiver to accept them in `SRV`), and must be host names, else `Host`. Other
  answer records, and the authority and additional sections, are read for framing and
  names and not returned.
- `OPT` records (type 41, RFC 6891 §6.1): a second one, one outside the additional
  section, or one whose owner is not the root is `Opt`. The one `OPT` record is read for
  framing; its class is the responder's UDP payload size and its TTL's top byte the
  upper 8 bits of the extended rcode. Its options are not read.
- `Trailing` for bytes past the last counted record.
- Otherwise the `Answer`: the header's `id`, `rcode`, `AD` and `TC` bits, the question's
  name and type, the typed answer records in message order, and `payload`, the `OPT`
  record's payload size or `None` without one. With an `OPT` record the `rcode` is 12 bits,
  the `OPT` TTL's top byte above the header's four bits (RFC 6891 §6.1.3), so `BADVERS`
  is `Other(16)`; without one it is the header's four bits.

`decode` checks no question against a query; a transport does that (see `std.doh`). A
non-zero `rcode` is an answer, not an error, so a caller can tell `NxDomain` from a
failed transport.

- **Authority.** None. The module is pure.
- **Charging.** Work is linear in the message: each name costs at most `MAX_POINTERS`
  jumps and 255 bytes, and the message is at most `MAX_MESSAGE` bytes. The answer's
  storage is bounded by the message.
- **Replay.** Pure; recomputed.

## Laws

Cases sit in `core/std/tests/dns.hirsel`.

| Law | Bug it catches | Oracle |
|---|---|---|
| **DN1** compression example | a pointer resolved from the wrong base or a suffix dropped | A response holding the names of the RFC 1035 §4.1.4 figure in its encoding, each the owner of a `CNAME` answer: `F.ISI.ARPA` in full, `FOO` and a pointer to that `F` label, a pointer to that `ARPA` label, and the root as one zero byte. They decode to `f.isi.arpa`, `foo.f.isi.arpa`, `arpa` and the root, values read by hand from the figure. |
| **DN2** TXT strings | character-strings joined, split or truncated | Hand-built answers whose TXT RDATA holds one string, three strings with an empty one among them, and one 255-byte string give exactly those strings. A string whose length runs past RDATA, and RDATA with a byte left after the last string, give `RecordLength`. |
| **DN3** pointer safety | a loop or a forward pointer read, so a decode hangs or reads past the message | A pointer to its own offset, two pointers to each other, a pointer to an offset past the message, and 128 chained backward pointers give `Pointer`, `Pointer`, `Pointer` and `PointerLimit`, each in time linear in the message. |
| **DN4** size limits | a name over 255 bytes or a 64-byte label read | A name built of four 63-byte labels with pointers to them gives `NameLength`; a label length byte of 64 gives `Label`. |
| **DN5** query bytes | a header flag, count or byte order wrong | `encode_query(name("www.example.com"), A, 0, …)` appends the 33 bytes of the RFC 8484 §4.1.1 example query, given below. |
| **DN6** flags and codes | `AD`, `TC` or `rcode` read from the wrong bit | Hand-built headers with each of `AD`, `TC` and rcodes 0 to 5 and 9 set alone give that field alone. |
| **DN7** MX and SRV | a field read at the wrong offset, a pointer in the exchange not followed, or a name compressed or misframed on encode | Captured resolver answers, cross-checked with `dig`, decode to the preferences, priority, weight, port and names `dig` prints. `encode_rdata` of hand-derived `MX` and `SRV` values gives their RFC 1035 §3.3.9 and RFC 2782 layouts byte for byte, the `SRV` one equal to the captured RDATA. |
| **DN8** host names | a non-host exchange or target let through | An `MX` exchange and an `SRV` target with a space in a label decode to `Host`, and `encode_rdata` of such values is `Host` with `out` unchanged. |
| **DN9** EDNS | a missing or misplaced `OPT`, its payload not read, the rcode bits combined wrongly, or a second `OPT` read | `encode_query(name("gmail.com"), Mx, 0x1234, Some(1232), …)` gives the captured query bytes, the RFC 6891 §6.1.2 layout. The captured response reports payload 1232; an answer without `OPT` reports `None`. An `OPT` TTL top byte of 1 beside header rcode 0 gives `Other(16)`, `BADVERS` (RFC 6891 §9). Two `OPT` records, and one in the answer section, are `Opt`. |
| **DN10** name text bounds | the root, an empty or 64-byte label, CR or LF, or a name over 255 wire bytes read wrongly by `name` | `name(".")` is the one zero byte (RFC 1035 §3.1). Three 63-byte labels and a 61-byte one, 253 text bytes, give the 255 wire bytes built by hand, with or without the final dot; a 62-byte last label makes 256, `NameText` (§2.3.4). A 63-byte label is read and a 64-byte one, `a..b`, a label holding CR or LF, and empty text are `NameText`. |
| **DN11** record framing | counts not checked against the bytes left, a wrong-length address read, or a `CNAME` that leaves RDATA bytes behind | `ANCOUNT` 2 beside one 15-byte `A` answer is `Counts`: two records need at least 22 bytes (§4.1.3). `A` RDATA of 3 or 5 bytes and `AAAA` of 4 or 17 are `RecordLength` (§3.4.1, RFC 3596 §2.2); 4 and 16 decode to `10.0.0.1` and `2001:db8::1`, split by hand. A `CNAME` of the root and one more byte, or of a label running past RDATA, is `RecordLength`. |
| **DN12** decode is total | a read past the message on hostile input | Over 512 generated cases, the DN1, DN7 and captured answers and an `AAAA` answer, cut at any length, with up to 8 bytes overwritten and 16 appended, biased to `00`, `c0`, `ff`, `3f` and `40`: `decode` returns, and every name it returns is at most 255 wire bytes (§2.3.4). |
| **DN13** query round trip | `name`, `name_text`, `encode_query` and `decode` disagreeing on a name, a type, an ID or a payload size | Over 256 generated host names of 1 to 5 labels, about half of them near 255 wire bytes: `name` gives the wire form built from the labels, lower-cased (RFC 4343), exactly when it is at most 255 bytes, and `name_text` gives the lower-case text. `encode_query` writes 12 + wire + 4 bytes, plus 11 with an `OPT` (§4.1, RFC 6891 §6.1.2), and with `QR` set `decode` reads back the ID, name, type and payload size and no records. |

The RFC 8484 §4.1.1 query for `www.example.com`, type `A`, with ID 0:

```text
00 00 01 00 00 01 00 00 00 00 00 00 03 77 77 77
07 65 78 61 6d 70 6c 65 03 63 6f 6d 00 00 01 00
01
```

## Open items

- **Asking for `AD`.** Setting `AD` in the query asks a validating resolver to report it
  ([RFC 6840 §5.7](https://www.rfc-editor.org/rfc/rfc6840#section-5.7)). `encode_query`
  sets only `RD`, matching the RFC 8484 example; whether a query sets `AD` is decided
  with the first consumer that reads `authenticated`.
