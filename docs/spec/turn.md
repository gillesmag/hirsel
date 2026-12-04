# TURN, long-term credentials and the TCP fallback

The following editions define the wire formats and procedures used by this profile.

| Standard | Normative sections |
|---|---|
| [STUN, RFC 8489](https://www.rfc-editor.org/rfc/rfc8489) | §§5–6 for messages and transactions, §9 for integrity processing and §9.2 for long-term credentials, §14 for attributes and integrity, §§18.1–18.5 for codepoints and password algorithms |
| [TURN, RFC 8656](https://www.rfc-editor.org/rfc/rfc8656) | §3.1 for transport scope, §§4–6 for discovery, general behavior and allocations, §§7–12 for Allocate, Refresh, permissions, indications and channels, §§17–19 for methods, attributes and errors |
| [Multiplexing, RFC 7983](https://www.rfc-editor.org/rfc/rfc7983#section-7) | §§6–7 for the ChannelData range and first-byte demultiplexing on shared sockets |
| [Base encodings, RFC 4648](https://www.rfc-editor.org/rfc/rfc4648#section-4) | §4 for padded base64 in minted credentials |
| [TURN URIs, RFC 7065](https://www.rfc-editor.org/rfc/rfc7065#section-3) | §3 for the advertised scheme, port and transport |

## TURN

### TURN-1: Scope

`turn@1` provides a sans-I/O client and relay. A client reaches the relay by UDP, TCP
or TLS over TCP. Each allocation has one IPv4 or IPv6 relayed UDP address. TURN-7
defines the answers for other requested transports, address families and port reservations.
The caller opens no DTLS listener.

The relay authenticates time-limited credentials under a deployment master (TURN-5).
It ignores ACCESS-TOKEN. It never sends ALTERNATE-SERVER, SOFTWARE or ICMP attributes
or a 300 response. Both ends ignore received SOFTWARE and ICMP attributes. Only
a 300 response to Allocate or Refresh gives `Rejected(300)`. TURN-6 governs
refusals of CreatePermission and ChannelBind.

Neither `turn` nor its STUN message package `stun_ice` performs I/O or calls
`Foreign`. Callers supply sockets, clocks, randomness, credentials and demultiplexing.
The installed packages support simulation and explicit recording and replay under
[FFI-8](foreign.md).

### TURN-2: The TCP fallback

The relay accepts a plaintext stream. A direct TCP listener reads no PROXY
header and uses the accepted connection's addresses. On the shared TLS port
(TURN-11), the ingress terminates TLS and routes on the TURN hostname in SNI without
requiring ALPN. It binds
[`place.turn.idle_timeout`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L51)
in milliseconds at activation. The exact cross-owner bound with the allocation lifetime
is part of the relay settings below.

[Launch H1](launch.md#the-front-terminates-public-tls) defines the trusted front
and its required PROXY protocol v2 header. A listener configured behind H1 calls
`proxy.accept` before passing bytes to the TURN framer. A refusal closes the
connection. Pass the accepted header's source to `connected` and as every
`Origin.client` on that connection.
Pass its destination as `connected`'s local address. These are the addresses for the
nonce, source limits and mapped-address response in TURN-5 and TURN-7.

### TURN-3: Types

```hirsel signatures turn/turn
pub type Family: key = V4 | V6
pub type Algorithm: key = Md5 | Sha256
pub type Transport: key = Datagram | Stream

pub type Now { mono_ns: u64, unix_s: u64 }

pub type Poll = Send(u64) | WakeAt(u64) | Close(u64) | Idle

pub type TurnError = Config | ClientSetting(ClientSettingsError) | RelaySetting(RelaySettingsError)
    | Clock | Closed(Failure) | NotAllocated | Unpermitted(Addr)
                   | ChannelsFull | StreamsFull | Framing | Wire(stun_ice.Error)
                   | Secret(SecretError) | Mac(MacError) | Capacity(Capacity)
pub type Failure = Local | Rejected(u16) | Timeout | Credentials | Mismatch | Disconnected
```

The caller supplies monotonic nanoseconds for timers and Unix seconds for wall-time
expiry checks. A call with an earlier monotonic time has no effect. Calls that
return a result report `Clock`. The client's `close` returns quietly, and
`relay_poll` returns `WakeAt` with the last accepted monotonic time.
`WakeAt` is an exact deadline without jitter.

A client error from `receive` or `poll` is recoverable for `Capacity`, `Config`,
`Clock`, `NotAllocated`, `Unpermitted`, `ChannelsFull` and `StreamsFull`.
Any other error closes the client. Subsequent calls report `Closed(f)`.
Transient packet refusals are counted discards (TURN-6, TURN-10).

A relay error affects the request and leaves the relay open. `Capacity`, `Clock`
and `Config` reach the caller. A `Secret`, `Mac` or `Wire` failure preserves
the allocations. A failed Allocate consumes no pool address. Before
authentication the failure counts as `malformed` with no reply.
After authentication the relay sends a signed 500 if it has usable signing
authority. Otherwise it counts the request as `malformed` and sends no reply
(RFC 8489 §§6.3, 7.3, 9.2.4).

### TURN-4: The STUN message layer

```hirsel signatures stun_ice/stun_ice
pub type Key = Short(Bytes) | Long(Secret)
pub type Attr { kind: u16, value: Range }
pub type Header { method: u16, class: Class, transaction: Transaction, length: u16 }

pub fn header(packet: Bytes) -> Result[Header, Error]
pub fn attrs(packet: Bytes, mut out: List[Attr]) -> Result[Integrity, Error]
pub fn verify_key(packet: Bytes, key: Key, mut scratch: Bytes) -> Result[Integrity, Error]

pub opaque type Builder
pub fn start(method: u16, class: Class, tx: Transaction, mut out: Bytes) -> Result[Builder, Error]
pub fn add(mut b: Builder, kind: u16, value: Bytes, mut out: Bytes) -> Result[(), Error]
pub fn add_xor_addr(mut b: Builder, kind: u16, a: Addr, mut out: Bytes) -> Result[(), Error]
pub fn add_error(mut b: Builder, code: u16, mut out: Bytes) -> Result[(), Error]
pub fn finish(take b: Builder, integrity: Integrity, key: Key, fingerprint: bool, mut out: Bytes, mut scratch: Bytes) -> Result[u64, Error]
```

`header` reads the RFC 8489 §5 header. `attrs` appends attribute value ranges in
wire order and checks lengths, padding and integrity-trailer order. After
MESSAGE-INTEGRITY it accepts only MESSAGE-INTEGRITY-SHA256 and FINGERPRINT, in
that order if both occur. Only FINGERPRINT may follow MESSAGE-INTEGRITY-SHA256.
Hirsel rejects a misplaced trailer to keep a single accepted attribute order.
RFC 8489 §9 directs receivers to ignore unexpected attributes after integrity. An unknown comprehension-required kind yields
`UnknownRequired(kind)`. TURN-5 specifies when it may receive a 420.

`Key.Short` holds ICE password bytes. `Key.Long` holds the derived `Secret` of
TURN-5. Signing requires `mac`, verification requires `mac` or `verify`.
The MAC input, tag and fingerprint follow RFC 8489 §§14.5–14.7. This profile
uses the full 32-byte SHA-256 tag. Verification selects SHA-256 when present,
otherwise SHA-1. The caller supplies scratch space for long-key integrity.

### TURN-5: Long-term credentials and secrets

The password algorithms are SHA-256 and MD5 (RFC 8489 §18.5.1). The caller
supplies realm and password after OpaqueString processing. Minted credentials
are printable ASCII. [TLS-5](tls.md#tls-5-secrets) owns the secret MAC sinks,
digest derivation, use grants, opacity, charges and recording behavior.

```hirsel signatures turn/turn
pub fn mint(master: Secret, expiry_unix_s: u64, subject: Bytes, mut username: Bytes, mut password: Bytes) -> Result[(), TurnError]
pub fn relay_key(master: Secret, username: Bytes, realm: Bytes, alg: Algorithm) -> Result[Secret, TurnError]
```

A minted username is `expiry ":" subject`. Expiry is a positive decimal Unix
second that fits in `u64`, without leading zeroes. The subject is 1–64 printable
ASCII bytes excluding colon. The password is the padded base64 of
`HMAC-SHA256(master, username)`.

| Holder | Authority and result |
|---|---|
| Signaling | `mint` uses `mac` on the master. Its plaintext output is a bearer password until expiry. An explicit signaling recording contains the raw MAC delivery and discloses every password minted in it. |
| Client with a provisioned password | The client receives a `Secret` with `digest` from a grant or `seal`. It derives the MAC key with the same prefix and suffix and `Raw` encoding. |

The master may have any length. A place combining signaling and relay uses
`mac kdf` and can compute every password and key in plaintext. Its recordings
have signaling sensitivity. Signaling never seals a password it minted.
Credential validity includes Refresh. To serve a session through renewal, the
minted expiry must cover it. An allocation ends within one lifetime of credential expiry.

#### Nonce and source limits

The nonce is the RFC 8489 §9.2 cookie followed by the base64 feature word, the
issue time in hex, and the first 16 bytes of a keyed tag in hex. The issue time
is `floor(mono_ns / 10^6)` encoded as eight big-endian bytes. The tag is
HMAC-SHA256 over those bytes followed by the ingress kind, canonical local
address and canonical client address. TURN-2 supplies both addresses behind H1.
The nonce key has `mac`. A caller can supply it directly or derive it with
`derive_hkdf_sha256(master, "", "hirsel turn nonce", 32, "mac")`.
To verify a nonce, the relay recomputes the HMAC and compares its truncated tag
with the received tag in constant time. Truncation follows RFC 2104 §5.
Verification requires no per-client nonce state.

The feature word advertises Password algorithms and clears Username anonymity
(RFC 8489 §18.1). The stateless relay cannot recover a minted username from
USERHASH. The client sends USERHASH to a server that offers anonymity, using
RFC 8489 §14.4.

A source prefix is an IPv4 /32 or IPv6 /64. An IPv4-mapped address uses its
IPv4 prefix. The relay assigns prefixes to `sources` slots using a fresh random
key per relay. Two prefixes share a slot with probability `1 / sources`.
Prefixes in one slot share its counters. The slot has a UDP challenge counter
and separate key derivation counters for UDP and streams. All reset at each
whole second of monotonic time. A new prefix cannot evict
another prefix's counters. Sharing can cause an earlier refusal, never an extra
admission. Retransmission can retry a discarded request.
Every UDP response before integrity verification, including Binding success,
costs one `challenge_per_s` unit in the source's slot. Exhaustion discards the
request and increments `challenged`. Stream replies spend no challenge budget.
Pre-authentication state is bounded by the source table. Before key selection
the relay scans the wire attributes once and may reread the fixed-size STUN
header (RFC 8489 §§5, 14). A request costs at most one nonce MAC check and one
source counter at this stage. Exhausting the UDP budgets across the source
table leaves established allocations and stream clients able to proceed.

#### Request authentication

Binding returns XOR-MAPPED-ADDRESS without integrity. Indications and ChannelData
carry no request authentication. For other requests, including Refresh, apply
the following order. A challenge carries REALM, a fresh NONCE and
PASSWORD-ALGORITHMS containing SHA-256 then MD5 with no parameters.
RFC 8489 §9.2.4 defines the base exchange.

1. Missing both integrity attributes gives an unsigned 401 challenge.
2. With integrity present, missing a name (USERNAME or USERHASH), REALM or NONCE
   gives an unsigned 400.
3. If both password-algorithm attributes are absent, process the request as MD5.
   Otherwise the request must echo the exact list and select one entry. A missing
   attribute or mismatch gives 400.
4. USERHASH, a username outside the minted grammar, a revoked subject, or an
   expiry outside `unix_s < expiry <= unix_s + credential_max_s` gives a 401
   challenge.
5. A nonce with the wrong tuple or tag, or an issue time in the future, gives
   an unsigned 438 challenge before key derivation. This advances the tuple
   check ahead of RFC 8489 §9.2.4 integrity verification so an unconfirmed source cannot
   consume a derivation. A genuine aged nonce reaches step 8.
6. For the same username on an existing allocation, the password algorithm
   selected in step 3 must match the algorithm fixed at Allocate (TURN-7).
   A mismatch gives a 401 challenge because the algorithm determines the key
   (RFC 8489 §9.2.2). A match uses the held key without derivation. For a new
   key, charge one `derive_per_source_s` unit to the ingress transport's
   derivation counter in the source slot.
   Exhaustion discards the request and increments `throttled`.
7. Bad integrity gives 401 with REALM and NONCE. After successful verification,
   an unknown required attribute gives signed 420 with UNKNOWN-ATTRIBUTES.
8. A nonce whose age is at or beyond `nonce_s` gives a signed 438 with the
   challenge attributes.
9. A different username on an existing allocation gives 441.

For a signed response the relay uses the request's key. If both
password-algorithm attributes were absent at step 3, the relay uses
MESSAGE-INTEGRITY and, once all checks pass, omits REALM, NONCE, USERNAME and
USERHASH. If the request selected an offered algorithm, the relay uses
MESSAGE-INTEGRITY-SHA256 (RFC 8489 §9.2.4).

#### Client authentication

The client's initial request has no integrity. On a 401 with REALM and NONCE the client
derives one key per realm and algorithm and retries once. It prefers SHA-256
when the cookie advertises password algorithms and the list includes it.
Otherwise it uses MD5 when available. Preferring SHA-256 selects the stronger
supported algorithm even when the server lists MD5 first, a departure from
RFC 8489 §9.2.5. Once offered PASSWORD-ALGORITHMS, the client refuses a
downgrade from a selected SHA-256 to MD5 for that server. A second 401 for the
same credentials ends the request with a refusal (TURN-6). A 438 retries with
the new nonce and the same key.

A capacity refusal during derivation leaves the client ready to process the same
401 again and reports `Capacity`. Other secret failures are fatal. The client
checks any integrity attribute supplied in a response, including a 401 or 438.
Replies to a request with integrity must verify except that a 401 or a
pre-verification 438 challenge may be unsigned (RFC 8489 §§9.2.4–9.2.5).
The client counts and discards an unsigned 400 and counts tampered responses.
It discards a bad tag on either transport,
including on a stream, where RFC 8489 §9.2.5 calls for ending the transaction.
A discarded packet leaves the transaction pending for its TURN-6 deadline.

### TURN-6: The client

```hirsel signatures turn/turn
pub type ClientConfig {
    transport: Transport,
    family: Family,
    lifetime_s: u32,
    rto_ms: u32,
    rc: u8,
    rm: u8,
    ti_ms: u32,
    channels: u16,
    payload_max: u32,
    refresh_margin: u64
}
pub type ClientSettings {
    transport: Option[Transport],
    family: Option[Family],
    lifetime_s: Option[u32],
    rto_ms: Option[u32],
    rc: Option[u8],
    rm: Option[u8],
    ti_ms: Option[u32],
    channels: Option[u16],
    payload_max: Option[u32],
    refresh_margin: Option[u64],
}
pub type ClientSettingsError: key = InitialRto | RetryCount | RetryTail | StreamTime | ChannelCount | PayloadMax | RetryDuration | RefreshMargin
pub type ClientState = Allocating | Allocated(Allocation) | Closed(Failure)
pub type Allocation { relayed: Addr, mapped: Addr, expires_ns: u64 }
pub type Received = Data(Addr, stun_ice.Range) | Control | Discarded
pub type ClientDiscards { malformed: u64, stray: u64, tampered: u64, unauthenticated: u64, unbound_channel: u64, refused: u64 }

pub opaque type Client

pub fn client_defaults() -> ClientConfig
pub fn read_client_settings(input: Bytes, limits: std.data.Limits) -> Result[ClientSettings, std.data.Report]
pub fn client_config(settings: ClientSettings) -> ClientConfig
pub fn client(c: ClientConfig, server: Addr, take username: Bytes, take password: Secret) -> Result[Client, TurnError]
pub fn permit(mut c: Client, peer: Addr, now: Now) -> Result[(), TurnError]
pub fn bind(mut c: Client, peer: Addr, now: Now) -> Result[u16, TurnError]
pub fn send_to(mut c: Client, peer: Addr, mut slot: Bytes, lo: u64, hi: u64) -> Result[stun_ice.Range, TurnError]
pub fn receive(mut c: Client, now: Now, r: Random, mut packet: Bytes) -> Result[Received, TurnError]
pub fn poll(mut c: Client, now: Now, r: Random, mut out: Bytes) -> Result[Poll, TurnError]
pub fn close(mut c: Client, now: Now)
pub fn client_state(c: Client) -> ClientState
pub fn client_discards(c: Client) -> ClientDiscards
```

The first `poll` starts Allocate. `receive` accepts one datagram or one complete
TURN-8 frame. `poll` runs due timers. When it returns `Send(n)`, it writes one
request to `out[0..n)`. Otherwise it returns `WakeAt` or `Idle`. Transaction
IDs use the caller's `Random` for the 96-bit transaction width in RFC 8489 §5.
The client retains no random grant.

`permit` names the whole peer address, including the port. A successful
permission covers the IP. `bind` chooses the lowest free number in the RFC 8656
§12 channel range. An expired number remains unavailable through the §12
quarantine. The client uses a Send indication until ChannelBind succeeds.

`send_to` frames `slot[lo..hi)` in place and returns the range to transmit.
Leave `HEADROOM` before the payload and room for up to three pad bytes after it.
Exceeding [`place.turn.client.payload_max`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L23)
gives `Config`.
An IP without an installed permission yields `Unpermitted(peer)` before any
write. A received Data indication or ChannelData message yields
`Data(peer, range)` pointing into the input packet.

RFC 8489 §§6.2.1–6.2.2 use [`place.turn.client.rto_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L18),
[`place.turn.client.rc`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L19),
[`place.turn.client.rm`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L20) and
[`place.turn.client.ti_ms`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L21). Datagram send
number `k`, starting at zero, is due at `(2^k - 1) * rto_ms` after the first
send. After `rc` sends, the final wait is `rm * rto_ms`. A stream transaction
sends once and expires at `ti_ms`. An Allocate or Refresh timeout closes with
`Timeout`. A CreatePermission or ChannelBind timeout drops the affected
permission or channel and leaves the client open.

The client schedules the allocation refresh from receipt of the grant
(RFC 8656 §§3, 8.3). If the granted lifetime exceeds
[`place.turn.refresh_margin`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L24), the
delay is the lifetime minus the margin. Otherwise the delay is half the
granted lifetime. For a wanted permission or channel it refreshes at the
RFC 8656 §9 or §12 lifetime minus the same margin. To close an allocation, `close` sends one
Refresh with LIFETIME zero and enters `Closed(Local)`.

TURN-5 governs credential challenges before the client handles a final error.
For Allocate and Refresh, 437 closes with `Mismatch`, and 441 or a repeated
401 closes with `Credentials`. Other final errors close with `Rejected(code)`.

For CreatePermission and ChannelBind, any final error code counts as a refusal.
A refused CreatePermission drops the IP permission, so `send_to` reports
`Unpermitted(peer)`. A refused ChannelBind lapses the channel and preserves any
live permission for the IP (RFC 8656 §§9, 12.3). With that permission,
`send_to` falls back to a Send indication. If ChannelBind received 403 for a
denied port, the client keeps sending indications to that port and the relay
discards each one as `policy`.

### TURN-7: The relay server

```hirsel signatures turn/turn
pub type Prefix: send { ip: Ip, bits: u8 }
pub type Allow: send { prefix: Prefix, ports_lo: u16, ports_hi: u16 }
pub type PeerPolicy: send { deny: List[Prefix], allow: List[Allow], local: List[Ip] }

pub type RelayConfig: send {
    realm: Bytes,
    lifetime_s: u32,
    lifetime_max_s: u32,
    nonce_s: u32,
    credential_max_s: u32,
    quota: u16,
    permissions: u16,
    channels: u16,
    streams: u32,
    streams_per_source: u16,
    stream_allocate_s: u32,
    sources: u32,
    challenge_per_s: u16,
    derive_per_source_s: u16,
    idle_timeout: u32,
    policy: PeerPolicy
}
pub type RelaySettings: send {
    lifetime_s: Option[u32],
    lifetime_max_s: Option[u32],
    nonce_s: Option[u32],
    credential_max_s: Option[u32],
    quota: Option[u16],
    permissions: Option[u16],
    channels: Option[u16],
    streams: Option[u32],
    streams_per_source: Option[u16],
    allocate_s: Option[u32],
    sources: Option[u32],
    challenge_per_s: Option[u16],
    derive_per_source_s: Option[u16],
    idle_timeout: Option[u32],
}

pub type RelaySettingsError: key = Lifetime | LifetimeMax | NonceLifetime | CredentialLifetime
    | Quota | PermissionCount | BindingCount | StreamCount | SourceStreams | AllocateTime | Sources
    | IdleTimeout | IdleTimeoutBelowLifetimeMax

pub type Ingress: key = Udp(Addr) | Stream(u64)
pub type Origin: key { ingress: Ingress, client: Addr }
pub type Out = ToClient(Origin, stun_ice.Range) | ToPeer(Addr, Addr, stun_ice.Range) | Reply(Origin, u64) | Nothing
pub type RelayDiscards { malformed: u64, no_allocation: u64, no_permission: u64, policy: u64,
                         unbound_channel: u64, reserved_channel: u64, throttled: u64,
                         challenged: u64, oversize: u64, unknown_stream: u64, idle_stream: u64 }
pub type RelayCounts { allocations: u64, permissions: u64, channels: u64, pool_free: u64 }

pub opaque type Relay

pub const HEADROOM: u64 = 48
pub fn relay_defaults(realm: Bytes) -> RelayConfig
pub fn relay(take c: RelayConfig, rnd: Random, take master: Secret, take nonce_key: Secret, take pool: List[Addr]) -> Result[Relay, TurnError]
pub fn from_client(mut r: Relay, now: Now, rnd: Random, o: Origin, mut packet: Bytes, mut out: Bytes) -> Result[Out, TurnError]
pub fn from_peer(mut r: Relay, now: Now, relayed: Addr, peer: Addr, mut slot: Bytes, lo: u64, hi: u64) -> Result[Out, TurnError]
pub fn connected(mut r: Relay, conn: u64, local: Addr, source: Addr, now: Now) -> Result[(), TurnError]
pub fn disconnected(mut r: Relay, conn: u64)
pub fn relay_poll(mut r: Relay, now: Now) -> Poll
pub fn revoke(mut r: Relay, subject: Bytes, until_unix_s: u64, now: Now) -> Result[u64, TurnError]
pub fn relay_discards(r: Relay) -> RelayDiscards noalloc
pub fn relay_counts(r: Relay) -> RelayCounts noalloc
```

#### Settings

The client decodes `turn.ClientSettings` with `read_client_settings` and resolves
its configuration with `client_config` before calling `client`. The open checks
[`place.turn.client.transport`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L15),
[`place.turn.client.family`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L16),
[`place.turn.client.lifetime_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L17)
and [`place.turn.client.channels`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L22)
with its timers and payload limit. A zero requested client lifetime asks for
the server's default. The realm must satisfy the settings table.

| Owner | Setting | Default | Meaning |
|---|---|---|---|
| Relay | `policy.deny`, `policy.allow`, `policy.local` | Empty lists | Operator exclusions, exceptions and host addresses |
| Standalone SFU | Allocation count | Caller supplies | Number of bound relay sockets |
| Local demo and browser fixture | Allocation count | 16 | Pool size supplied to the standalone deployment |

The relay decodes `turn.RelaySettings` with `read_relay_settings` and resolves it
with `relay_config`. `relay` checks the profile before opening. It reserves the
source table, stream tracking and per-address permission and channel tables before
accepting requests. A limit violation returns `RelaySetting`, an unfunded table
returns `Capacity`, and an empty pool, duplicate addresses or invalid peer policy
returns `Config`.

The allocation policy binds
[`place.turn.lifetime_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L38),
[`place.turn.lifetime_max_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L39),
[`place.turn.nonce_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L40),
[`place.turn.credential_max_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L41),
[`place.turn.quota`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L42),
[`place.turn.permissions`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L43)
and [`place.turn.channels`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L44).
The front and authentication gate bind
[`place.turn.streams`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L45),
[`place.turn.streams_per_source`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L46),
[`place.turn.allocate_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L80),
[`place.turn.sources`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L48),
[`place.turn.challenge_per_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L49),
[`place.turn.derive_per_source_s`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L50)
and [`place.turn.idle_timeout`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/relay.hirsel#L51).

The TURN front's exact cross-owner bound is

```text
place.turn.idle_timeout >= 1000 * place.turn.lifetime_max_s
```

`place.turn.idle_timeout` is milliseconds and `place.turn.lifetime_max_s` is seconds.
A shorter front timeout refuses before activation with the typed relation
`IdleTimeoutBelowLifetimeMax`, which names the `place.turn.idle_timeout` /
`place.turn.lifetime_max_s` relation. Equality is the
accepted boundary. RFC 8656 §7 caps the grant at the server's maximum allowed lifetime,
and §8 requires a client preserving the allocation to refresh it before expiry. Under the
[`place.turn.refresh_margin`](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/client.hirsel#L24) rule a
positive grant longer than the margin refreshes at lifetime minus the positive margin,
while a grant at or below the margin refreshes after half its lifetime. Both send times are
strictly before allocation expiry, so a timeout equal to the maximum expiry cannot close
the connection before the refresh send. Conversely, one millisecond below the maximum
lifetime is not enough: an arbitrarily small positive margin can send the refresh less than
one millisecond before expiry.

#### Allocation and refusal order

Before construction, the caller binds every pool address to its own UDP socket
and keeps the address-to-socket mapping. Each allocation takes one free address
of its family using caller randomness. The pool bounds total allocations. On
release the address returns to the tail of the free pool. [NET-15](net.md#net-15-udp-rules)
owns UDP socket authority.

Allocate applies TURN-5 first. The rows below follow RFC 8656 §7.2 in order.
They fix the result when more than one condition applies.

| §7.2 step | Hirsel result |
|---|---|
| 2. Existing allocation on the origin | Same transaction ID returns the existing success with remaining whole seconds rounded down. Otherwise 437. |
| 3. Requested transport | Missing or malformed gives 400. Any protocol other than UDP (17), including TCP, gives 442. |
| 4. DONT-FRAGMENT | 420 with DONT-FRAGMENT in UNKNOWN-ATTRIBUTES. |
| 5. RESERVATION-TOKEN | With EVEN-PORT or either address-family attribute, 400. Otherwise 508. The relay issues no tokens. |
| 6. Both address-family attributes | 400. |
| 7. Requested family | A malformed width gives 400. An unsupported family or a family absent from the pool gives 440. The implicit family is IPv4. |
| 8. EVEN-PORT | A malformed width gives 400. With R set, 400 if ADDITIONAL-ADDRESS-FAMILY is present, otherwise 508. With R clear, require an even port at selection. |
| 9. Additional family | Only IPv6 is valid. Other values or malformed encoding give 400. For IPv6 the relay grants IPv4 only and includes ADDRESS-ERROR-CODE 440 for IPv6. |
| 10. Subject quota | At `quota` return 486, counting all the subject's usernames together. |
| Lifetime and pool selection | A malformed LIFETIME gives 400. No eligible free address gives 508. |

Success uses RFC 8656 §7.2's allocation format with `Origin.client` as the
mapped address. The relay clamps the requested lifetime
to `[lifetime_s, lifetime_max_s]`, or `lifetime_s` when
absent. Allocate fixes the allocation's username, realm, password algorithm
and key through expiry. TURN-5 step 6 governs their use on later requests.

#### Permissions, channels and peer policy

TURN-11 defines the SFU relay plan and admission subject. TURN-9 defines
forwarded revocation.

An authenticated request for an unsupported method gets signed 400. Refresh,
CreatePermission and ChannelBind require an allocation on the origin or return
437. Refresh with a different family gets 443. A malformed LIFETIME or family
attribute gets 400. A zero LIFETIME deletes the allocation and succeeds with zero.

CreatePermission checks the entire request before installing any permission.
Missing or malformed XOR-PEER-ADDRESS gives 400, a different family gives 443,
a policy denial gives 403, and exceeding `permissions` gives 508. Count distinct
IPs, including any already permitted, once each. RFC 8656 §§9–10 define the
IP scope and lifetime.

ChannelBind gives 400 for an invalid number, conflicting number or peer, or a
quarantined pair. A different family gives 443, policy denial 403, and a channel
or permission limit 508. Success refreshes both the channel and its IP permission
under RFC 8656 §12. The relay also enforces the §12 client quarantine on the
server, even for the same expired pair, to keep the binding unavailable for
the whole interval.

An `allow` entry admits a peer when its prefix and inclusive port interval match.
Otherwise the address must be `Public` under [NET-18](net.md#net-18-public-only-connects)
and outside `deny`, `local` and the pool IPs. The caller lists every other host
address in `local`. Prefix lengths must fit the family, host bits must be clear,
and each port interval must be in ascending order.

Match exclusions against both the written address and each embedded IPv4 address
in IPv4-mapped, well-known NAT64, 6to4 and Teredo forms, including both Teredo
addresses. The local-use NAT64 prefix `64:ff9b:1::/48` embeds none. An allow
entry may match an IPv4-mapped address in either form. Other embedded forms
require an allow entry covering the address as written. Apply this policy to
the full peer address on CreatePermission, ChannelBind, Send, ChannelData
and `from_peer`. An IP permission alone cannot open another port.

#### Relaying datagrams

`from_client` consumes one datagram or framed message. `Reply(o, n)` lends
`out[0..n)` for the origin. `ToPeer(relayed, peer, range)` lends the payload in
the input packet for transmission from the bound relayed socket. `Nothing`
means consumed or discarded. Indications and ChannelData with no allocation
receive no reply.

Send needs DATA, XOR-PEER-ADDRESS and a live permission. DONT-FRAGMENT, an
unknown required attribute or a peer in the wrong family counts as `malformed`.
Send never refreshes a permission. ChannelData needs a live binding, a complete
payload and a live IP permission. Discard a reserved number. A datagram whose
first byte is at least 0x50 counts as `reserved_channel`. For both families the relay bounds a forwarded UDP payload by the IPv4 maximum
packet size minus the minimum IPv4 and UDP header sizes. Excess counts as `oversize`, including over a stream.

`from_peer` takes the relayed socket address, peer address and payload range with
TURN-6 headroom and padding space. It frames the result in place and returns
`ToClient(origin, range)`. A bound peer receives ChannelData under RFC 8656
§§12.4–12.7. Other permitted peers receive a Data indication. A payload too
large for the indication's 16-bit length counts as `oversize`. Missing allocation,
missing permission and policy denial each give counted `Nothing`. An established
ChannelData relay path makes zero allocations and zero `Secret` calls per packet.

#### Stream admission and expiry

Call `connected(conn, local, source, now)` once before accepting messages on a
connection. A duplicate ID gives `Config`. Reaching `streams` or
`streams_per_source` gives `StreamsFull` and the caller closes the connection.
The per-source count uses the exact TURN-5 prefix, independent of rate-counter
slot collisions. An unknown connection or mismatching `Origin.client` discards
the message and increments `unknown_stream`.

A stream without an allocation has `stream_allocate_s` from connection admission
or its last allocation's end. Expiry, Refresh with zero lifetime and revocation
each release the address and restart that timer. For expiry, the interval
starts at the actual expiry instant, even if the next call comes later.
`disconnected` deletes the connection and allocation immediately. An unknown
connection ID has no effect.

The relay expires due allocations, permissions, bindings, quarantines and idle
streams before processing new input at that time. It forgets an idle connection
on the first advance at or after its deadline and counts `idle_stream`.
After accepting the clock (TURN-3), `relay_poll` returns pending `Close(conn)`
events before `WakeAt` or `Idle`, in due order and oldest connection first
within a sweep. The caller closes
each connection and polls again. No `disconnected` call is needed for that close.

### TURN-8: Streams, simulation and co-location

```hirsel signatures turn/turn
pub opaque type Framer
pub type Frame = Message(stun_ice.Range) | Pending
pub fn framer() -> Framer noalloc
pub fn frame_next(mut f: Framer, buffer: Bytes) -> Result[Frame, TurnError] noalloc
pub fn frame_consumed(mut f: Framer, mut buffer: Bytes)
```

Use one framer per stream. Append received bytes and call `frame_next` until
`Pending`. A complete frame is a range in the caller's buffer including stream
padding. `frame_consumed` removes the frames handed out. RFC 8489 §5 and RFC 8656
§§12.4–12.6 determine frame sizes. Beyond the consumed prefix, the buffer must hold the larger of
`20 + floor(u16_max / 4) * 4` and `4 + round_up_4(u16_max)` bytes to accept
every legal frame.

First-byte top bits 00 select STUN and 01 select ChannelData. Either other
value gives `Framing` immediately. For STUN, the framer returns `Pending` until
eight bytes are available, then rejects an invalid length alignment or cookie
without waiting for the body. Framing failure is permanent. The caller closes
the socket and calls `disconnected`.

The relay queues no media. If the stream send buffer fills before the first
byte of a message is written, the caller drops the message, counts the drop
and keeps the stream open. If back-pressure prevents completion of a partially
written ChannelData frame, the caller closes the stream and calls
`disconnected`. Dropping the remaining bytes would break framing for the next
message (RFC 8656 §12.5). For UDP the caller's send batch is the queue.
Seeded `std.sim.udp` supplies loss, delay and rebinding. Seeded `std.sim.net`
supplies fragmented or coalesced stream reads and writes. Given the seeds and
inputs, timers and outputs are deterministic.

A co-located SFU runs the relay in its own place. TURN-7 admits the SFU's media
addresses and ports through `allow`. The relay sends from the allocated UDP
socket to the media port. The SFU applies its ordinary ICE and DTLS fingerprint
checks to that source. [RTC-3](webrtc.md) owns demultiplexing and the discard of
TURN traffic on media ports.

The standalone deployment funds the TURN listener and the configured number
of bound UDP relay sockets before starting the pool. Each socket's receive
window uses the configured packet rate and media datagram width plus TURN
framing overhead.

### TURN-9: Revocation

`revoke(r, subject, until_unix_s, now)` requires a TURN-5 subject or returns
`Config`. It advances the clock, ends all the subject's allocations at `now`
and returns their count. Neither direction forwards another packet for them.
A capacity refusal leaves the relay as it was. TURN-7 governs address and
stream release. TURN-5 step 4 refuses the subject until `until_unix_s`.

The caller chooses a deadline covering all credentials it minted for the subject.
Entries expire at their deadline. A restart clears the revoked set. A caller
requiring revocation across restart must retain and reapply outstanding revokes.

SFU signaling forwards a `codec + send` value `RelayRevoke { subject, until_unix_s }`
to the relay place, which applies it with its own clock. The deadline is the
revoke's Unix time plus the TURN-11 plan lifetime. Relay reclamation is outside
the [RTC-7](webrtc.md) acknowledgement condition. The SFU's epoch fence stops
packets on both direct and relayed paths.

### TURN-10: Discards and counters

Every discard increments its cause in `ClientDiscards` or `RelayDiscards`.
Discards produce neither errors nor per-packet logs. `relay_counts` exposes live
allocations, IP permissions, live channel bindings and free pool addresses
to the caller. Quarantined bindings do not count as live.

### TURN-11: What the caller does

The caller binds the client-facing sockets, accepts streams and demultiplexes
shared sockets by RFC 7983 §7. TURN-2 governs the trusted front, TURN-7 owns
pool and connection admission, and TURN-8 owns stream framing and back-pressure.

SFU signaling and relay share a `RelayPlan { realm, lifetime_s, media, host, settings }`.
The relay checks that its credential age covers the minting lifetime and
reserves stream reader tasks using the configured stream count.
`relay_config(plan)` starts with the relay defaults for the realm, sets
`credential_max_s` to the plan lifetime, denies `0.0.0.0/0` and `::/0`, and
sets `allow = media` and `local = host`. Empty media or zero plan lifetime gives
`Config`.

The subject identifies one RTC-8 admission. Encode the 16 incarnation bytes as
lowercase hex, then a hyphen and the decimal peer number. The incarnation
does not repeat across rooms, empty periods or relay restarts, so a revoked
subject cannot name a new admission.

At admission, before any offer, `mint_session` mints the TURN credential with
`expiry = unix_s + plan.lifetime_s` alongside the ICE credentials. The ICE ufrag
and password encode six and eighteen random bytes respectively as unpadded
base64. Signaling supplies the TURN username and password with the ICE server
URLs. Advertise `turn:` for UDP, `turn:` with `transport=tcp` for plain TCP, and
`turns:` for TLS behind the TURN-2 front. A deployment can share the TURN port (3478) for UDP and plain TCP. On
the firewall fallback port (443), plain TCP needs a dedicated address and TLS
uses the H1 front.

The package is `hirsel.ai/turn@1`, published from the
[realtime repository](https://github.com/hirsel-lang/realtime/tree/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn).
