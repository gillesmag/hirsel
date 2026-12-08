# DNS

[API overview](../API.md). [DNS over HTTPS](doh.md).

`std.dns` encodes a DNS query and decodes its answer
([RFC 1035 §4](https://www.rfc-editor.org/rfc/rfc1035#section-4)). It reads name
compression under loop and size limits and types the RDATA of `A`, `AAAA`, `CNAME`,
`TXT`, `MX` and `SRV`. A query can carry an EDNS `OPT` record
([RFC 6891](https://www.rfc-editor.org/rfc/rfc6891)), and an answer reports the
responder's. The codec does no I/O, so any transport can carry its messages.
[`std.doh`](doh.md) is one transport.
The [stub resolver](#resolver) in this module is another: UDP with TCP fallback
([RFC 1035 §4.2](https://www.rfc-editor.org/rfc/rfc1035#section-4.2)).
It validates no DNSSEC: `Answer.authenticated` is the resolver's `AD` bit as sent.

```
pub opaque type RrType: key + send
pub fn rr_type(code: u16) -> Result[RrType, Error]
pub fn type_code(kind: RrType) -> u16
pub type Name: key + send { wire: Bytes }
pub type Rdata: send = A(u32) | Aaaa(u64, u64) | Cname(Name) | Txt(List[Bytes])
    | Mx(preference: u16, exchange: Name) | Srv(priority: u16, weight: u16, port: u16, target: Name)
pub type Record: send { owner: Name, ttl: u32, data: Rdata }
pub type Rcode: key + send = NoError | FormErr | ServFail | NxDomain | NotImp | Refused | Other(u16)
pub type Answer: send { id: u16, rcode: Rcode, authenticated: bool, truncated: bool, name: Name, kind: RrType, records: List[Record], payload: Option[u16] }
pub type Error: send = NameText | Short | TooLarge | Counts | Label | NameLength
    | Pointer | PointerLimit | RecordLength | Trailing | NotResponse | Question | Host | Opt
    | Net(NetError) | Refused(Rcode) | NoServers | Exhausted | Mismatch | MessageLimit
    | CnameLimit | CnameLoop | FrameLength | TruncatedStream | ConfigValue | ResolverLine(u64)
pub const MAX_MESSAGE: u64 = 65535
pub const MAX_POINTERS: u64 = 127
pub fn name(text: String) -> Result[Name, Error]
pub fn name_text(n: Name, mut out: String) -> u64
pub fn encode_query(n: Name, kind: RrType, id: u16, edns: Option[u16], mut out: Bytes) -> u64
pub fn encode_rdata(data: Rdata, mut out: Bytes) -> Result[u64, Error]
pub fn decode(message: Bytes) -> Result[Answer, Error]

pub type WireLimits: key + send { message_bytes: u32, records: u32 }
pub type Section: key + send = AnswerSection | AuthoritySection | AdditionalSection
pub type WireHeader: send { id: u16, rcode: Rcode, authenticated: bool, truncated: bool, name: Name, kind: RrType, payload: Option[u16] }
pub type WireRecord: send { index: u64, section: Section, owner: Name, rr_type: u16, class: u16, ttl: u32 }
pub opaque type WireAnswer: send
pub fn decode_wire(take packet: Bytes, limits: WireLimits) -> Result[WireAnswer, Error]
pub fn wire_header(answer: WireAnswer) -> View[WireHeader] in answer
pub fn wire_count(answer: WireAnswer) -> u64
pub fn wire_record(answer: WireAnswer, i: u64) -> Option[WireRecord]
pub fn wire_data(answer: WireAnswer, i: u64) -> Option[View[Bytes]] in answer
pub fn wire_name(answer: WireAnswer, i: u64, relative: u32) -> Result[(Name, u32), Error]

pub type Config: send { servers: List[Addr], attempts: u8, attempt_ns: u64, udp_payload: u16, cname_chain_max: u64 }
pub fn defaults(take servers: List[Addr]) -> Config
pub fn parse_resolv_conf(b: Bytes) -> Result[Config, Error]
pub fn exchange_udp(n: Net, server: Addr, body: Bytes, mut reply: Bytes, until: Until) -> Result[u64, Error] waits
pub fn exchange_tcp(n: Net, server: Addr, body: Bytes, mut reply: Bytes, until: Until) -> Result[u64, Error] waits
pub fn query(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, kind: RrType, deadline_ns: u64) -> Result[Answer, Error] waits
pub fn query_wire(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, kind: RrType, limits: WireLimits, deadline_ns: u64) -> Result[WireAnswer, Error] waits
pub fn a(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, deadline_ns: u64) -> Result[List[u32], Error] waits
pub fn aaaa(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, deadline_ns: u64) -> Result[List[(u64, u64)], Error] waits
pub fn mx(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, deadline_ns: u64) -> Result[List[(u16, Name)], Error] waits
pub fn txt(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, deadline_ns: u64) -> Result[List[Bytes], Error] waits
pub fn srv(n: Net, r: Random, clock: Clock, cfg: Config, qname: Name, deadline_ns: u64, mut rng: rand.Pcg) -> Result[List[(u16, u16, u16, Name)], Error] waits
```

`Error` is the module's one error type.
The codec gives the variants from `NameText` to `Opt`, plus `ConfigValue` and `MessageLimit` for wire limits.

## Question types

Use `A_TYPE`, `AAAA_TYPE`, `CNAME_TYPE`, `TXT_TYPE`, `MX_TYPE` and `SRV_TYPE` for the
six named types, or `rr_type(code)` for any other ordinary 16-bit type, including
unknown and private-use codes. `type_code` returns the number. Code 0, OPT (41),
249 through 255 (including transfer and ANY), and 65535 are not supported questions:
`rr_type` returns `Question`. All questions are class `IN` and opcode QUERY.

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
`n`'s wire form, `kind`'s 16-bit wire code and class `IN` (1). With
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
- `Question` when `QDCOUNT` is not 1, the question's class is not `IN`, or `rr_type`
  rejects its type. `Counts` when there are fewer than 11 remaining bytes per claimed record.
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
  answer section, a class `IN` record of one of the six supported RDATA types is typed:
  - `A` must be 4 bytes and `AAAA` 16;
  - `CNAME` must be one name that fills its RDATA;
  - `TXT` must be one or more character-strings that fill it exactly
    ([RFC 1035 §3.3.14](https://www.rfc-editor.org/rfc/rfc1035#section-3.3.14));
  - `MX` must be a 16-bit preference and one name that fills the rest;
  - `SRV` must be a 16-bit priority, weight and port and one name that fills the rest.

  Each wrong length is `RecordLength`. The `MX` exchange and the `SRV` target may use
  compression pointers, under the rules above (RFC 1035 allows them in `MX`; RFC 3597 §4
  asks a receiver to accept them in `SRV`), and must be host names, else `Host`. Other
  answer records, and the authority and additional sections, are checked for framing
  and owner names but omitted from the typed projection.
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

### Packet-backed answers

`decode_wire` uses the same validation as `decode` and takes ownership of the packet.
It refuses `message_bytes` outside 12–65535 with `ConfigValue`, and a packet or record
count beyond the requested limits with `MessageLimit`. The physical count check runs
before the record-limit check or any index allocation. The limit counts all three
sections and OPT; zero allows no records.

`wire_header` exposes response metadata, including the echoed question and optional
EDNS payload. `wire_count` and `wire_record` enumerate ordinary records in packet
order, including non-IN records and records in authority and additional sections.
OPT is metadata only. The index stores offsets, not expanded owners or copies of
RDATA. `wire_record` expands an owner on access. `wire_data` borrows the exact RDATA
bytes, including any compression pointers. Both return `None` past the index.

`wire_name` reads a name from a relative RDATA byte offset and returns the next
relative byte. The in-place bytes must fit inside the record (`RecordLength`);
a backward pointer can resolve anywhere earlier in the packet. Opaque RDATA is not
otherwise interpreted as names.

- **Authority.** None. The codec is pure.
- **Charging.** Work is linear in the message: each name costs at most `MAX_POINTERS`
  jumps and 255 bytes, and the message is at most `MAX_MESSAGE` bytes. The answer's
  storage is bounded by the message.
- **Replay.** Pure; recomputed.

## Resolver

### Configuration

`defaults(servers)` gives two attempts per server.
Each attempt lasts five seconds.
The EDNS payload is 1232 bytes.
A CNAME chain may have sixteen links.
`query` refuses a `udp_payload` under 512 or a zero `attempt_ns` with `ConfigValue`.

`parse_resolv_conf` reads
[resolv.conf(5)](https://man7.org/linux/man-pages/man5/resolv.conf.5.html) bytes.
It is pure; the caller reads the file with its own directory grant.
It starts from `defaults` with no servers.
Lines end at LF.
`#` and `;` start a comment that runs to the end of the line.
Space, tab and CR separate words.

- `nameserver ADDRESS` appends `ADDRESS` at port 53, keeping the file's order.
  `ADDRESS` is an IPv4 or IPv6 literal, read by `net.parse_ip`.
  A missing address, an invalid one, or a further word is `ResolverLine(n)`.
- `options timeout:N` sets `attempt_ns` to `N` seconds.
- `options attempts:N` sets `attempts` to `N`, at most 255.
- `N` must be a positive decimal.
  Any other value is `ResolverLine(n)`.
- Other directives and options are skipped.

`n` counts lines from 1.

### Query

`query_wire` encodes one question with an `OPT` record that advertises `udp_payload`.
Each UDP attempt draws a fresh ID from `r`.
An attempt ends at the earlier of `attempt_ns` from its start and `deadline_ns`.
It accepts only a response from the queried server whose ID, canonical name, and
numeric type and IN class match the question ([RFC 1035 §7.3](https://www.rfc-editor.org/rfc/rfc1035#section-7.3)).
A matching reply above the caller's byte or record limit is `MessageLimit`.
Unmatched datagrams are ignored, including a clipped datagram whose full echoed
question cannot be checked. At `deadline_ns` the query fails with `Exhausted`.
`query` uses the same path with `DEFAULT_WIRE_LIMITS` and projects the typed records.

Each step follows from the last outcome:

- The first attempt goes over UDP to the first server.
  No servers is `NoServers`, and zero attempts is `Exhausted`.
- An attempt timeout, or a transport error other than `Denied` or `Aborted`, retries.
  Each server gets `attempts` tries in order.
  After the last server the query fails with `Exhausted`.
- `Denied` and `Aborted` end the query with `Net`.
- Malformed UDP datagrams are ignored; a malformed TCP reply ends the query with its framing or DNS error.
- A decoded TCP reply whose ID, name or type differs from the question is `Mismatch`.
- A truncated reply asks the same server again over TCP.
  A truncated TCP reply is `FrameLength`.
- `SERVFAIL` and `REFUSED` move to the next server.
- `NOERROR` is the answer when its CNAME chain is well formed.
- `NXDOMAIN` is the answer.
- Any other rcode is `Refused(rcode)`.

`a`, `aaaa`, `mx`, `txt` and `srv` follow the answer's CNAME chain from `qname`.
A record visited twice on the chain is `CnameLoop`.
A chain longer than `cname_chain_max` links is `CnameLimit`.
They keep the records of the requested type owned by the chain's last name.
A non-`NoError` answer gives an empty list.
`mx` orders by preference.
`txt` joins each record's strings.
`srv` orders by priority, then by weight, with `rng` drawing the weighted order of [RFC 2782](https://www.rfc-editor.org/rfc/rfc2782).

### Raw exchanges

`exchange_udp` sends one datagram and appends one complete datagram from the same peer.
A `reply` with no spare capacity, or more than 65535 bytes of it, is `MessageLimit`.
`exchange_tcp` sends one query with its two-byte length prefix ([RFC 1035 §4.2.2](https://www.rfc-editor.org/rfc/rfc1035#section-4.2.2)).
It appends one framed reply within `reply`'s spare capacity.
A zero length, or a length past that capacity, is `FrameLength`.
A stream that ends inside a frame is `TruncatedStream`.
Each returns the bytes appended.

### Resolver authority and charging

- **Authority.** The exchanges reach only `Net`.
  A `Net` needs `UdpSend` and `Connect` rules for each server's address and port 53.
  Queries and the typed helpers also read `Clock` and draw from `Random`.
- **Charging.** A UDP reply buffer of `min(udp_payload, limits.message_bytes)` bytes
  is admitted per attempt. TCP refuses an over-limit length prefix before reading
  its body. `DEFAULT_WIRE_LIMITS` fits any physically possible DNS message.
- **Out of scope.** The resolver does no caching, search-list expansion or IDNA conversion.

## Laws

Codec cases sit in `core/std/tests/dns.hirsel`.
DR1 to DR3 sit in `core/std/tests/dns_plan_internal.hirsel`, a test of the module's private retry plan.
DR4 to DR8 sit in `core/std/tests/dns_resolver.hirsel`. The packet-backed laws in
`core/std/tests/dns_interop.hirsel` exercise opaque records, RDATA-relative name
access, and byte and record limits.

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

| **DR1** truncation and rcode | a TC answer sent to another server, SERVFAIL retried on the same server, or NXDOMAIN reported as a failure | TC gives TCP to server 0, then SERVFAIL gives UDP to server 1, then NXDOMAIN is the answer (RFC 1035 §4.1.1). |
| **DR2** attempt budget | a server tried too often or skipped | Two servers with two attempts give UDP to 0, 0, 1 and 1, then `Exhausted`. |
| **DR3** CNAME budget | a chain past `cname_chain_max` accepted | With a zero budget, `x CNAME y`, `y A 192.0.2.1` is `CnameLimit`. |
| **DR4** resolv.conf order and bounds | servers reordered, the default port lost, comments read, or an option past `u8` accepted | Two `nameserver` lines with comments, CR and tabs give `192.0.2.1:53` then `[2001:db8::53]:53`; `timeout:4` gives 4,000,000,000 ns; `attempts:256` is `ResolverLine(2)`. |
| **DR5** reply binding | an answer from another address, another ID, another question, or without `QR` accepted | A server sends four such datagrams, then the answer; `query` returns the fifth (RFC 1035 §7.3). |
| **DR6** deadline under loss | a query that outlives its deadline or stops early under loss, reordering and duplication | Over seeds 0 to 15 of the simulated UDP link, `query` answers by 250 ns or ends `Exhausted` exactly at 250 ns. |
| **DR7** TCP framing | a frame read across fragment boundaries wrongly, or a bad length accepted | A reply split into one-byte fragments reads whole; a zero length and an over-capacity length are `FrameLength` (RFC 1035 §4.2.2). |
| **DR8** wire query | transaction mismatch, TC delivered without TCP, or a byte budget ignored | A loopback peer checks the literal PTR question on both transports. Wrong peer, ID, name, type and class do not satisfy the query; exact-limit TCP succeeds, while oversized UDP and an oversized TCP prefix refuse. |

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
