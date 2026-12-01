# DNS messages

[API overview](../API.md). [DNS over HTTPS](doh.md).

`std.dns` encodes a DNS query and decodes its answer
([RFC 1035 §4](https://www.rfc-editor.org/rfc/rfc1035#section-4)). It reads name
compression under loop and size limits and types the RDATA of `A`, `AAAA`, `CNAME` and
`TXT`. It does no I/O, so any transport can carry its messages; [`std.doh`](doh.md) is
one. It validates no DNSSEC: `Answer.authenticated` is the resolver's `AD` bit as sent.

```
pub type RrType: key + send = A | Aaaa | Cname | Txt
pub type Name: key + send { wire: Bytes }
pub type Rdata: send = A(u32) | Aaaa(u64, u64) | Cname(Name) | Txt(List[Bytes])
pub type Record: send { owner: Name, ttl: u32, data: Rdata }
pub type Rcode: key + send = NoError | FormErr | ServFail | NxDomain | NotImp | Refused | Other(u8)
pub type Answer: send { id: u16, rcode: Rcode, authenticated: bool, truncated: bool, name: Name, kind: RrType, records: List[Record] }
pub type DnsError: key + send = NameText | Short | TooLarge | Counts | Label | NameLength
    | Pointer | PointerLimit | RecordLength | Trailing | NotResponse | Question
pub const MAX_MESSAGE: u64 = 65535
pub const MAX_POINTERS: u64 = 127
pub fn name(text: String) -> Result[Name, DnsError]
pub fn name_text(n: Name, mut out: String) -> u64
pub fn encode_query(n: Name, kind: RrType, id: u16, mut out: Bytes) -> u64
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

## Encoding

`encode_query(n, kind, id, mut out)` appends a 12-byte header (`id`, flags with only `RD`
set, one question, no other records), `n`'s wire form, `kind`'s code (1, 28, 5 or 16) and
class `IN` (1), and returns the bytes appended. It uses no compression and adds no EDNS
`OPT` record.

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
    ([RFC 1035 §3.3.14](https://www.rfc-editor.org/rfc/rfc1035#section-3.3.14)).

  Each wrong length is `RecordLength`. Other answer records, and the authority and
  additional sections, are read for framing and names and not returned; an `OPT` record
  is one of them.
- `Trailing` for bytes past the last counted record.
- Otherwise the `Answer`: the header's `id`, `rcode`, `AD` and `TC` bits, the question's
  name and type, and the typed answer records in message order. An `rcode` past 15 needs
  EDNS, which this codec does not send, so the header's four bits are the whole code.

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

The RFC 8484 §4.1.1 query for `www.example.com`, type `A`, with ID 0:

```text
00 00 01 00 00 01 00 00 00 00 00 00 03 77 77 77
07 65 78 61 6d 70 6c 65 03 63 6f 6d 00 00 01 00
01
```

## Open items

- **One DNS codec.** The published package `hirsel.ai/dns` carries its own RFC 1035
  codec, with EDNS0 queries, more record types and a UDP and TCP resolver. With
  `std.dns` in place that codec is a second implementation of the same format. Its
  message, name and RDATA modules rebase on `std.dns`, which gains the record types and
  the EDNS `OPT` encoding they need, and the package keeps its resolver plan and
  `resolv.conf` reader.
- **Asking for `AD`.** Setting `AD` in the query asks a validating resolver to report it
  ([RFC 6840 §5.7](https://www.rfc-editor.org/rfc/rfc6840#section-5.7)). `encode_query`
  sets only `RD`, matching the RFC 8484 example; whether a query sets `AD` is decided
  with the first consumer that reads `authenticated`.
