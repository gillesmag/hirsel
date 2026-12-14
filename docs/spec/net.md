# Net sockets

This chapter defines sockets, addresses and deadlines, and the `Net` grant that limits
where a program may connect and listen.

`Socket`, `ReadHalf`, `WriteHalf` and `Listener` are mechanical resources of
logical size 8. They are `send`, move-only and never `shareable`.
`Ip = V4(u8, u8, u8, u8) | V6(u16, u16, u16, u16, u16, u16, u16, u16)`
stores IPv4 octets or IPv6 groups in network order, most significant first.
`Addr { ip: Ip, port: u16 }` has no resolver or scope id.
`Ip` and `Addr` are `codec + key` and `AddressClass` is `codec`, so a program can store an
address ([SEM-10](semantics.md#sem-10-codecs)); sockets and every other net resource never are.
`Until = Never | At(Clock, u64)` names an absolute monotonic deadline.

### NET-1: Socket operation declarations

Core declares `host.connect`, `host.connect_with`, `host.listen`, `host.listen_with`,
`host.tcp_set_option`, `host.tcp_quick_ack`, `host.accept`, `host.recv_bounded`,
`host.recv_stamped`, `host.recv_ready` and `host.send_pair`, alongside `net.tcp_defaults`,
`net.tcp_options`, `net.info`, `net.read_info` and `net.write_info`. Each I/O and query
operation is `waits`. Run `hirsel inspect --core --interface` for their full signatures.

```hirsel signatures core/host
pub fn connect(n: Net, a: Addr, until: Until) -> Result[Socket, NetError] waits
pub fn connect_with(n: Net, a: Addr, opts: TcpOptions, until: Until) -> Result[Socket, NetError] waits
pub fn listen(n: Net, a: Addr, backlog: u16) -> Result[(Listener, Addr), NetError] waits
pub fn listen_with(n: Net, a: Addr, backlog: u16, opts: TcpOptions) -> Result[(Listener, Addr), NetError] waits
pub fn tcp_set_option(mut s: Socket, opt: TcpOptionUpdate) -> Result[(), NetError] waits
pub fn tcp_quick_ack(mut r: ReadHalf) -> Result[(), NetError] waits
pub fn accept(mut l: Listener, until: Until) -> Result[(Socket, Addr), NetError] waits
pub fn recv_bounded(mut r: ReadHalf, mut buf: Bytes, max_receive: u64, until: Until) -> Result[u64, NetError] waits
pub fn recv_stamped(mut r: ReadHalf, mut buf: Bytes, max_receive: u64, until: Until) -> Result[(u64, Option[RxStamp]), NetError] waits
pub fn recv_ready(mut r: ReadHalf, until: Until) -> Result[(), NetError] waits
pub fn send_pair(mut w: WriteHalf, prefix: Bytes, tail: Bytes, until: Until) -> Result[u64, NetError] waits
```

```hirsel signatures core/net
pub fn tcp_defaults() -> TcpOptions noalloc
pub fn tcp_options(s: Socket) -> Result[TcpEffectiveOptions, NetError] waits noalloc
pub fn info(s: Socket) -> Result[TcpInfo, NetError] waits noalloc
pub fn read_info(r: ReadHalf) -> Result[TcpInfo, NetError] waits noalloc
pub fn write_info(w: WriteHalf) -> Result[TcpInfo, NetError] waits noalloc
```

Receive appends at most `max_receive` bytes and cannot exceed the caller's
spare capacity. Send attempts the concatenation of its two borrowed slices
and returns the number of prefix bytes committed across both. Each operation
keeps one absolute deadline through readiness retries.

`recv_ready` waits, with no buffer and no capacity, until the next receive on the half
would not wait: bytes are buffered, the peer has ended its write side, or the half has an
error. End and error count as ready, so a wait on an ended half returns `Ok(())` at once.
It consumes nothing. A host may report readiness early, so the next receive can still
time out when its own deadline is reached; a caller treats that receive's `TimedOut` before
its overall deadline as stale readiness and waits again. An error may surface either from
the wait or from the next receive. The wait returns `TimedOut` at its deadline and is a
cancellation point ([CONC-7](tasks.md#conc-7-cancellation-points)). On a TLS stream it is
ready when decrypted plaintext is buffered, the peer has sent `close_notify`, or the
stream has an error. On a pipe served by an Exec port, which has no readiness call, it is
ready at once and the next receive waits.

An address argument outside the grant returns `Denied` before issue.
`listen` and `listen_with` take a backlog, with no `Until` parameter.
`NetError = Denied | Refused | Unreachable | InUse | Reset | TimedOut | Aborted | Other(u32) | Tls(TlsFailure) | BoundNotListening(u32) | Oversize(max: u32) | Exhausted`.
[TLS-1](tls.md#tls-1-client-handshake) defines `Tls`. On a TLS stream, receive and send
move plaintext ([TLS-2](tls.md#tls-2-plaintext-on-a-tls-stream)).

`host.connect` and `host.listen` are convenience wrappers that delegate directly to
`host.connect_with` and `host.listen_with` with `net.tcp_defaults()`. There are no hidden
per-path host TCP defaults: the native host keeps only mandatory security and addressing
invariants (`IPV6_V6ONLY = 1` on IPv6 sockets, `SO_REUSEADDR = 1` on listeners, and
`SO_NOSIGPIPE = 1` on Darwin). Every caller-visible TCP option—including `nodelay` and
`notsent_lowat`—is governed solely by `TcpOptions` and `host.tcp_set_option`.

`host.accept` and `host.accept_unix` return `Exhausted` when the host has no descriptor,
memory, or `host.tcp.kernel_bytes` allowance for the next connection (`EMFILE`, `ENFILE`,
`ENOBUFS`, `ENOMEM`, or an unfunded `TcpKernelCharge`); the listener and its queue are
unchanged, and a caller backs off and accepts again. An error that belongs to one queued
connection is not the listener's: a peer that aborted before it was taken, a pending
network error the kernel passes through accept (on Linux `ENETDOWN`, `EPROTO`,
`ENOPROTOOPT`, `EHOSTDOWN`, `ENONET`, `EHOSTUNREACH`, `EOPNOTSUPP`, `ENETUNREACH`, and a
firewall's `EPERM`), or a per-peer socket option failure other than `Exhausted` or
`Other(net.OPTION_UNSUPPORTED)`. The host drops that connection and takes the next one in
the same call. One call absorbs a bounded run of such errors; past it, the call returns the
last one with its ordinary meaning, and the next call tries the queue again before it waits.

`net.local_addr(s: Socket)` and `net.peer_addr(s: Socket)` return the local and
remote TCP endpoints. `net.listener_addr(l: Listener)` returns the bound TCP
endpoint. The queries borrow the resource and return `Result[Addr, NetError]`.
They `waits` because a served Net can supply the answer. A native TCP query
reads the socket's address without waiting for network I/O.

### NET-1a: Socket option, allowance, timestamp and info contract

TCP (`TcpOptions`) and UDP (`UdpOptions`, [NET-16](#net-16-udp-groups)) share one unified
option and allowance contract under `Net`. No separate `Sys` or `LowLevel` capability is
minted: every socket option lives under `Net`, absolute kernel timestamps additionally
require presenting a `Clock` capability (`Stamps`), and host CPU/NIC resources
(`busy_poll_us`, `hw_timestamps`) are bounded by default-zero host allowances.

**Portable error constants.** Module `net` defines two OS-independent `NetError::Other(u32)`
codes:

- `net.OPTION_UNSUPPORTED` (`0x40000002`): the host OS kernel, NIC driver, socket kind, or
  provider does not support the requested option, timestamp domain, or `net.info` query.
- `net.RECORDING_UNSUPPORTED` (`0x40000003`): `G-134` fail-closed gate—non-default socket
  options, live option updates, option readback, stamped I/O, and `net.info` fail closed
  under active tape recording until dedicated tape frames land.

**TCP options and canonical default.**

```hirsel core
pub type TcpKeepalive: codec + key { idle_s: u32, interval_s: u32, count: u32 }
pub type TimestampDomain: codec + key = Software | Hardware
pub type StampQuality: codec + key = Exact | Coalesced | Unavailable
pub type TimestampMask: codec + key { rx: bool, tx_sched: bool, tx_sw: bool, tx_hw: bool, tx_ack: bool }
pub type TimestampConfig: codec + key { domain: TimestampDomain, mask: TimestampMask }
pub type Stamps { clock: Clock, domain: TimestampDomain, mask: TimestampMask }
pub type TcpOptions {
    nodelay: bool,
    quick_ack: bool,
    keepalive: Option[TcpKeepalive],
    user_timeout_ms: u32,
    notsent_lowat: u32,
    recv_bytes: u32,
    send_bytes: u32,
    busy_poll_us: u32,
    stamps: Option[Stamps]
}
pub type TcpOptionUpdate: codec + key = Nodelay(bool) | QuickAck | Keepalive(Option[TcpKeepalive]) | UserTimeoutMs(u32) | NotsentLowat(u32)
pub type TcpEffectiveOptions: codec + key {
    nodelay: bool,
    quick_ack_supported: bool,
    keepalive: Option[TcpKeepalive],
    user_timeout_ms: u32,
    notsent_lowat: u32,
    recv_bytes_requested: u32,
    recv_bytes_actual: u32,
    send_bytes_requested: u32,
    send_bytes_actual: u32,
    busy_poll_us: u32,
    stamps: Option[TimestampConfig]
}
```

`net.tcp_defaults()` returns `TcpOptions` with `nodelay: true`, `quick_ack: false`,
`keepalive: None`, `user_timeout_ms: 0`, `notsent_lowat: 0`, `recv_bytes: 0`,
`send_bytes: 0`, `busy_poll_us: 0`, and `stamps: None`. Servers that want low-latency
write pacing (such as Runner HTTP/TLS fronts) explicitly pass `notsent_lowat: 16384` in
`host.listen_with` rather than relying on a hidden handshake side effect.

- **Semantic vs. timing options.** `keepalive`, `user_timeout_ms`, `notsent_lowat`,
  `recv_bytes`, `send_bytes`, and `stamps` are **semantic** (they affect observable errors,
  readiness backpressure, or delivered data) and are simulated directly on virtual time in
  `std.sim.net` and `WorldSimNet`. `nodelay`, `quick_ack`, and `busy_poll_us` are **timing**
  options; they are validated against allowances, `SocketCeiling`, and OS support on every
  provider identically.
- **Creation-only vs. live updates.** Buffer sizes (`recv_bytes`, `send_bytes`),
  `busy_poll_us`, and `stamps` are creation-only (so RFC 7323 window scaling, kernel-byte
  allowances, and `OPT_ID` byte cursors stay consistent from SYN/SYN-ACK). `host.tcp_set_option`
  applies single-field atomic live updates (`Nodelay`, `QuickAck`, `Keepalive`,
  `UserTimeoutMs`, `NotsentLowat`) on an already-connected plain TCP socket, and
  `host.tcp_quick_ack` re-arms one-shot `TCP_QUICKACK` on a split `ReadHalf` without
  rejoining. `net.tcp_options(s)` returns exact `getsockopt` readback in `TcpEffectiveOptions`.

**Canonical refusal matrix (validate before issue; refuse, never clamp).**

| Failure cause | Exact `NetError` | Side effects |
|---|---|---|
| Invalid scalar option (`> i32::MAX`, zero keepalive field, empty `TimestampMask`, `tx_hw` with `Software`, `tx_ack` on UDP, `recv_stamped` on unstamped socket) | `Other(22)` (`EINVAL`) | Checked before issue; zero descriptor created, zero allowance reserved. |
| Disallowed by narrowed `Net` grant (`Rule::SocketCeiling`) | `Denied` | Checked before issue; counted as capability denial; zero host effect. |
| Active tape recording on any non-default P3 option, live update, readback, stamped I/O, or `net.info` (`G-134`) | `Other(net.RECORDING_UNSUPPORTED)` | Checked before issue; zero descriptor created, zero host I/O; tape format stays untouched. |
| Exceeds `host.tcp.kernel_bytes` / `host.udp.kernel_bytes`, `host.net.busy_poll_us` (default `0`), `host.net.hw_timestamps` (default `false`), kernel ceiling clamp (`SO_RCVBUF`/`SO_SNDBUF` readback `< 2 × req` on Linux or `< req` on Darwin, `SO_BUSY_POLL` short readback or `EPERM`), or FD exhaustion | `Exhausted` | Descriptor closed and any partial reservation refunded atomically before returning. |
| Unsupported on host OS/kernel/NIC or socket kind (`quick_ack`, `user_timeout_ms`, `busy_poll_us`, TCP `stamps` on Darwin; `Hardware` PHC absent; `net.info` on Unix stream / Exec pipe; TLS on a stamped socket) | `Other(net.OPTION_UNSUPPORTED)` | Descriptor closed (for open ops) or socket left unchanged (for live ops). |

**Host allowances and lifecycle.**

- [`host.tcp.kernel_bytes`](../operator-settings.md#host-tcp-kernel-bytes) (default 2 GiB)
  and [`host.udp.kernel_bytes`](../operator-settings.md#host-udp-kernel-bytes) (default 64 MiB)
  bound process-wide nominal kernel buffer reservations. Default buffers (`0`) reserve the
  host default observed at first native open; nonzero sizes reserve the requested nominal
  bytes before `connect()`/`bind()`/`listen()`. `SO_RCVBUF` and `SO_SNDBUF` are read back via
  `getsockopt` and refused with `Exhausted` if clamped below `2 × requested` on Linux or
  `requested` on Darwin.
- [`host.net.busy_poll_us`](../operator-settings.md#host-net-busy-poll-us) defaults to `0`
  (accepts `0..=50_000`; values above `50_000` refuse startup). Any request with
  `busy_poll_us > host.net.busy_poll_us` returns `Exhausted`.
- [`host.net.hw_timestamps`](../operator-settings.md#host-net-hw-timestamps) defaults to
  `false`. When `false`, any `TimestampDomain::Hardware` request returns `Exhausted`.
- **Listener inheritance and crossing.** A `Listener` stores its `TcpOptions` (and any
  `Stamps` clock binding) and applies them to every accepted socket, taking a separate
  `TcpKernelCharge` per accepted connection. Inherited `LISTEN_FDS` ([NET-6](#net-6-network-rules))
  verifies existing buffer readback satisfies any nonzero requested sizes before adopting the
  descriptor. Crossing a plain `Socket` or `Listener` between units transfers its options,
  timestamp binding, and `TcpKernelCharge` in O(1); the charge is refunded once when the final
  owner closes the socket.

**Explicit keep-outs.** `SO_REUSEPORT` is excluded from both `TcpOptions` and `UdpOptions`
because it breaks endpoint exclusivity across same-UID processes; Hirsel achieves multi-core
scaling via cross-unit `Listener`/`Socket` transfer (`CrossedSocket`) and zero-downtime
restarts via launcher-brokered `LISTEN_FDS` ([NET-6](#net-6-network-rules)). `TCP_CORK` is
excluded because it introduces hidden 200 ms cross-call kernel stall state; callers use
vectored `host.send_pair(prefix, tail)` and explicit `nodelay: false`.

**`Clock`-gated RX/TX kernel timestamps.**

```hirsel core
pub type RxStamp: codec + key { domain: TimestampDomain, quality: StampQuality, ns: u64 }
pub type TxStage: codec + key = Sched | Software | Hardware | Ack
pub type TxStamp: codec + key { key: u64, seq: u32, stage: TxStage, domain: TimestampDomain, ns: u64 }
```

Constructing `Stamps` requires presenting a `Clock` capability, so a component without `Clock`
cannot manufacture wall or hardware time out of `Net`. Domains are never silently mixed or
downgraded:

- `TimestampDomain::Software` reads Linux `scm_timestamping.ts[0]` (`CLOCK_REALTIME` Unix
  nanoseconds; subject to wall-clock steps, not monotonic).
- `TimestampDomain::Hardware` reads Linux `scm_timestamping.ts[2]` (raw NIC PHC nanoseconds,
  an independent clock domain not comparable to `host.mono_ns` or `host.wall_ms` without
  external calibration). If `ts[2]` is zero (for example on loopback), RX reports
  `RxStamp { domain: Hardware, quality: Unavailable, ns: 0 }` rather than falling back to
  `ts[0]`. Even on a `Hardware`-configured socket, kernel `TX_SCHED` and `TX_ACK` completions
  carry `domain: Software`.
- **Linux mechanics.** Creation sets `SOF_TIMESTAMPING_OPT_TSONLY | SOF_TIMESTAMPING_OPT_ID`
  plus RX flags on the socket, and `host.shared_send_stamped` passes per-send TX flags via
  `SO_TIMESTAMPING` `cmsg` so unstamped sends never pollute `MSG_ERRQUEUE`. When `EPOLLERR` /
  `POLLERR` fires on a TX-stamped socket, the poller drains `MSG_ERRQUEUE` up to
  [`host.net.tx_stamp_batch`](../operator-settings.md#host-net-tx-stamp-batch) (default 64)
  entries per turn into the `SharedReceive` ring capped at
  [`host.net.tx_stamp_queue`](../operator-settings.md#host-net-tx-stamp-queue) (default 256,
  overflow drops newest and increments `host.shared_tx_stamps_dropped`), and checks
  `SO_ERROR` only after draining so healthy errqueue traffic never triggers a spurious socket
  reset. On Darwin, TCP timestamps return `Other(net.OPTION_UNSUPPORTED)` honestly.
- **TLS interaction.** `tls.connect` and `tls.accept*` refuse any `Socket` opened with
  `stamps: Some(_)` with `Other(net.OPTION_UNSUPPORTED)` ([TLS-1](tls.md#tls-1-client-handshake),
  [TLS-9](tls.md#tls-9-server-handshake)).

**Portable TCP transport metrics (`net.info`).**

```hirsel core
pub type TcpState: codec + key = Established | SynSent | SynRecv | FinWait1 | FinWait2 | TimeWait | Close | CloseWait | LastAck | Listen | Closing | Unknown
pub type TcpInfo: codec + key {
    state: TcpState,
    rtt_us: u32,
    rttvar_us: u32,
    min_rtt_us: Option[u32],
    snd_mss: u32,
    snd_cwnd_bytes: u32,
    snd_ssthresh_bytes: u32,
    retransmits: u64,
    reordering: Option[u32],
    lost_packets: Option[u32],
    unacked_packets: Option[u32],
    bytes_acked: Option[u64],
    bytes_sent: Option[u64],
    bytes_received: Option[u64],
    pacing_rate_bps: Option[u64],
    delivery_rate_bps: Option[u64],
    delivery_rate_app_limited: Option[bool],
    unsent_bytes: Option[u32],
    peer_window_bytes: Option[u32]
}
```

`net.info(s)`, `net.read_info(r)`, `net.write_info(w)`, and `host.shared_info(sr, key)`
query `TCP_INFO` on Linux (guarding every optional field against `getsockopt` `optlen` and
normalizing `tcpi_snd_cwnd` / `tcpi_snd_ssthresh` from segments to bytes) and
`TCP_CONNECTION_INFO` (`0x106`) on Darwin (normalizing `tcpi_srtt`/`tcpi_rttvar` from ms to
µs and returning `None` for Linux-only fields without fabricating zeroes). `net.info` works on
both plain TCP sockets and TLS halves (querying the underlying TCP descriptor without touching
TLS state), refuses Unix stream sockets and Exec pipes with `Other(net.OPTION_UNSUPPORTED)`,
and requires no `Clock` capability (only relative durations and counters).

- **Absence is never zero.** `None` means the host, kernel, or provider gives no verified
  measurement with the stated unit. `Some(0)` is a measured zero. A reply shorter than the
  mandatory prefix (104 bytes of `TCP_INFO` on Linux, the full 112-byte
  `TCP_CONNECTION_INFO` on Darwin) fails with `Other(net.OPTION_UNSUPPORTED)` instead of
  reporting zero for `rtt_us`, `snd_mss`, `snd_cwnd_bytes`, `snd_ssthresh_bytes`, or
  `retransmits`.
- **`unsent_bytes`** counts TCP payload bytes the local stack accepted and has not yet put on
  the wire. On a TLS stream it counts sealed records at the TCP layer, including framing, and
  excludes plaintext the TLS session still holds. It is an instantaneous diagnostic sample:
  `Some(0)` says nothing about whether the peer acknowledged or processed the bytes
  (`bytes_acked` and the application protocol govern that), and backpressure stays on
  `shared_send` counts, `notsent_lowat`, and writable wakes. Linux reports
  `tcpi_notsent_bytes` when `optlen` covers it.
- **`peer_window_bytes`** is the peer's last advertised receive window in scaled bytes.
  `Some(0)` is a zero-window advertisement at sample time; a positive value does not rule out
  window-limited stalls between samples. Linux reports `tcpi_snd_wnd` when `optlen` covers it.
- **Darwin** reports `None` for both: `tcpi_snd_sbbytes` counts in-flight plus unsent bytes,
  and the scaling of `tcpi_snd_wnd` is unproved on a Darwin host (`U1`).
- **Simulated providers.** `WorldSimNet` and `std.sim.net` report `unsent_bytes` under the
  Linux profile (bytes the peer has not yet read; `Some(0)` for a listener) and `None` under
  the Darwin profile. Neither models a live peer window, so `peer_window_bytes` is `None`.

**`G-134` tape fail-closed gate.** Plain `host.connect`, `host.listen`, and
`connect_with`/`listen_with` with `opts == net.tcp_defaults()` continue to record and replay
identically. Every non-default `TcpOptions` open, `tcp_set_option`, `tcp_quick_ack`,
`net.tcp_options`, `recv_stamped`, `shared_take_stamped`, `shared_send_stamped`,
`shared_tx_stamp`, `net.info`, `net.read_info`, `net.write_info`, and `host.shared_info`
checks active recording before issue and returns `Error(Other(net.RECORDING_UNSUPPORTED))`
without creating a descriptor, charging an allowance, or mutating the tape. This covers
native OS sockets and `WorldSimNet`. A socket served by a same-Unit `provide.net` server,
including single-Unit `std.sim.net`, stays reachable under `--record` and `--replay`: the
server recomputes its replies inside the program, so they need no tape entries. A server
that forwards to a native socket still meets the native gate.

### NET-7: Owned connections

`net.split(take s: Socket) -> (ReadHalf, WriteHalf)` consumes the socket and
transfers its existing record to two directional owners. It allocates and admits
nothing, cannot fail, and passes no replay point. Dropping an ordinary write half
performs `SHUT_WR`, ignoring the result. TLS halves use
[TLS-2's drop rule](tls.md#tls-2-plaintext-on-a-tls-stream). Dropping a read half
releases its ownership. The last owner closes the descriptor once. Dropping an
unsplit socket or a listener closes it once. No finalizer waits or enables positive
linger. A send that
ends in `Aborted` or `TimedOut` marks its socket abandoned until the next send on it
starts: closing an abandoned socket resets the connection (`SO_LINGER` with a zero
timeout), so bytes still queued for a peer that stopped reading are dropped at the close
instead of being retried after it, and the peer sees a reset, not end of stream. A later
send clears the mark, so a connection that recovers closes normally. The abort itself
still delivers at once; the host first takes back any send the kernel still holds for
the socket, so the close is not held open by it.

```hirsel core
pub type Unjoined = Unjoined(ReadHalf, WriteHalf)
pub fn join(take r: ReadHalf, take w: WriteHalf) -> Result[Socket, Unjoined]
```

`net.join` is `split` undone: it consumes the two halves of one plain socket and gives back
that socket, with the record `split` divided. It is how a client upgrades an established
TCP connection to TLS in place (STARTTLS): the program exchanges plaintext over the
halves, joins them, and passes the socket to `tls.connect`
([TLS-1](tls.md#tls-1-client-handshake)). An accepted TCP socket can also be split for
an exact pre-protocol read, such as the [PROXY v2 header](launch.md#the-header-required-checked-consumed-exactly),
then rejoined for the protocol that follows. The joined socket is the same connection: same
descriptor, peer, issuing provider and object ordinal, with nothing sent, received, shut
down or buffered by the join. Like `split`, it allocates and admits nothing, takes one step,
does not wait, passes no replay point, and on a socket of `provide.net` asks the server
nothing ([core](core.md#provide)).

These checks run in order. The first that fails returns `Error(Unjoined(r, w))` with both
halves unchanged and still usable, and nothing else happens:

1. `r` and `w` are not the two halves of one socket.
2. The socket is a TLS stream. Its halves stay halves; there is no TLS inside TLS.
3. The socket is outside TCP. `host.connect` and `host.accept` both create TCP sockets
   whose halves can rejoin. A program that rejoins an accepted socket must have read with
   `max_receive` equal to the bytes its pre-protocol needs, as the STARTTLS client below
   does. A joined socket retains its origin for TLS-1's check 1.

A STARTTLS client must read the server's go-ahead with `max_receive` equal to the go-ahead's
length, so that no byte past it reaches program memory as plaintext. Bytes the program
buffered before TLS starts but treats as arriving after it are the classic STARTTLS
injection hole: an attacker on the path appends plaintext to the go-ahead, and the client
reads it as if the server had sent it under TLS (CVE-2021-23222 in libpq, CVE-2011-0411 in
Postfix). Bytes that the host has received but nobody has read are TLS-1's to refuse: a
handshake fails with `Tls(Protocol(0))` and sends nothing when such bytes are present
([TLS-1](tls.md#tls-1-client-handshake)).

For PostgreSQL before 17, the go-ahead is one byte. The client sends the 8-byte
`SSLRequest`, `00 00 00 08 04 D2 16 2F` (length 8, then request code 80877103), and the
server answers `S` to proceed with TLS or `N` to refuse it:

```hirsel
pub type StartTls = Secured(ReadHalf, WriteHalf, Handshake) | Declined(ReadHalf, WriteHalf, u8) | Ended() | NotClient()

fn pg_starttls(n: Net, take s: Socket, name: String, trust: Trust, until: Until) -> Result[StartTls, NetError] waits {
  let (r, w) = net.split(take s)
  let mut read = take r
  let mut write = take w
  let req: Bytes = b"\x00\x00\x00\x08\x04\xD2\x16\x2F"
  let mut sent: u64 = 0
  while sent < 8 { sent += host.send_pair(mut write, list.slice(req, sent, 8), list.slice(req, 8, 8), until)? }
  let mut reply: Bytes = list.with_capacity(1)
  if host.recv_bounded(mut read, mut reply, 1, until)? == 0 { return Ok(Ended()) }
  match list.get(reply, 0) {
    Some(0x53) => {},                                                     // `S`: go ahead
    Some(b) => return Ok(Declined(take read, take write, b)),                     // `N`, or anything else
    None => return Ok(Ended()),
  }
  match net.join(take read, take write) {
    Ok(take joined) => match tls.connect(n, take joined, name, trust, list.new(), until) {
      Ok((take secure_read, take secure_write, h)) => Ok(Secured(take secure_read, take secure_write, h)),
      Error(e) => Error(e),
    },
    Error(_) => Ok(NotClient()),
  }
}
```

`max_receive` 1 is the bound: the receive cannot append a second byte, whatever the server
or an attacker sent.

### NET-6: Network rules

```hirsel core
pub type Rule = Rule(dir: NetDirection, prefix: Ip, bits: u8, ports: (u16, u16), reach: Reach) | Tls(names: String, ports: (u16, u16), trust: TlsPin) | Resolve(names: String) | Unix(dir: UnixDirection, root: String, path: String) | TlsClient(names: String, ports: (u16, u16), roots: Bytes) | SocketCeiling(max_recv_bytes: u32, max_send_bytes: u32, max_busy_poll_us: u32, allow_tcp_tuning: bool, allow_sw_stamps: bool, allow_hw_stamps: bool, allowed_dscp: u64)
```

`net.narrow(n: Net, rules: List[Rule]) -> Result[Net, RuleError]` limits `n` to the
union of `rules`: each parent rule is kept as its intersection with every listed rule of
its kind, and empty intersections are dropped. A kind the list lacks is dropped, so a
narrow only removes authority; narrowing by one rule is a list of one. `SocketCeiling`
bounds socket options monotonically ([CAP-7](capabilities.md#cap-7-monotonic-narrowing)): a
`Net` grant with no `SocketCeiling` permits all valid `TcpOptions`/`UdpOptions` up to host
allowances; listing one or more `SocketCeiling` entries installs their pointwise minimum on
`u32` fields, logical AND on `bool` fields and bitwise AND on `allowed_dscp`; omitting `SocketCeiling` when `n` already
carries a ceiling retains `n`'s existing ceiling so narrowing never widens authority. Requests
exceeding the active ceiling return `Denied` before issue. `allowed_dscp` is the exact set of
UDP DSCP code points a send may mark: bit `c` permits code point `c`. A grant's set is the
host's [`host.net.udp_dscp`](../operator-settings.md#host-net-udp-dscp) (default code 0
alone) intersected with its ceiling's set, so narrowing never adds a code the host or a
parent withheld. A mark confers no scheduling rights and no service guarantee; local queue
policy (`SO_PRIORITY`) stays with the operator. Address rules have `dir: NetDirection`,
`prefix: Ip`, `bits: u8`, `ports: (u16, u16)`, where
`NetDirection = Connect | Listen`. A `Tls` rule has name patterns, ports and a pinned trust
instead ([TLS-3](tls.md#tls-3-authority)), and a `Resolve` rule has name patterns alone
(NET-11). In Hirsel, use
`Tls(names: String, ports: (u16, u16), trust: TlsPin)` with `SystemPin` or
`Sha256(Bytes)`. The latter holds the 32 raw digest bytes. It permits only a client handshake on a socket
that a `Connect` rule already allowed. A server handshake needs no `Tls` rule: its socket
passed a `Listen` rule, and its key's `tls_serve` use is its authority
([TLS-9](tls.md#tls-9-server-handshake)). A server handshake that verifies its client's
certificate needs a `TlsClient` rule, a fifth rule kind specified in
[TLS-9](tls.md#tls-9-server-handshake). An invalid prefix length, nonzero prefix host
bits, reversed ports or IPv4-mapped IPv6 prefix in any listed rule returns `Invalid`
without changing anything; `RuleError` is `Invalid()`. Rule storage is admitted, and a refused admission
raises `Capacity` ([MEM-21](budgets.md#mem-21-admission)). The immutable result storage remains charged to its payer
until the run ends; plain copies of `Net` add no charge or refund.

A run grants Net with an explicit rule list:

```sh
hirsel run app --grant 'Net=Connect 127.0.0.0/8 1-65535;Listen 127.0.0.1/32 8000-9000'
```

The syntax is `--grant 'Net=<dir> <prefix>/<len> <lo>-<hi>[ public][;<rule>]'`, where
`dir` is `Connect` or `Listen` and the prefix is an IPv4 or IPv6 literal. The trailing
word `public` gives a `Connect` rule the `Public` reach (NET-18); on any other rule it is
`Invalid`. A `Tls` rule is
written `Tls <pattern>[,<pattern>] <lo>-<hi> <trust>`, and a `Resolve` rule
`Resolve <pattern>[,<pattern>]`. Its trust is `System` or
`Roots=sha256:<hex>`. An example:
`--grant 'Net=Connect 203.0.113.7/32 443-443;Tls api.example.com 443-443 System'`. Bare
`--grant Net` is refused with the required syntax. Full authority is explicit,
for example `Connect 0.0.0.0/0 0-65535`; it is never implicit.

A rule permits its direction, prefix and inclusive port interval only. A `Connect` rule
with the `public` reach permits only public addresses within them (NET-18). A wildcard
listen requires a `/0` rule of the same family. For every address direction, a rule that
names the unspecified address must spell the wildcard as `0.0.0.0/0` or `::/0`.
A bind rule must include a nonzero port. A prefix wholly within unscoped link-local
IPv6, and a UDP send rule for the IPv4 limited broadcast alone, are invalid.
Listen port 0 requests a free port in the union of matching rules. If that union covers
`1-65535`, the kernel selects the port. Otherwise the runtime tries granted nonzero
ports in randomized order until a bind succeeds. Exhausting occupied ports returns
`InUse`. The bound endpoint contains the selected port (SPEC-RULE-1128). IPv4-mapped IPv6 and
unscoped `fe80::/10` are denied.
The unspecified address is denied as a connect target. Accepted peers inherit
the listener's authority; there is no peer rule check. Handles cannot become Net
values or widen authority.

`net.permits_connect(n: Net, a: Addr) -> bool noalloc` checks whether a Connect
rule of the live grant permits the numeric address and port, including the static
`Public` address class. It returns false when no such rule matches. It does no
I/O, records no tape event, and leaves denial counters unchanged. A subsequent
connect still checks the host's own addresses and attempts the connection.

A native launch may supply one inherited TCP listener at descriptor 3 using
`LISTEN_PID` and `LISTEN_FDS`. The runtime uses activation metadata addressed
to its PID (on macOS, to its parent, the launcher, since `posix_spawn` fixes the
environment before the child has a PID) and requires exactly one listening stream socket. It restores
close-on-exec and clears `LISTEN_PID`, `LISTEN_FDS`, `LISTEN_FDNAMES` and
`LISTEN_PIDFDID` on receipt. The first authorized `listen` takes that socket
without binding or changing its backlog. The socket's actual bound address
must also pass the calling grant's Listen rule. An IPv6 wildcard listener
must be IPv6-only so a same-family rule covers every accepted connection.
For Runner TCP ingress the Front Unit takes the listener and accepts once the Place
publishes `Ready`. The Place receives sessions over its multiplexed Front connection.
Dropping the listener closes only this process's descriptor, leaving the host's
socket and accept queue live.

Graceful finish, prefix I/O, try-first waiting, reset propagation and the scheduler's
poll registration are specified by NET-1 and NET-7 and implemented after W1a.

### NET-11: Name resolution

`host.resolve(n: Net, name: String, mut out: List[Ip], until: Until) -> Result[u64, NetError] waits`
is the one way a program turns a DNS name into addresses, and it needs a `Resolve` rule
of `n` that covers `name`. A query name is itself a message to the resolver and to every
nameserver it reaches, so resolution is gated by name as a handshake is
([TLS-3](tls.md#tls-3-authority)), not by address. The rule is
`Resolve(names: String)` in `Rule`, written `Resolve <pattern>[,<pattern>]` in a grant,
with TLS-3's pattern syntax and normalisation, including the bare `*` that covers every
name (NET-18):

```sh
hirsel run app --grant 'Net=Resolve api.example.com,*.internal;Connect 10.0.0.0/8 443-443'
```

`net.narrow` intersects `Resolve` patterns as TLS-3 intersects `Tls` names, and drops an
empty intersection. A resolved address grants nothing. Connecting to it still needs a
`Connect` rule, so `Resolve` alone reaches no host but the resolver.

The Place checks the caller's narrowed `Resolve` rule before issuing a query. An
authorized IP literal resolves to itself locally. For a DNS name, the Place sends its
original spelling to its launcher's private resolver channel. The launcher checks the
launch instance and its grant ceiling, then calls host `getaddrinfo(AF_UNSPEC,
SOCK_STREAM)` off its control loop. The operator's NSS order and search list apply,
including to relative names. The package audit identifies the operation as `host.resolve`.

`hirsel run`, `hirsel dev`, `hirsel test`, `hirsel launcher run IMAGE` and the serving launcher provide the channel.
A raw executable whose grants include a `Resolve` rule does not start: it names each such
parameter and asks to be started under a Hirsel launcher
([launcher services](launch.md#launcher-services)). An STS credential uses the same
channel under the bound `Cred` source. The launcher takes the STS endpoint from that source.

An Apple app that embeds the runtime ([embed](embed.md)) has no launcher. On macOS and iOS
the embedded runtime makes the same `getaddrinfo` call in-process, for a
`Resolve`-authorized name and for the STS endpoint of a bound `Cred` source. The embedded
launch selects this, not the absence of a channel: a raw macOS executable still has no
resolver. An embedded Linux runtime has none, so its `start` refuses a `Resolve` rule
([EMB-8](embed.md#emb-8-refusals)).

A lookup is a cancellation point at issue and while it waits
([CONC-7](tasks.md#conc-7-cancellation-points)). Cancellation gives `Aborted` and a
passed `until` gives `TimedOut`. The Place discards any subsequent reply to that call.

`resolve` appends to `out`, at most its spare capacity, the distinct addresses in the
resolver's order (RFC 6724 when the host sorts), and returns how many it appended.
Addresses past the spare capacity are not delivered, so a caller that needs every address
reserves for them. A name with no address (`EAI_NONAME`, `EAI_NODATA`) is `Ok(0)`. An
uncovered or malformed name is `Denied` before issue, with no query. A temporary resolver
failure (`EAI_AGAIN`) is `Unreachable`, and any other failure is `Other(code)`. The
operation admits nothing.

Its issue passes the replay point with `n`'s ordinal, `name`, the spare capacity and
`until`, and its delivery with the addresses or the error
([CAP-8](capabilities.md#cap-8-the-replay-point)). A replay supplies the recorded addresses
and makes no query ([recording](../recording.md#what-a-recording-holds)).

### NET-18: Public-only connects

Any `RTM_NEWADDR` or `RTM_DELADDR`, an `ENOBUFS` or a message that does not
parse takes a new `getifaddrs` snapshot, so the table is never patched from an
`ifa_msghdr`.

On iOS there is no address-change source, so the
provider takes a fresh `getifaddrs` snapshot for every public-only connect, after the
connect is requested and before it is issued, and classifies against that snapshot
([EMB-7](embed.md#emb-7-capabilities-on-ios)).

A `Connect` rule may carry the reach `Public`. That rule then covers only an address that
the address-class table below calls public, so a program granted
`Connect 0.0.0.0/0 443-443 public` can reach any web server on the internet. It cannot
reach the host's loopback, a private network, link-local addresses (including the cloud
metadata service at `169.254.169.254`), or the host's own addresses. This is a filter on
the grant, not authentication. It says where a socket may go and nothing about who opens it. See NET-6 for `Rule`.

```hirsel core
pub type Reach = Any | Public
pub type AddressClass: codec = Public | Unspecified | ThisNetwork | Private | SharedCgnat | Loopback | LinkLocal | Protocol | Documentation | Relay6to4 | Benchmarking | Multicast | Reserved | Broadcast | UniqueLocal | Nat64Local | NotGlobal6
pub fn class(ip: Ip) -> AddressClass
pub type NetRuleMiss { direction: NetDirection, address: Addr }
pub type NetDenials { not_public: u64, own_address: u64, missing_rule: u64, last_missing: Option[NetRuleMiss] }
pub fn denials(n: Net) -> NetDenials
```

**The grant.** In a grant, `public` is an optional last word of an address rule:
`Connect <prefix>/<len> <lo>-<hi> public`. Without it the rule's reach is `Any`, which is
what every rule means. `Public` is valid only on `Connect`. On `Listen`, `UdpBind`
or `UdpSend`, `net.narrow` returns `Invalid` and `hirsel run` refuses the grant with the
rule syntax. Listening binds a local address, which has no peer to classify. A `UdpSend`
reach would also have to filter every datagram of a batch, and an opened socket's
ingress (NET-15) for the host's own addresses. That is a design of its own: it is not
specified here. A `Public` rule whose prefix
covers no public address, for example `Connect 10.0.0.0/8 5432-5432 public`, is
`Invalid`. That is computed exactly over the table's intervals, so an operator's typo
cannot leave a rule that silently reaches nothing. Every constructor of `Rule` names
`reach`, with no default.

A fetcher that reaches arbitrary public hosts also needs to resolve and verify arbitrary
names. So a name pattern may be a bare `*`, which covers every name, in `Resolve` and
`Tls` rules ([TLS-3](tls.md#tls-3-authority), NET-11). `*` intersected with any pattern
gives that pattern. `*` covers IP literals as well as DNS names, and may stand in a list
beside other patterns, which then add nothing. A served Net's root ([Provide](core.md#provide)) holds `Resolve *`
and a `Tls *` rule whose trust is any pin; a grant may carry `Resolve *` and `Tls *` with a
`System` or `Roots` trust, but never that root's trust. A whole public-web grant is:

```sh
hirsel run fetcher --grant 'Net=Resolve *;Connect 0.0.0.0/0 80-80 public;Connect 0.0.0.0/0 443-443 public;Connect 2000::/3 80-80 public;Connect 2000::/3 443-443 public;Tls * 443-443 System'
```

An IPv6 public rule's prefix may be `::/0`, which also covers the IPv4-embedding forms
(below), or `2000::/3`, which leaves out NAT64. A `Secret` still reaches only the names
in its own `tls_send` patterns ([TLS-5](tls.md#tls-5-secrets)), and a bare `*` is not a
`tls_send` pattern: `hirsel run` refuses a grant that has one, and a `seal` or `unwrap`
policy that has one is `Invalid`. `Tls *` widens where a handshake may go, not where a
secret may go. `Resolve *` lets a program ask the host's resolver for any name, internal
ones included, and read the addresses; a `public` rule still refuses to connect to them.

**Composition with allow-lists.** A connect is permitted when some `Connect` rule covers
its address and port. A `Public` rule also needs the address to be public, and an `Any`
rule does not. An `Any` rule is therefore the explicit exception, and grants compose by
union:

```sh
--grant 'Net=Connect 0.0.0.0/0 443-443 public;Connect 10.0.0.5/32 5432-5432'
```

reaches any public HTTPS server and one private database, and nothing else private.
`net.narrow` intersects prefixes and ports as before. The intersection's reach is `Public`
when either side is `Public`, and an intersection that covers no public address is
dropped. So no narrowing loses the filter, and a child of a public-only `Net` stays
public-only ([CAP-7](capabilities.md#cap-7-attenuation)).

**Enforcement.** The check is made on the address `host.connect` is given, which is the
address the kernel connects to. Hirsel has no connect-by-name: a name becomes addresses
only through `host.resolve` (NET-11), and a resolved address grants nothing. So the check
is on the resolved IP, never on a host name, and DNS rebinding cannot pass it. A
rebinding resolver can only change which addresses the next resolve returns, and each of
those is checked when it is connected. Nothing is resolved again between the check and the
kernel's connect. The system resolver's own queries to its nameservers are the operator's
configuration and are not program connects (NET-11).

The check has two parts, kept apart because they depend on different things.

1. **Address class.** A pure function of the address: `net.class(ip)` must be `Public`.
   It runs in the same preflight as the rule match (`hirsel_core_net::address_denial`,
   called by the native runtime in `crates/hirsel-rt-host/src/net/addr.rs` and by the
   interpreter in `crates/hirsel-core-eval/src/net.rs`). That is before issue, with no
   host effect and no replay point passed. NET-6's own refusals come first: an
   IPv4-mapped IPv6 address, an unscoped `fe80::/10` and the unspecified address are
   already `Denied` by every rule, whatever its reach. A replay makes the same check from
   the same rules and gets the same answer. A served `Net` (`provide.net`) is checked by
   the same preflight in the caller before the call is queued. So a program in a
   `std.sim.net` world whose `Net` was narrowed by a `Public` rule is refused exactly as
   on the host, and the sim server never sees the call.
2. **The host's own addresses.** A connect that only `Public` rules cover is also denied
   when its address is assigned to the host, because a service bound to a wildcard address
   on the host would answer it past the host's firewall. It is denied too when an IPv4
   address embedded in it (the table's embedding rows) is assigned to the host. This is
   TURN-7's `local` and Smokescreen's `LocalIPs`. Addresses the host answers without
   holding them (local routes, DNAT, the node outside a container's namespace) are not
   covered. It depends on host state, so the provider makes it at issue.
   The runtime marks the call as public-only (the `Connect` provider operation gains
   `public: bool`, set when no `Any` rule covers the address and port). The provider answers a
   public-only connect to one of the host's addresses with `Denied`, without a socket
   call, and that delivery passes the replay point like any connect result
   ([CAP-8](capabilities.md#cap-8-the-replay-point)). A replay supplies the recorded
   delivery. This is NET-15's precedent of a `Denied` that arrives after issue. The native
   provider keeps the address table from the host's **address-change source**: a snapshot of
   the host's addresses and a stream of changes, behind one host seam. Before it answers a
   public-only connect, it drains that source, so an address added before the connect is
   known. On Linux the source is a `NETLINK_ROUTE` socket bound to
   `RTMGRP_IPV4_IFADDR | RTMGRP_IPV6_IFADDR` (`0x10 | 0x100`), filled by one
   `RTM_GETADDR` dump when the first public-only connect is issued and kept current from
   `RTM_NEWADDR` and `RTM_DELADDR` messages. When the socket reports `ENOBUFS` (messages
   lost), the provider dumps again before it answers the next public-only connect. Before
   it answers a public-only connect, the provider reads the netlink socket until it would
   block. A connect issued while a dump runs waits for the dump. On macOS the source is `getifaddrs` for the snapshot and a `PF_ROUTE`
   socket, read until it would block before each public-only connect, whose `RTM_NEWADDR`
   and `RTM_DELADDR` messages each take a new snapshot. A lost message (`ENOBUFS`) takes a
   new snapshot too, as a netlink dump does. A `std.sim.net` server answers
   `Denied` to a public-only `Connect` to an address given by
   `sim.net.local_as(mut n, addrs)`.

**What the program sees.** A connect refused by either part returns `NetError.Denied`,
the same value as an address no rule covers. The recovery is the same (the address is
outside the grant), and a distinct variant would add a match arm to every caller for no
different action. `net.denials(n)` returns the counts of refusals made by `n`'s
provider for the run: `not_public` (part 1), `own_address` (part 2) and `missing_rule`
(a connect, listen, UDP bind or UDP send outside its address rules). The same snapshot
contains `last_missing`, the most recent uncovered direction and endpoint, or `None`
before the first missing rule. `std.net.push_error(mut out, error, dir, addr)` appends the error
with the operation's direction, address family, IP literal and port. Every `Net` value
from one provider shares the counts. It is a capability query, answered at issue without
waiting, and its value is a function of the run's checks and recorded deliveries, so a
replay reads the same counts. Operators read it in the program's trace.

**The HTTP client pool.** [HTTP-18](http.md#http-18-client-fetch-redirects-decoding-and-reuse)
owns connection reuse. Each fresh dial uses the pool's grant, including after a redirect.
A dial refused with `Denied` is skipped. `Deadline` and `Cancelled` end the ask at once.
For another error the pool tries the next address and remembers the error. If no dial
succeeds, the ask returns `Http(Connect(Denied))` when every address was denied, or
the last other address's error.

**The address-class table.** `net.class` reads this table. An IPv4 address is `Public`
unless a row below contains it. An IPv6 address is first checked for an embedded IPv4
form, in the order of the embedding rows, and such an address is judged by the IPv4
address inside it. Any other IPv6 address is `Public` only if it lies in global unicast
`2000::/3` (RFC 4291 §2.4; IANA IPv6 address space) and in no IPv6 row. IPv6 therefore
fails closed: an address outside `2000::/3` that no row names is `NotGlobal6`. The rows
come from the IANA IPv4 and IPv6 Special-Purpose Address Registries
(`iana-ipv4-special-registry-1.csv`, `iana-ipv6-special-registry-1.csv`). Where the registry marks a block "globally reachable" but the table denies
it, the table says so.

| family | range | class | source |
|---|---|---|---|
| v4 | `0.0.0.0/32` | `Unspecified` | RFC 1122 §3.2.1.3 |
| v4 | `0.0.0.0/8` | `ThisNetwork` | RFC 791 §3.2 |
| v4 | `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16` | `Private` | RFC 1918 |
| v4 | `100.64.0.0/10` | `SharedCgnat` | RFC 6598 |
| v4 | `127.0.0.0/8` | `Loopback` | RFC 1122 §3.2.1.3 |
| v4 | `169.254.0.0/16` (includes the `169.254.169.254` metadata service) | `LinkLocal` | RFC 3927 |
| v4 | `192.0.0.0/24` | `Protocol` | RFC 6890 §2.1. Denied whole, including the registry's globally reachable `192.0.0.9/32` (RFC 7723) and `192.0.0.10/32` (RFC 8155) anycast, which no outbound web client needs. |
| v4 | `192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24` | `Documentation` | RFC 5737 |
| v4 | `192.88.99.0/24` | `Relay6to4` | RFC 7526 |
| v4 | `198.18.0.0/15` | `Benchmarking` | RFC 2544 |
| v4 | `224.0.0.0/4` | `Multicast` | RFC 5771 |
| v4 | `255.255.255.255/32` | `Broadcast` | RFC 919 §7, RFC 8190 |
| v4 | `240.0.0.0/4` (other addresses) | `Reserved` | RFC 1112 §4 |
| v6 embed | `::ffff:0:0/96`, the low 32 bits | IPv4 rule | RFC 4291 §2.5.5.2. A `Connect` never reaches the table with it, because NET-6 denies it first. |
| v6 embed | `64:ff9b::/96`, the low 32 bits | IPv4 rule | RFC 6052 §2.1 |
| v6 embed | `2002::/16`, bits 16 to 47 | IPv4 rule | RFC 3056 §2 |
| v6 embed | `2001::/32` (Teredo): the server address in bits 32 to 63 and the client address, which is the low 32 bits inverted. Public only when both are public. | IPv4 rule | RFC 4380 §4 |
| v6 | `::/128` | `Unspecified` | RFC 4291 §2.5.2 |
| v6 | `::1/128` | `Loopback` | RFC 4291 §2.5.3 |
| v6 | `64:ff9b:1::/48` | `Nat64Local` | RFC 8215. Its embedding is chosen by the local operator, so no IPv4 address can be read from it. |
| v6 | `2001::/23` (other addresses) | `Protocol` | RFC 2928. Denied whole, including the registry's globally reachable anycast and AMT blocks within it. |
| v6 | `2001:db8::/32`, `3fff::/20` | `Documentation` | RFC 3849, RFC 9637 |
| v6 | `fc00::/7` | `UniqueLocal` | RFC 4193 |
| v6 | `fe80::/10` | `LinkLocal` | RFC 4291 §2.5.6 |
| v6 | `ff00::/8` | `Multicast` | RFC 4291 §2.7 |
| v6 | everything else outside `2000::/3`, including `100::/64` (RFC 6666), `5f00::/16` (RFC 9602) and deprecated site-local `fec0::/10` (RFC 3879) | `NotGlobal6` | RFC 4291 §2.4 |

The only addresses of `2000::/3` that are denied are the documentation, `2001::/23` and
embedding rows. The embedded forms are judged, not denied outright, because a NAT64
gateway or 6to4 relay forwards to the IPv4 address inside the IPv6 one. Judging that
address blocks `64:ff9b::a9fe:a9fe` (`169.254.169.254`) as the IPv4 rule blocks the
address itself, and leaves IPv6-only hosts able to reach public IPv4 servers through
NAT64. Both `net.class` and the provider's preflight follow these rules.

- An embedded address's class is the class of the IPv4 address inside it, so
  `net.class(64:ff9b::7f00:1)` is `Loopback`. For Teredo, the server's class is
  returned when the server is not `Public`, and otherwise the client's.
- A `Public` rule must hold a public address, which is computed exactly over the
  table's ranges, with the embedded forms read through their IPv4 bits. IPv4-mapped
  addresses never count, because NET-6 denies them before the table is read. So
  `Connect 224.0.0.0/3 1-65535 public` and `Connect 2002:a00::/24 1-65535 public` are
  `Invalid`, and an intersection that is left with no public address is dropped.
- A refusal counts as `not_public` when some rule covers the address and port and
  every such rule is public-only. NET-6's own refusals (mapped, unscoped link-local,
  unspecified) are covered by no rule and do not count.
- Narrowed rules are recomputed on replay. A replay makes part 1's check, and so
  counts `not_public`, from the recorded launch rules.

- **TAPE.** A launch grant's `Public` address rule is written as the byte 8
  followed by its unchanged 23-byte address row; an `Any` rule is the bare row. A
  row after the byte 8 reads back as `Public` and must still be a valid `Public`
  rule, or the header is `Corrupt`.
- **Counting `own_address`.** The caller counts it from the delivery, so a replay
  counts the recorded answer again. For a served `Net`, a `Denied` delivered after
  issue to a public-only connect counts. For the host provider, the provider's
  part-2 `Denied` carries the error code 1 (`OWN_ADDRESS`; a host `EACCES` carries
  0), and only that one counts, so a firewall's `EACCES` on a public-only connect
  does not. A connect part 1 refused is never marked public-only.
- **The table.** It is kept for the process, keyed by family, address, interface
  index and prefix length, so an address assigned twice stays until every
  assignment is removed. `IFA_LOCAL` is the address when present (on a
  point-to-point link `IFA_ADDRESS` is the peer), else `IFA_ADDRESS`. A message that
  does not parse is treated as lost and dumps the table again; a drain after a dump
  that loses messages dumps again. When the table cannot be read (the socket,
  bind, dump or receive fails), the public-only connect is `Denied` and counted
  under `own_address`: ambiguity denies.
- **`sim.net.local_as`** appends to the addresses the server holds for the
  `Network`'s whole serve; the sim answers by exact address only and does not
  read the embedded forms.

- One rule list can narrow a `Public` `Connect` rule and a `Resolve` rule together.
  The operation checks every listed rule before applying any. One invalid rule makes the
  whole narrow `Invalid`. Charging and recording cover the retained intersections.
- `sim.net.resolve_sequence(mut n, name, answers)` takes one address list per resolve.
  The `k`-th resolve of the name through the served `Net` gets answer `k`, and every
  resolve past the last gets the last again. An empty answer list fails the world.
  `sim.net.answer_name`, which keeps no per-name count, refuses a name with more than
  one answer with `Denied` rather than guess which to give.

The table knows only IANA's ranges. A platform address in public space (Azure
`168.63.129.16`) or an operator's own NAT64 prefix (RFC 6052 §2.2) is `Public`; an
operator who must exclude one writes prefixes that leave it out.

[TURN-7](turn.md#turn-7-the-relay-server) uses `net.class` with its own peer policy.

**Laws.**

- [Address classification cases](../../crates/hirsel-core-net/src/class/tests.rs)
- [Public rule narrowing cases](../../crates/hirsel-core-net/src/lib.rs)
- [Public connect and UDP laws](../../core/std/tests/net.hirsel)
- [HTTP rebinding law](../../core/std/tests/http_fetch.hirsel)
- [Native own-address law](../../core/tools/net_own_address.py)
- [TURN peer policy law](https://github.com/hirsel-lang/realtime/blob/106520de3018dbf66b2feb4b6aeb57cb4d87915a/turn/policy_laws.hirsel)

## Unix-domain sockets

The NET-12 to NET-14 core declarations are checked. The laws describe the required
runtime behavior.

### NET-12: Unix rules

Core's `Rule` type includes `Unix` for directory-relative endpoints. Use
`hirsel inspect --core --interface` for the Unix declarations and
`hirsel explain NET-1` for the TCP operations.

```hirsel core
pub type UnixDirection = UnixConnect | UnixListen | UnixBind | UnixSend
```

NET-6 defines `Rule`.

A `Unix` rule names one exact endpoint as a **root label** and a valid path beneath it
([core](core.md#contracts-the-signatures-do-not-state)). The launcher binds each root label to
a host directory, which it opens before `main`. The rule's direction permits one kind of
operation:

- `UnixConnect` permits a stream connect;
- `UnixListen` permits a stream bind and listen;
- `UnixBind` permits a datagram bind, which then receives;
- `UnixSend` permits a datagram connect or send-to.

A run grants them with the Net rule list:

```sh
hirsel run app --grant 'Net=UnixRoot pg /run/postgresql;UnixConnect pg .s.PGSQL.5432'
```

`UnixRoot <label> <absolute-path|.>` binds a label. The path `.` names the working directory
at startup. A rule whose label no `UnixRoot` of the same
grant binds is refused with the required syntax, and so is a label bound twice. A `UnixRoot` is
not a rule: it grants nothing alone, and `net.narrow` cannot name one. `net.narrow` intersects
a `Unix` rule only with a `Unix` rule of the same direction, root and path, and drops every
other intersection. So an address, `Tls` or `Resolve` rule never matches a Unix operation, and
a `Unix` rule never matches anything else. A path that is not valid, or an empty label, gives
`Invalid`. A narrowed `Unix` rule's storage is 8 plus its label's and path's bytes, rounded up
to 8, added to the narrowed Net's rule storage ([NET-6](#net-6-network-rules)).

A Unix rule authorizes only the lookup or creation its operation needs. It grants no listing,
no file I/O and no unlink. A `Dir` grants no connect, bind or send. An operator who wants a
service to remove a stale socket node grants a writable `Dir` for that as well. There are no
abstract names, no unnamed binds, no peer credentials and no descriptor passing. A Linux
abstract name ignores file permissions and would need its own name space of grants. A
descriptor passed over a socket duplicates authority to an open object that a byte tape cannot
reconstruct. An approved pathname designates whichever peer occupies that slot, and that peer
may act on what it receives, as an IP peer may.

A run with a `Unix` rule probes once before `main` that it can bind and connect beneath a
root as NET-13 does, even when it holds no `Dir`. Where it cannot, the run does not start and
its one line names the missing operation.

Law: for every pair of Net rule lists, `net.narrow` keeps a `Unix` rule exactly when both
lists hold it. Each operation that designates a Unix endpoint succeeds only under a matching
rule of its originating Net. Opening an unbound datagram socket designates no endpoint and
gives no endpoint authority. A connected send uses its authorized peer, a receive
needs a bound socket, and accepted streams and existing connections keep the authority they
were made with. The host, a replay and a served Net make the same checks.

### NET-13: Unix streams

```hirsel core
pub opaque resource type UnixListener
pub type NetError = Denied | Refused | Unreachable | InUse | Reset | TimedOut | Aborted | Other(u32) | Tls(TlsFailure) | BoundNotListening(u32)

pub fn connect_unix(n: Net, root: String, path: String, until: Until) -> Result[Socket, NetError] waits
pub fn listen_unix(n: Net, root: String, path: String, backlog: u16) -> Result[UnixListener, NetError] waits
pub fn accept_unix(mut l: UnixListener, until: Until) -> Result[Socket, NetError] waits
```

An endpoint that the rules do not permit, or a root label of no `UnixRoot`, gives `Denied`
before issue. So does a path whose bytes do not fit the host's socket address, which is never
truncated. Each operation admits its result handle before issue, so a node is never created
for a result that cannot be delivered. Everything that depends on host files is decided after issue and delivered, and a
replay supplies it without looking at a host path. A connect, bind or listen resolves `path`
beneath its root as a `Dir` path is resolved, through no symbolic link and never out of the
root, and acts on what that resolution found. There is no fallback that checks a path and then
hands it to the kernel to resolve again; the macOS provider (below) names a node no one else
can change.

- Every operation first resolves the endpoint's parent components. A symbolic link, a
  non-directory or an escape among them gives `Denied`.
- `connect_unix` then resolves the final component, checks that it is a socket, and keeps
  that socket's identity through the connect. A final component that is a symbolic link or
  any node other than a socket gives `Denied`. A successful connect reaches that socket.
  Its listener may close or stop accepting before the connect completes, and the connect
  then fails with the host's error, such as `Refused`, with no second lookup.
- `listen_unix` pins the parent directory and binds one validated final component inside
  it. The final component is the bind slot: an existing node of any kind there, a regular
  file, a directory, a socket or a symbolic link, gives `InUse`.
- A pinned directory is the directory itself, not its path, as for every `Dir` handle. If a
  process outside the run moves that directory while the bind runs, the node is created where
  the directory now is. An operator who needs every node to stay beneath the root keeps the
  root's subtree from being renamed by others.
- Bind creates the node. A listen that fails after its bind committed gives
  `BoundNotListening(code)`, which says that this call created a node in the slot and that
  its listen then failed. It says nothing about the slot at delivery: another process may
  already have removed or replaced that node. Every other `listen_unix` error says that this
  call created no node. The provider never unlinks a node: not on this error and not when a
  `UnixListener` is dropped. Removing one is a `Dir` operation.
- Only `listen_unix` produces `BoundNotListening`. Any other Unix or IP operation that
  delivers it is `Corrupt` on a tape and fails a server with `Fail`.

**iOS** has no Unix-domain provider: the macOS naming below needs `pthread_fchdir_np`, which
iOS does not offer, so a program that reaches a Unix operation is refused at build for both
iOS targets ([EMB-7](embed.md#emb-7-capabilities-on-ios)).

**The macOS provider**. Darwin cannot bind or connect a Unix socket
through a descriptor, and a socket file cannot be opened there to pin it. So the macOS
provider resolves and pins the parent as above, enters it with `pthread_fchdir_np`, and binds
or connects by name. The parent components are still resolved through no symbolic link and
never out of the root.

- A bind has no race. Darwin's `bind` follows a symbolic link at the final component and
  creates the node at the link's target, so the provider never binds the slot's name. It binds
  a private name in the pinned parent, `.hirsel-bind-` and 32 random hexadecimal digits, and
  moves that node into the slot with an exclusive rename. A node of any kind in the slot gives
  `InUse`, and the private node is removed. A run that is killed between the bind and the
  rename leaves the private node behind. The socket's own address stays the private name.
- A connect or send-to has no race. Darwin's `connect` and `sendto` follow a symbolic link at
  the final component, so the provider never calls by the slot's name. It checks that the
  final component is a socket and records its device and inode, creates a private directory
  in the pinned parent, `.hirsel-connect-` and 32 random hexadecimal digits, mode 0700, and
  hard-links the final component into it (a hard link of a symbolic link is the link itself).
  It then makes the directory search-only (0100), so neither another user nor the program,
  which has no operation that changes a mode, can add, rename or remove an entry in it, and
  checks that the link is a socket with the recorded device and inode. A difference, or a
  directory the process does not own, gives `Denied`. The call names the link from that
  directory, and the provider then removes the link and the directory. So a connect or
  send-to on macOS also needs write access to the parent directory and a file system that
  hard-links a socket. A parent it cannot write gives `Denied`. A run that is killed between
  the link and its removal leaves the private directory behind.

A pathname names a slot, not a peer. A later operation resolves the slot anew, so if a
legitimate rebind replaces the node, a later connect reaches the new listener.

A connected or accepted Unix socket is a `Socket` with NET-1 and NET-7's I/O, halves,
deadlines, partial commits and drop rules. Accepted peers inherit the listener's authority, and
there is no peer address. `host.accept` on a `UnixListener` is a type error. `net.join` refuses
a Unix socket's halves (NET-7 check 3), and `tls.connect` refuses a Unix socket
([TLS-1](tls.md#tls-1-client-handshake)'s check 1), so TLS and granted `Secret` checks stay on
their TCP origin. Connect starts nonblocking and reports success only once connected. `listen_unix`
has a backlog and no `Until`.

Laws:

- when a symbolic link, a non-directory or a directory outside the root is among the
  endpoint's parent components at resolution, connect and bind give `Denied` and reach no
  socket outside the root;
- for connect, a symbolic link or a non-socket node at the final component gives `Denied`;
  for bind, any existing node there gives `InUse`;
- when the slot is replaced after the connect resolved it, that connect either reaches the
  socket it resolved or fails, and never reaches the replacement; a later connect resolves
  the new slot;
- a listen that fails after its bind gives `BoundNotListening`, and that call created the
  node; a listen that fails before its bind creates no node.

### NET-14: Unix datagrams

```hirsel core
pub opaque resource type UnixDatagram
pub type Received = Received(len: u64, truncated: bool)

pub fn open_datagram(n: Net) -> Result[UnixDatagram, NetError] waits
pub fn bind_datagram(n: Net, root: String, path: String) -> Result[UnixDatagram, NetError] waits
pub fn connect_datagram(mut d: UnixDatagram, root: String, path: String) -> Result[(), NetError] waits
pub fn send_datagram(mut d: UnixDatagram, b: Bytes, until: Until) -> Result[(), NetError] waits
pub fn send_to(mut d: UnixDatagram, root: String, path: String, b: Bytes, until: Until) -> Result[(), NetError] waits
pub fn recv_datagram(mut d: UnixDatagram, mut buf: Bytes, until: Until) -> Result[Received, NetError] waits
```

`UnixDatagram` is a mechanical resource of logical size 8, `send`, move-only and never
`shareable`. Its authority is the Net it was made from:

- `open_datagram` makes an unbound socket, which can only send;
- `bind_datagram` needs a `UnixBind` rule and binds to receive at that endpoint, as
  `listen_unix` binds;
- `connect_datagram` fixes one peer and needs a `UnixSend` rule;
- `send_to` needs a `UnixSend` rule for its destination in the originating Net;
- `send_datagram` needs a connected socket, and `recv_datagram` a bound one.

Each of these checks is made before issue and gives `Denied` with no host effect. Each
operation that makes a socket admits it before issue, as NET-13's operations do. No Net is
passed per send, so a datagram never combines two capabilities' authority
([CAP-7](capabilities.md#cap-7-attenuation)). The provider sends to the very socket it
resolved, as NET-13 connects.

A send commits the whole packet or fails, and an empty packet is a packet. `recv_datagram`
receives one packet. It appends at most `buf`'s spare capacity and returns the packet's whole
length and whether it was cut. A packet longer than the room is truncated, and its rest is
lost. There is no sender address: a sender's address would be a host path, and it would grant
no reply authority. Control data is never received, so a descriptor sent to the run is closed
by the host. Each operation keeps one absolute deadline through readiness retries. A receive or
send whose host call has committed delivers its result even when cancellation arrives after.

Law: a receive with room `r` of a packet of length `len` appends exactly `min(r, len)` bytes
and reports `len` and `truncated` equal to `len > r`, including at room 0. A zero-length
packet is delivered as one. A send of `n` bytes either delivers one packet of `n` bytes or
returns an error having delivered none.

**Replay.** The grant snapshot holds each `Unix` rule's direction, root label and path, and
never a root's host path. An issue holds the Net or handle ordinal, the root label, the path,
the backlog or deadline where the operation has one, and the offered bytes or room. A
delivery holds the new ordinal, the committed outcome, or the packet with its length and
truncation flag. Dropping a host-issued `UnixListener`, `UnixDatagram` or Unix socket half
is the provider's `CLOSE` at its position, as for every host handle and for a `Proc`
([EXEC-8](exec.md#exec-8-exec-at-the-replay-point-and-served-exec)). A packet delivery whose
appended bytes, length and flag break the law above is `Corrupt`, found before the buffer
changes.

**Served Unix.** A `provide.net` Net also permits every Unix endpoint through one internal rule
of each direction over every root and path. A universal rule intersected with a concrete
`Unix` rule gives that concrete rule. No grant or tape can write it. Its port receives these
calls and answers them with these replies, in addition to the existing ones
([core](core.md#provide)):

```hirsel core
pub type NetOp = Connect(addr: Addr, public: bool) | Resolve(name: u64, room: u64) | Listen(addr: Addr, backlog: u16) | Accept(listener: u64) | Recv(socket: u64, room: u64, max: u64) | Send(socket: u64, prefix: u64, tail: u64) | Handshake(socket: u64, name: u64, alpn: u64, system: bool) | SendSecret(socket: u64, wire: u64, secrets: u64, marks: u64) | Released(id: u64, part: Part) | ConnectUnix(root: u64, path: u64) | ListenUnix(root: u64, path: u64, backlog: u16) | AcceptUnix(listener: u64) | OpenDatagram | BindDatagram(root: u64, path: u64) | ConnectDatagram(datagram: u64, root: u64, path: u64) | SendDatagram(datagram: u64, len: u64) | SendTo(datagram: u64, root: u64, path: u64, len: u64) | RecvDatagram(datagram: u64, room: u64) | Ready(socket: u64)
pub type NetReply = Done | Failed(NetError) | Count(u64) | Socket(u64, Addr) | Listener(u64, Addr) | Secured(Handshake) | UnixSocket(u64) | UnixListening(u64) | Datagram(u64) | Packet(len: u64, truncated: bool)
```

The server receives these variants in `NetOp` and answers with the corresponding `NetReply`
variants. `Ready(socket)` is one `recv_ready`: it carries no room and no payload, `Done`
answers it when that socket's next `Recv` would not wait, and `Failed` answers it with the
error. Any other reply fails the server with `Fail`. The `root` and `path` fields hold byte lengths. `provide.payload` reads root and
path from fields 0 and 1 of ConnectUnix, ListenUnix and BindDatagram, and from fields
1 and 2 of ConnectDatagram and SendTo. Packet bytes are in field 1 of SendDatagram and
field 3 of SendTo. The caller checks handle state before queueing a call.
A `Packet` reply must have staged exactly `min(room, len)` bytes with `truncated` equal to
`len > room`. An error reply to `RecvDatagram` delivers no bytes and discards whatever the
server staged. Any other packet, or a reply of the wrong kind for its call, fails the server
with `Fail` before the caller changes. A server models a listener as a named queue and a
datagram endpoint as a bounded packet queue. It commits a dequeue or a send only after its
reply returns `Ok(())`. A virtual server never receives a host directory.
The server handshake's `Hello(socket, room)`, answered `Count`, and `Serve(socket, chain,
alpn)`, answered `Accepted(protocol)`, also join `NetOp` and `NetReply`; their fields and
checks are in [TLS-9](tls.md#tls-9-server-handshake). A presenting client's
`Present(socket, name, alpn, system, chain)` carries `Handshake`'s fields with the name in
field 1 and the ALPN wire bytes in field 2, then the packed chain in field 4, never the key;
it is answered `Secured` as `Handshake` is, and its checks are in
[TLS-1](tls.md#tls-1-client-handshake), client certificates.

## UDP

UDP gives programs IP datagrams for media, QUIC and DNS-like protocols. Its operations
move **batches**: one call receives or sends many datagrams, so a program pays one call,
one wait and one host crossing for a burst. The host's segmentation offloads
(`UDP_SEGMENT` on send, `UDP_GRO` on receive) and its choice of io_uring or epoll are
invisible: a program, a recording and a served Net see individual datagrams, each whole or
explicitly truncated, never a coalesced train.

### NET-15: UDP rules

```hirsel
pub type NetDirection = Connect | Listen | UdpBind | UdpSend
```

UDP authority is two more directions of the address rule of
[NET-6](#net-6-network-rules), with the same prefix, prefix length and inclusive port
interval, the same `Invalid` refusals, the same rule storage (37 bytes) and the same
intersection: `net.narrow` keeps a `UdpBind` or `UdpSend` rule only against a rule of the
same direction, and drops every other intersection. A `Connect` or `Listen` rule never
permits a UDP operation, and a UDP rule never permits a TCP one.

- `UdpBind` permits binding a socket to a local endpoint, which then receives from any
  source ([NET-16](#net-16-udp-sockets-and-batches)). It follows `Listen`'s rules exactly: a
  wildcard bind needs a `/0` rule of the same family. For port 0, the runtime uses the
  union of the matching `UdpBind` port intervals as for `Listen`.
- `UdpSend` permits sending to a destination endpoint. Every datagram's destination is
  checked, in every batch. The unspecified address, IPv4-mapped IPv6, unscoped
  `fe80::/10` and the IPv4 limited broadcast `255.255.255.255` are denied as destinations.
  The host never sets `SO_BROADCAST` and joins no multicast group, so a directed broadcast
  the kernel refuses is `Denied` after issue. On a socket that was opened and not bound,
  `UdpSend` also fixes the sources that the socket receives from (below).

A run grants them with the Net rule list:

```sh
hirsel run sfu --grant 'Net=UdpBind 0.0.0.0/0 3478-3478;UdpSend 0.0.0.0/0 1-65535'
```

**Receiving grants no reply authority.** A datagram's source address is unauthenticated: an
attacker can write any address there. If receiving from a peer let a program answer it, a
spoofed source would make the program send to a host the operator never named. That is the
reflection that QUIC (RFC 9000 §8) and STUN spend their address-validation machinery on.
So a reply needs a `UdpSend` rule like any other send. A server that answers the whole
Internet holds `UdpSend 0.0.0.0/0 1-65535` (and its IPv6 twin), which says so in the grant.
A TCP peer is different because its handshake proved the address, and NET-6 lets accepted
peers inherit the listener's authority for that reason. A narrower reply right needs a
trusted transport provider that has validated the return path, and is not part of W0.1.

**Ingress of an opened socket.** A socket made by `udp_open` holds no `UdpBind` rule, so it
has no authority to receive from the whole network. The host delivers to it only datagrams
whose source endpoint a `UdpSend` rule of its originating Net covers. It discards every
other datagram before it reaches a slot. So an opened socket hears only from endpoints its
program may already send to, and it holds no state about which peers it contacted. A
program that wants general ingress binds with a `UdpBind` rule. A client granted
`UdpSend 192.0.2.53/32 53-53` therefore receives DNS answers from `192.0.2.53:53` and
nothing else, even on the ephemeral port the kernel chose.

**Rule lookup.** The provider indexes a Net's rules of each UDP direction and family once,
when it makes the Net. For each prefix length present it keeps a hash set of prefixes, and
for each prefix its port intervals sorted and merged. A lookup probes at most 33 (IPv4) or
129 (IPv6) prefix lengths, with one binary search over intervals at each. Its cost is
bounded by the number of prefix lengths and the logarithm of the rules per prefix, not by
the number of rules. The send preflight and the ingress filter use this lookup.

Law: a UDP operation that designates an endpoint succeeds only under a matching rule of the
same direction in its originating Net, and the check is made before issue with no host
effect. An opened socket delivers a datagram only from a source that a `UdpSend` rule of its
Net covers. `net.narrow` keeps a UDP rule exactly as NET-6 keeps an address rule. The host,
a replay and a served Net make the same checks.

### NET-16: UDP sockets and batches

```hirsel core
pub opaque resource type UdpSocket
pub type Steer = Hash | Quic
pub type UdpOptions = UdpOptions(slots: u32, slot_bytes: u32, recv_bytes: u32, send_bytes: u32, busy_poll_us: u32, stamps: Option[Stamps])
pub type UdpPacket = UdpPacket(peer: Addr, at: u64, len: u64, truncated: bool, ecn: u8, stamp: Option[RxStamp])
pub type UdpTx = UdpTx(to: Addr, at: u64, len: u64, ecn: u8, dscp: u8)

pub fn udp_defaults() -> UdpOptions noalloc

pub fn udp_open(n: Net, v6: bool, opts: UdpOptions) -> Result[UdpSocket, NetError] waits
pub fn udp_bind(n: Net, a: Addr, opts: UdpOptions) -> Result[(UdpSocket, Addr), NetError] waits
pub fn udp_bind_group(n: Net, a: Addr, opts: UdpOptions, members: u16, steer: Steer, mut out: List[UdpSocket]) -> Result[Addr, NetError] waits
pub fn udp_recv(mut s: UdpSocket, mut buf: Bytes, mut out: List[UdpPacket], until: Until) -> Result[u64, NetError] waits
pub fn udp_try_recv(mut s: UdpSocket, mut buf: Bytes, mut out: List[UdpPacket]) -> Result[u64, NetError] waits
pub fn udp_send(mut s: UdpSocket, data: Bytes, pkts: List[UdpTx], until: Until) -> Result[u64, NetError] waits
pub fn udp_local_addr(s: UdpSocket) -> Result[Addr, NetError] waits
```

`NetError` has two further variants used by UDP:

- `Oversize(max: u32)` (below).
- `Exhausted`, a host resource the provider could not obtain after issue: the UDP host
  allowance, a descriptor or a socket. It is recorded like any delivered error, and
  nothing of the operation remains. The two accepts deliver it too
  ([NET-1](#net-1-socket-operation-declarations)), and of the stream operations only they do: a served Net may answer
  `Accept` and `AcceptUnix` with `Failed(Exhausted)`, and that reply to any other stream
  `NetOp` fails the server with `Fail`.

`UdpSocket` is a mechanical resource of logical size 8. It is `send` and `cross`
([CONC-2](tasks.md#conc-2-the-send-bound)): like `Socket` and `Listener`, it may move to
another unit, so one unit per core can own its socket. It is move-only and never
`shareable`. Its authority is the Net it was made from:

- `udp_open` makes a socket of one family that the kernel binds to an ephemeral port at its
  first send, as a TCP connect takes an ephemeral local port with no `Listen` rule. It needs
  no `UdpBind` rule. An IPv6 socket is `IPV6_V6ONLY`. The socket becomes **receiving** when
  a `udp_send` on it returns `Ok(k)` with `k ≥ 1`. Before that, `udp_recv`, `udp_try_recv`
  and `udp_local_addr` return `Denied` before issue, even after a send that failed or committed
  nothing (Linux may already have bound a port, `af_inet.c:850-852`). It then receives under
  the ingress rule of NET-15.
- `udp_bind` needs a `UdpBind` rule (NET-15). It returns the socket, which is receiving at
  once, and its bound endpoint, with the kernel's port when `a.port` is 0. An IPv6 bind is
  `IPV6_V6ONLY`, so a v6 socket never receives or sends IPv4.
- `udp_bind_group` binds one kernel socket to `a` and returns `members` (2 to 65,535)
  **member** handles of it, appended to `out` in member order. `out`'s spare capacity must
  hold `members`, or the call returns `Denied` before issue. The host reads every datagram
  that reaches the socket and dispatches it to one member chosen by `steer` (below). Each
  member is a `UdpSocket` that receives only its own datagrams, sends from the group's
  endpoint and moves between units on its own.
- `udp_send` checks every packet's `to` against `UdpSend` (NET-15). A packet whose `to` is of
  the other family than the socket's returns `Denied` before issue with nothing sent.

**Options.** `slots` is the number of receive slots and `slot_bytes` the size of each; both
are explained under the receive pool below. `slots` must be a power of two from 1 to 32,768
and `slot_bytes` a multiple of 8 from 1,536 to 65,792. `recv_bytes` and `send_bytes` request
the socket's kernel receive and send buffer sizes in bytes (`0` keeps the host's default;
values above `2^31 − 1` are invalid). Invalid option values return `Other(22)` (`EINVAL`)
before issue. Every option has an effect on every provider; there is no option a host may
ignore. On the host, each explicit buffer size is bounded by the process's `host.udp.kernel_bytes`
allowance (Host allowance below) and by the kernel's ceiling: a request over either bound is
refused with `Exhausted`, never silently clamped. On Linux, `SO_RCVBUF` and `SO_SNDBUF` double
the requested size in the kernel to account for per-datagram bookkeeping (`socket(7)`), and the
kernel silently clamps requests above `net.core.rmem_max` or `net.core.wmem_max` before
doubling; the host reads each option back and refuses creation with `Exhausted` if the granted
size is below `2 × requested`. On macOS, `SO_RCVBUF` and `SO_SNDBUF` are not doubled, and the
host likewise reads each option back and refuses creation with `Exhausted` if `setsockopt`
fails or the granted size is below `requested`.

**Datagram sizes.** A datagram payload is at most 65,507 bytes on IPv4 and 65,527 on IPv6,
the largest a UDP header's length field and the IP header allow without jumbograms. A send
packet over its family's maximum returns `Oversize(max)` before issue with nothing sent. This
static maximum is the only size checked before issue. The host sets
`IP_MTU_DISCOVER`/`IPV6_MTU_DISCOVER` to `PMTUDISC_PROBE`, so the sender never fragments
a datagram. In that mode the kernel compares a send with the outgoing device's MTU, not the
path's (`ip.h:455-458`, `ip_output.c:1302-1303`). A packet the kernel refuses for its size
at the send (`EMSGSIZE`) is `Oversize(0)`. A packet the kernel accepts may still exceed a
smaller link further along the path and be dropped there. A committed packet therefore
proves nothing about the path MTU: a program learns it from its protocol's
acknowledgments or losses, as RFC 8899 probes do. An empty datagram is a datagram.

**Receiving.** `udp_recv` waits until at least one datagram is queued for the socket or its
deadline passes, then delivers a batch:

1. Datagrams are taken in the socket's arrival order. For each, the host appends its payload
   to `buf` at offset `at` (the length of `buf` before that append) and appends one
   `UdpPacket` to `out`. `peer` is the source address and port. `ecn` is the two ECN bits of
   the IP header's traffic class (RFC 3168), read with `IP_RECVTOS`/`IPV6_RECVTCLASS`.
2. The first datagram is always delivered: when its payload is longer than `buf`'s spare
   capacity `r`, exactly `r` bytes are appended, `truncated` is true, `len` is its whole
   length and its rest is lost, as in [NET-14](#net-14-unix-datagrams). This holds for
   every datagram, including one split from a `UDP_GRO` record: a record carries no mark
   that a program, a recording or a served Net could see. A datagram that was a whole record
   and is longer than one slot's payload room (`slot_bytes - 256`) is truncated to that room
   the same way, before it reaches `buf`, and `len` is still its whole length.
3. Each later datagram is delivered only whole: a datagram that does not fit `buf`'s
   remaining spare capacity, would need an entry beyond `out`'s spare capacity, or was cut by
   its slot, stays queued for the next receive, where it is first. So batching never
   truncates a datagram and never loses one.

Splitting and truncation happen at two separate stages. The host splits a record and applies
the cut-record rule (Order and loss) when it takes the record from the kernel, before an
intake steers it and before a datagram reaches a queue. Only whole datagrams leave a GRO
record. Capture can truncate a datagram from an ordinary record to the slot's payload room.
Delivery into `buf` then applies steps 1 to 4. Take a 2,400-byte record of stride 1,200,
one spare entry and `r = 100`.
The receive delivers the first datagram with `len` 1,200, 100 appended bytes and
`truncated` true. The record's cursor moves past that datagram, so the second datagram is
first at the next receive. With two spare entries and `r = 100`, the batch is the same
single truncated datagram, since the second does not fit (step 3).
4. A batch ends when the queued datagrams run out, `out` is full or the next datagram does not
   fit. It never waits for more after the first.

`udp_recv` returns the number of datagrams delivered and admits nothing: the caller's spare
capacities bound the batch, as `host.resolve` does (NET-11), and a receive writes only into
`out`'s spare entries. Its checks run in this order. A socket that is not receiving returns
`Denied` before issue. Otherwise, with `out` spare capacity 0, it returns `Ok(0)` at once,
takes nothing from the queue and does not wait. Every other receive delivers at least one
datagram or returns an error.

**Trying a receive.** `udp_try_recv` delivers the datagrams already queued for the socket
without waiting. It never parks its task and never arms socket readiness. Its batch, its
bounds, its checks and its steps are `udp_recv`'s, and it reads and filters the kernel queue
under the same poller-turn budget. When no datagram is queued, or the turn's budget is spent
before a read can start, it returns `Ok(0)` at once and takes nothing from the queue. So a
program that drains its sockets once per tick, as a game server does, can call it on every
socket and never waits on one that is quiet.

The kernel may coalesce datagrams with `UDP_GRO`. The host delivers such a coalesce as its
individual datagrams. A **record** is one message the host takes from the kernel, of aggregate
length `L` (the message's whole length, `MSG_TRUNC`). The host splits it this way:

- A record without a `UDP_GRO` control message is one datagram of length `L`, including when
  `L` is 0.
- A record with a complete `UDP_GRO` control message (a native `int`, `udp.h:164-172`) whose
  stride `S` is positive is the datagrams that start at offsets `0, S, 2S, …` below `L`, each
  of length `min(S, L − offset)`. At stride 1,200, 2,417 bytes are datagrams of 1,200, 1,200
  and 17 bytes, and exactly 2,400 bytes are two of 1,200.
- A record whose control data the kernel cut (`MSG_CTRUNC`) or whose `UDP_GRO` stride is not
  positive has no boundaries the host can establish. It is a named discard (Order and loss).
  The host's control space holds every control message it enables, so Linux 7.0 never cuts
  it.

Every datagram of one record gets the record's source and ECN bits. Linux merges only
segments of one flow whose traffic class matches, and ends a coalesce after a shorter
segment (`gro.h:452`, `gro.h:466-472`, `udp_offload.c:745-778`). A record holds up to
128 datagrams: a local `UDP_SEGMENT` send can reach a GRO socket unsegmented, since
`UDP_GRO` sets `ACCEPT_L4` (`udp.c:3085`, `udp.c:2517`, `UDP_MAX_SEGMENTS`). A record that a
batch delivered only in part stays in its slot with a cursor at its next datagram. The rest is
delivered from there, with no copy beyond the copy to `buf`. There is no receive timestamp,
no destination address and no interface index in
W0.1. The ECN field is the one control datum a QUIC sender needs to validate ECN
(RFC 9000 §13.4.2); the others have no consumer yet.

**Sending.** `udp_send` sends `pkts` in order: packet `i` is the bytes
`data[at, at + len)` to `to` with the traffic class byte `dscp << 2 | ecn` (`IP_TOS`/
`IPV6_TCLASS`): Differentiated Services code point `dscp` (RFC 2474) in the high six bits
and ECN bits `ecn` in the low two. Each `at + len` must be at most `data`'s length, each
`ecn` at most 3 and each `dscp` a code point the socket's Net permits
([NET-6](#net-6-network-rules) `allowed_dscp`; code 0 alone by default), or the call returns
`Denied` before issue with nothing sent. ECN bits are independent of the permitted set. The whole list is validated before anything is issued:
every bound, every size, every family and every `to` against NET-15. One failing packet
refuses the whole call with nothing sent. The call returns `k`, the number of packets
committed: packets `0..k` were each handed to the kernel exactly once as one datagram, and
none after them was. Each packet commits whole or not at all; there is no partial datagram,
and an empty packet that commits is one datagram of zero bytes on every backend.

The call returns an error only when it committed nothing. When it commits `k ≥ 1` packets
and then stops, it returns `Ok(k)`, and the reason it stopped is not reported. The stop
might be a kernel refusal of packet `k`, the deadline or a cancellation between windows.
The kernel can discard a refusal after a partial batch (`sendmmsg(2)`, BUGS;
`socket.c:2752-2753`), so the call does not promise one. A later call that resends from
packet `k` reports that send's own outcome, which may be a success. The host never issues
a committed packet again. The call waits while the socket's send buffer is full and keeps
one absolute deadline through readiness retries. At the deadline it returns the `k`
committed so far, or `TimedOut` if none.

**GSO trains.** A program sends a GSO train by listing equal-length packets to one peer one
after another. The host groups each run of consecutive nonempty packets with the same `to`
and traffic class into one `UDP_SEGMENT` send. Every packet of a run has one length except
the last, which may be shorter and nonempty. A run holds up to 64 packets and at most 65,507 bytes in
all. An empty packet is never part of a train: it ends the run before it and is issued alone.
A train the kernel accepts is one kernel message and commits all its packets together, so it
adds all of them to `k` at once. A train the kernel refuses commits nothing, and when the
host resends it as single datagrams (NET-17, GSO refusal) those commit one at a time and can
stop partway like any other packets. The grouping changes the number of kernel crossings and
never which bytes reach the wire or their order. It may change where a send stops: within
one execution `k` obeys the prefix law below, but two executions of the same list need not
stop at the same `k`.

**Order and loss.** UDP may drop, duplicate and reorder datagrams on the network, and the
kernel drops datagrams when a socket's receive queue is full. The host adds none of these,
with exactly these named exceptions, which `std.sim.udp` models in the same way:

- an opened socket discards a datagram from a source outside its `UdpSend` rules (NET-15);
- a group discards a datagram steered to a member that is dropped, or whose queue is full
  (below);
- a `UDP_GRO` record that its slot cut (its length `L` above the captured bytes) loses every
  datagram not wholly captured. The host keeps the datagrams that end within the captured
  bytes and discards the rest, including a partly captured one. So the cut never truncates
  a datagram, though a short `buf` can still truncate a kept one that is first in a batch
  (Receiving, step 2). With 65,536 captured bytes, a stride of 1,200 and
  `L` above 65,536, it delivers 54 datagrams. Linux 7.0 keeps a UDP coalesce below 65,536
  bytes (`gro.c:116-119`, `gro.c:226`) and a local GSO send below the family maximum, both of
  which a 65,536-byte payload room holds, so this happens only if a kernel breaks that bound;
- a record whose boundaries cannot be established (above) is discarded whole.

Apart from these, every datagram the host takes from the kernel is delivered once, in the
kernel's order. The host never drops one to make room.

**Groups and steering.** A group is one kernel socket bound without `SO_REUSEPORT`, so no
other socket, of this run or of any process of the same user, can share its endpoint (the
kernel admits a same-user socket only when both set the option, `udp.c:157-159`). The host
owns all dispatch. Its **intake**, the group's own pool of `slots` slots and the kernel
socket, lives on the poller of the slot where `udp_bind_group` ran, for the group's whole
life. The intake splits every record into its datagrams first and steers each one alone, so
two connections on one address and port tuple can reach two members. It copies each datagram
into its member's queue, a ring of `slots` entries of `slot_bytes` each.

**Member queues.** A member's queue has one owner for the group's whole life: the intake. It
is a single-producer, single-consumer ring in host memory. The intake is its only writer, and
the unit holding the member handle, wherever it runs, is its only reader. Moving a member
moves only the right to read. The queue, its entries and its capacity stay where they are,
so a move hands over no datagrams and needs no ordering between owners. The intake takes a
queue entry before it copies, and when the queue is full it discards that datagram and goes
on. A full member queue therefore holds a bounded number of datagrams, and a datagram for a
full member never takes another member's entry.

Notifications carry no datagrams. Each member has two **waiter words** in host memory, one
for its reader and one for its writer (below). A word is empty or names a waiting call: its
poller and its token. A reader and the intake follow one protocol:

- **Reader.** A `udp_recv` that finds its queue empty stores its waiter in the reader word,
  issues a sequentially consistent fence (`fence(SeqCst)`), and then loads the queue's write
  index again. If the queue is now nonempty, it swaps the word back to empty and reads. Only
  if the queue is still empty does it park on its poller.
- **Intake.** After each turn's copies to a member, the intake stores the queue's write index
  (release), issues `fence(SeqCst)`, and then swaps the member's reader word to empty. If
  the swap returned a waiter, the intake posts one wake to that waiter's poller. Several
  datagrams in one turn still give one wake.

The two fences make this a Dekker handshake. Both fences are in the single total order of
sequentially consistent operations, so whichever comes second sees the other side's
store. If the intake's fence is second, its swap finds the waiter and posts a wake. If the
reader's fence is second, its recheck finds the datagram and it does not park. Release and
acquire alone would let both sides miss. The swap is a read-modify-write, so exactly one
party takes a published waiter: the intake, which then wakes it, or the reader, which then
reads.

The wake stays observable between the reader's last check and its park. A wake is a
completion posted to the reader's poller's readiness ring (or a write to the epoll
backend's eventfd). That ring keeps it until it is reaped, and a poller's wait returns at
once while a completion is queued. A wake the destination ring refuses (`EOVERFLOW` from
`MSG_RING`, `msg_ring.c:136-141`) stays pending at the intake. The intake's poller does not
block while a wake is pending, and it retries the wake at its next turn. A wake the
destination ring drops on overflow is recovered by that poller (NET-17, Lost readiness): its
wait returns `EBADR`, and every reader and writer parked on it rechecks.

A reader leaves the waiting state by a wake, a deadline or a cancellation. On a deadline or
a cancellation it swaps its word to empty. If the swap returns empty, the intake has already
taken the waiter and a wake is in flight. That wake later reaches a call that is no longer
waiting and is ignored,. A member moves only between calls,
because a waiting call holds the handle. So a published waiter never travels with a move.
The new reader checks its queue when it attaches and before every wait. A wake to the old
poller is harmless.

**Member writers.** Every member sends through the group's one kernel socket, from the
thread of the unit that holds it, so several members can find the send buffer full at once.
Each member has at most one call in flight, so it has at most one writer. The group's
readiness watch lives on the intake's poller (NET-17), and the intake owns the writer words
of all `members` members. A member whose window gets `EAGAIN` waits this way:

- **Writer.** It stores its waiter in its writer word. It links its member into the
  group's **writer list** unless the member is already linked, using a sequentially
  consistent compare-and-swap on the list's head. It then issues `fence(SeqCst)` and
  retries the same window once. If the retry commits or fails with any error but `EAGAIN`,
  it swaps the word to empty and goes on. Only on a second `EAGAIN` does it park.
- **Intake.** When it reaps a writable edge for the group's socket, or recovers lost
  readiness (NET-17), it issues `fence(SeqCst)` and then takes the whole writer list by
  swapping its head to empty. For each member on it, it clears the member's linked mark
  and swaps the member's writer word to empty. It posts one wake for each waiter it took,
  to that waiter's poller (locally when the poller is its own). Empty words from cancelled
  or timed-out calls still take one visit. The poller visits at most 64 writer nodes per
  turn across all groups and keeps the unfinished list for the next turn.

A readiness result reports the socket's whole mask, so a receive edge on a writable socket
also carries `EPOLLOUT`. Taking an empty list costs one swap. Traversal costs one step for
each linked node, including nodes whose waiter word is empty.

The intake wakes every published writer, not one, so no writer's waiter replaces another's.
Each woken writer retries, and one that gets `EAGAIN` again publishes again before it
retries. The guarantee is the kernel's writability rule, the one epoll gives any writer. A
send gets `EAGAIN` only while the queued send bytes are at least `sk_sndbuf`
(`sock.c:2983`). The kernel posts a writable edge when it frees send space while the queued
bytes are below half of `sk_sndbuf` (`sock_writeable`, `sock.h:2631-2640`,
`sock.c:2668-2693`, `sock.c:3617-3636`). The intake's multishot poll stays on the socket's
wait queue, so `skwq_has_sleeper` is true. A parked writer is therefore woken once its
socket's queue drains below half. While the queue sits between half and full, a send would
succeed and no edge fires, so a writer can stay parked with some space free. As with
readers, the race between publishing and parking is closed. A writer's retry that finds the
buffer full ran after its publish and fence. The edge that later reports the drain below
half is reaped after that free, and the free came after the retry read the full buffer. The
intake's fence follows the reap. The retry's read of the socket's
allocation is coherence-ordered before the free, and the free happens before the intake's
fence through the completion's release and the reap's acquire. So the writer's fence
precedes the intake's in the total order (C++20 [atomics.order]/4), and the intake's swap
sees the published waiter. A writer's deadline or cancellation swaps its word to empty, and a wake that was
already taken is ignored, as for a reader. A member's drop empties its writer word with the
rest of its state. At most `members` wakes go out per edge. They wake waiting calls and carry
no datagrams. A standalone socket has one handle and so one writer. Its writable wait stays
on its owner's poller, unchanged.

`steer` picks the member for one datagram, from the datagram and its source alone. Every
provider, the host and `std.sim.udp` compute it with the same function:

- `Hash` is `fnv1a64(key) mod members`, where `key` is the family tag (`04` or `06`), the
  source address in network order (4 or 16 bytes) and the source port (2 bytes,
  big-endian), and `fnv1a64` is 64-bit FNV-1a (offset `0xcbf29ce484222325`, prime
  `0x100000001b3`, each byte XORed then multiplied, modulo 2^64). One source endpoint
  always reaches one member. [Steering laws](https://github.com/hirsel-lang/quic/blob/a5748c22884d8d3458ca756599f0e289aff046d4/steer_laws.hirsel).
- `Quic` reads only QUIC's version-independent header (RFC 8999 §5), so it treats v1, v2
  and every other version alike. A server using it issues every connection ID in this
  format: one first octet the server chooses (QUIC-LB keeps it for config rotation), then
  the owning member's index as a big-endian `u16`, then a nonce. It is at least 3 bytes,
  and 8 or more is recommended. A **member field** is that `u16` when it is below `members`.
  - A long-header datagram (`byte0 & 0x80`) has DCID length `d` at offset 5 and the DCID at
    offsets `6..6+d`. When the datagram is shorter than 6 bytes or than `6 + d`, the datagram
    steers by `Hash`. When `d ≥ 3` and bytes 7 and 8 form a member field, it goes to that
    member. Otherwise, when `d ≥ 1`, it goes to member `fnv1a64(DCID) mod members`, and when
    `d = 0` it steers by `Hash`.
  - A short-header datagram has its DCID at offset 1 and carries no length for it. When it is
    at least 4 bytes and bytes 2 and 3 form a member field, it goes to that member; otherwise
    it steers by `Hash`.
  - An empty datagram steers by `Hash`.

  So a client's first Initial, its retransmissions and its 0-RTT packets share one DCID and
  reach one member. An Initial after a Retry, and every Handshake and short-header packet,
  carries a DCID the server issued and reaches the member it names. A Retry token or a
  Handshake that names a member reaches that member whatever the source address. A
  client-chosen DCID whose bytes 1 and 2 happen to form a member field also goes to that
  member, which is still a function of the DCID.

Steering gives affinity only. A sender chooses its source address (spoofed) and its DCID
bytes, so it can aim every datagram at one member. Steering promises no fairness and
authenticates no peer. A member queue bounds only the datagrams resident for its member.
Every member still shares the kernel receive queue, the intake's core and the poller's turn
budget, so a flood aimed at one member does slow the others. They lose only what the kernel
or their own full queues drop.

A member index is fixed for the group's life. Dropping a member retires its queue (below).
From then on, the datagrams steered to it are discarded until the last member is dropped and
the kernel socket closes. A program that stops serving a member keeps it, or rebinds the group.

**Endpoint query.** `udp_local_addr` returns the bound endpoint, which for a member is the
group's. An opened socket that is not yet receiving gets `Denied`. The query borrows, admits
nothing and waits only as NET-1's queries do.

**The receive pool.** Each socket owns a receive pool of `slots` slots of `slot_bytes` each.
The host receives into a slot and copies the payload to the caller's `buf` at delivery, so a
slot is never lent to program memory. A slot returns to the pool once every datagram in it has
been delivered.
The first 256 bytes of each slot are reserved for the host's per-record header (the source
address, the control messages, and the record's length and cursor, NET-17); the rest is the
slot's payload room. When `slot_bytes` is 65,792 the payload room is 65,536. That is more
than any coalesce Linux 7.0 builds (see Order and loss), and the host enables `UDP_GRO`. With
any smaller value it does not, because the kernel truncates a coalesced datagram to the buffer
it is given and the datagrams after the cut would be lost (`udp.c:2093-2098`). This is the
rule that `quinn-udp` states for its receive buffers (`quinn-udp/src/unix.rs:133-141`), made
a program-visible choice: a socket that many small flows reach wants many small slots; one
that a few fast flows reach wants few large ones. A group's intake pool and each member's
queue have the same `slots` and `slot_bytes`.

**Charges.** The pool is run memory that the program sized, so it is charged, unlike other
host memory behind a provider ([MEM-19](budgets.md#mem-19-limits)). The host charges these
amounts, each computed in exact arithmetic (a product above `2^64 − 1` is refused as
MEM-22 says):

- `udp_open` and `udp_bind` admit `slots × slot_bytes` bytes.
- `udp_bind_group` admits `(members + 1) × slots × slot_bytes`: the intake pool and one queue
  per member.

Each admission happens before issue, against the limit current at the call, together with
each result handle, in one admission. A refused admission raises `Capacity` with no host
effect. The charge is the same on io_uring, on epoll, on a replay and against a served Net,
because it is computed from the options and `members` alone
([CAP-5](capabilities.md#cap-5-provider-operations)). A group whose host creation fails
after admission, partly or wholly, closes what it made. It then returns the whole charge
once, after that is retired, and delivers the error. No member handle exists for a group that
failed. The pool's record keeps its payer when the socket moves to another task or unit
([MEM-20](budgets.md#mem-20-limit-records-and-hand-over)).

The charge outlives its payer the way every MEM-20 charge does. When the paying limit ends,
its record joins its parent's, and the parent keeps holding the socket's bytes as part of the
reservation it gave. A helper's join is such an end. CONC-15 lists the socket's charge among
the survivors that the join does not refund, whatever route the handle left by (the
helper's result, a connection, or a drop whose retirement is still pending at the join). With
nested helpers the record leads on, join by join, to the nearest limit still live. Only the
retirement refunds the charge, to the limit the record leads to at that moment.

**Retirement.** A dropped socket's charge stays held until its host backing can be freed.
The pool, its kernel registration and its descriptor are torn down first. That point is a
**retirement**, and only then does the charge return as a refund to the limit its record
leads to (MEM-20). Dropping cannot wait, so the drop starts retirement and returns, and
retirement completes later as an input event of the **refunded unit**: the unit of the live
limit that the record leads to when the retirement completes
([CONC-10](tasks.md#conc-10-event-order), [CONC-15](tasks.md#conc-15-units)). That unit
folds it at its next semantic event, as it folds any cross-unit refund. The tape records
`Retired(ordinal)` at that position. A group intake uses its first member's ordinal with
an intake bit. An admission on replay sees exactly the refunds the recorded run saw. A later open whose admission comes
before that event sees the old charge still held and can be refused. A pool's credit
therefore never funds a new pool while the old one's storage is still live.

- **Retiring a socket** removes its readiness watch, closes its descriptor and frees its
  pool (NET-17, Teardown). No step waits for a completion. The kernel holds no pointer into
  the pool between `recvmmsg` calls. Datagrams still
  queued in the kernel or the pool are discarded, and there is no linger.
- **Retiring a member** stops the intake's dispatch to it and frees its queue at the intake's
  next turn. The intake pool retires with the kernel socket, after the last member's
  retirement.
- **Retiring on a served Net** happens when the server takes the socket's `Released` call.
  A sealed port takes no more calls, so the seal retires every socket id of the port that has
  been dropped and whose `Released` the server had not taken, all at the seal. A socket
  dropped after the seal retires at its drop. Either way the refunded unit records
  `Retired(ordinal)` as an input event, ordered after the seal. A replay supplies the
  recorded position.

A run that ends first discards its retirement events with the rest of its state.

**Host allowance.** The kernel's socket queues use host memory sized either by the host's defaults
(`net.core.rmem_default` and `wmem_default` on Linux, `net.inet.udp.recvspace` and
`net.inet.udp.maxdgram` on macOS) or by the socket's explicit `recv_bytes` and `send_bytes`
options, which no program limit pays for. The host therefore binds one
[`host.udp.kernel_bytes`](../operator-settings.md#host-udp-kernel-bytes) allowance per native
host process at its first native UDP open. A socket reserves the sum of its receive and send
sizes (each explicit when nonzero, else the host default observed at that boundary) until
retirement. Each individual requested size and their sum must fit within `host.udp.kernel_bytes`
and the remaining allowance; a request over the bound is refused with `Exhausted`, never
clamped. A group reserves that amount once for its one kernel socket. Runs in the process
share the allowance. An unfunded reservation, a kernel buffer ceiling refusal, or a descriptor
or socket the kernel refuses returns `Exhausted` with nothing created. The recording records
the refusal. Served Net has no kernel reservation. This admission is independent of the
program's MEM-21 charge.

The allowance counts nominal queue sizes: for default-sized buffers it counts the defaults
observed at the first native UDP open, and for explicit sizes it counts the requested
`recv_bytes` and `send_bytes` (before Linux's `2×` kernel doubling for bookkeeping). The
kernel sets default-sized sockets at creation from the defaults current then, and an operator
can change those defaults after the host opens. The kernel can also queue one datagram beyond
the receive limit when the queue is empty. A physical ceiling across processes is operator
policy, set through the kernel's `net.ipv4.udp_mem` or a cgroup memory limit.

**Steps.** Each operation is one call step ([MEM-30](budgets.md#mem-30-step-bounds)), and a
UDP batch takes further steps, all taken from the call's arguments before issue:

- `udp_recv` and `udp_try_recv` take one **entry step** for each 64 entries, or part of 64, of `out`'s spare
  capacity. It also takes one **byte step** for each 16 KiB, or part of 16 KiB, of
  `min(r, e × (slot_bytes − 256))`, where `r` is `buf`'s spare capacity and `e` is `out`'s
  spare entries. That is the most it can deliver.
- `udp_send` takes one entry step for each 64 packets, or part of 64, of `pkts`. It then
  validates the list (the entry steps pay for this, since each packet costs a bounded rule
  lookup, NET-15). Then it takes one byte step for each 16 KiB, or part of 16 KiB, of the sum
  of the packets' `len`. Overlapping slices count once per packet, and the sum is the same
  whatever commits or is retried.

The products and sums are exact: `e × (slot_bytes − 256)` and the sum of `len` are computed
in 128-bit arithmetic before the minimum and the rounding, so neither wraps. The rounded step
counts are taken as MEM-30 takes a bulk charge, with the same slice ends.

Steps never depend on how many datagrams arrive or commit, so a bound stops a run at the same
step on the host, on a replay and against a served Net. The byte steps bound copying as
`crc32c.update`'s 16 KiB chunks bound hashing. The host's own work outside calls takes no
program steps: an intake's reading and dispatch, an opened socket's ingress filter and the
discards. The poller's turn budget bounds it instead (NET-17).

**Deadlines and cancellation.** Each operation keeps one absolute deadline through readiness
retries and is a cancellation point at issue and while it waits
([CONC-7](tasks.md#conc-7-cancellation-points)). A receive or send that has committed
delivers its result even when cancellation arrives later. For a send, that result covers
only the staged prefix committed to UDP. A cancellation or a
deadline can stop a send only between two `sendmmsg` windows (NET-17), never inside one kernel
message. An accepted train is therefore never split, while a refused train resent as single
datagrams can stop between them. A cancelled
send returns `Aborted` only when it committed nothing; otherwise it returns the `k` committed.

**Dropping.** Dropping a socket starts its retirement (above). Dropping a member also ends
dispatch to it. It leaves the intake and every other member's queue as they were. The
group's kernel socket closes at the retirement of its last member.

Laws:

- On a receiving socket with `out` spare capacity `e ≥ 1`, a receive delivers at least one
  datagram, and the first one with room `r` appends exactly `min(r, room, len)` bytes. Here
  `room` is the slot's payload room, and `truncated` equals `len > min(r, room)`. Every later
  datagram of the batch is whole, and `at` of each entry is the length of `buf` before its
  payload. With `e = 0` the receive returns `Ok(0)` and takes nothing. Across successive
  receives, the datagrams delivered are exactly what the host took from the kernel for this
  socket or member, in order, less only the named exceptions of Order and loss. Truncation
  has exactly two causes: a datagram that is first in its batch and longer than `r`, and a
  datagram that was a whole record longer than `room`. The cut-record exception discards,
  and never truncates.
- A send returning `k` committed packets `0..k`, each once and whole, and none after them.
  This holds within each execution, whatever the host's GSO grouping, its windows or its
  backend, and when the kernel refused a GSO train that the host resent as single datagrams.
  Two executions may return different `k`. An empty packet commits as one datagram.
- The charge admitted at open, bind or group creation equals the refund at retirement. It
  depends only on the options and `members`. No refund comes before the retirement of the
  storage it paid for.
- A member's index never changes while the group lives. Every datagram the intake takes goes
  to the member `steer` names, or is discarded under a named exception. No socket outside the
  group receives a datagram sent to the group's endpoint.

**Moving between units.** A standalone socket (from `udp_open` or `udp_bind`) moved to
another unit keeps its descriptor, its bound endpoint, its pool and its pool's payer. The
host moves with it every record it took from the kernel but had not delivered, including the
unread rest of a partly delivered record with its cursor. These are delivered first on the
new owner, before anything the new poller reads. So a move never loses, repeats or reorders
a datagram. A member moves differently (Member queues): it keeps its group index and its
pool's payer, while its queue, the intake and the kernel socket stay with the intake. Only
the right to read the queue moves.

Law: for any interleaving of moves and receives, the datagrams delivered across all owners
are, in order, the datagrams of the host's own dequeue trace for that socket or member, less
the named discards of Order and loss. For a standalone socket the trace lists each datagram
the host kept after splitting the records it took from the kernel and filtering them. For a
member it lists each datagram the
intake wrote into the member's queue. The ingress filter, a full queue, a dropped member and
a cut record discard before that point, so they never appear in the trace. The harness is the
existing socket-transfer tests (`crates/hirsel-rt-reactor/src/reactor/tests.rs`). Its oracle is
that trace, not the sender's sequence: a loopback kernel may drop on a full queue, and only
the trace tells that drop from a transfer error.

**Replay.** The grant snapshot holds each UDP rule's direction, prefix and ports. An issue
holds the Net or socket ordinal, the endpoint or family, the options, `members` and `steer`,
the spare capacities of `buf` and `out`, the packets and their bytes for a send, and the
deadline. A delivery holds one of:

- the new ordinals and bound endpoint, including the port selected for a port-zero bind;
- the delivered datagrams (peer, length, truncation, ECN and appended bytes), or, for a
  `udp_try_recv` that found nothing queued, `Ok(0)` with no datagram;
- `k`;
- the endpoint a `udp_local_addr` returns, since creation recorded port 0 for an opened
  socket and a send delivers only `k`;
- the error.

A replay supplies the recorded datagrams and touches no socket. Which datagrams formed a
batch is part of the record, so a replay delivers the same batches. A retirement is recorded
as `Retired(ordinal)` at its position in the refunded unit's order. Dropping a host-issued
`UdpSocket` is the provider's `CLOSE` at its position.

Every creation delivery, recorded or served, passes one **creation validator** before any
handle exists. It checks the count, the ids and the endpoint against the operation:

- `udp_open` gets exactly one new ordinal. Its endpoint is the family's unspecified address
  with port 0, since the socket is not yet bound; the bound port becomes visible only through
  `udp_local_addr` once the socket is receiving.
- `udp_bind` gets exactly one new ordinal, and `udp_bind_group` exactly `members` ordinals in
  member order. The endpoint has the request's family and address. Its port equals the
  request's when that is nonzero, and is nonzero when the request's is 0.
- Every ordinal is nonzero and fresh. A served reply's ids `first` to `first + count − 1` must
  not wrap past `2^64 − 1`, and none may be live on the port.

Every receive delivery, recorded or
served, passes one validator before any buffer changes. It checks that the count is from 1
to the spare entries, and that the packet records satisfy the receive law for the recorded
`r` and slot room. It checks each `len` against the family maximum, each `ecn` against 3,
and each peer's family against the socket's. Finally, the appended bytes must total the
sum of the records' appended lengths. A replay delivery also checks each peer against an
opened socket's `UdpSend` rules, since recording captured the delivery after ingress
filtering. A send delivery passes when `k` is at most the number of packets. A replay
delivery that fails is `Corrupt`.

**Served UDP.** A `provide.net` Net permits every UDP endpoint through one internal rule of
each UDP direction, as served Unix does (NET-14); intersecting it with a concrete rule gives
the concrete rule. Its port receives these calls in addition to NET-14's:

```hirsel core
pub type UdpNetOp = UdpOpen(v6: bool, slots: u32, slot_bytes: u32, recv_bytes: u32, send_bytes: u32, busy_poll_us: u32, stamps: Option[TimestampConfig]) | UdpBind(addr: Addr, slots: u32, slot_bytes: u32, recv_bytes: u32, send_bytes: u32, busy_poll_us: u32, stamps: Option[TimestampConfig], members: u16, steer: Steer) | UdpRecv(socket: u64, room: u64, entries: u64) | UdpSend(socket: u64, data: u64, pkts: u64) | UdpLocal(socket: u64) | UdpTryRecv(socket: u64, room: u64, entries: u64)
pub type UdpNetReply = UdpSockets(first: u64, count: u16, addr: Addr) | UdpPackets(count: u64)
pub type UdpStaged = UdpStaged(peer: Addr, len: u64, appended: u64, ecn: u8, stamp: Option[RxStamp])
pub fn fill_packets(mut s: Served[NetOp], mut c: Call[NetOp], take p: List[UdpStaged]) -> u64
```

These variants join `NetOp` and `NetReply`. `UdpSend` is answered with the existing
`Count(k)`, `UdpLocal` with `Address`, and any call with `Failed`. For `UdpSend`,
`provide.payload` field 1 is the caller's data and field 2 is the packet list in order.
Each packet is 36 bytes: family (0 for IPv4, 1 for IPv6), address high and low words,
port, offset, length and traffic class (`dscp << 2 | ecn`, as Sending writes it). The family
and traffic class are one byte each, the port is two bytes,
and the other words are eight bytes each. Multibyte fields are little-endian.
A `UdpBind` with `members` 1 is `udp_bind`. A served receive stages two things apart:

- **payload bytes** with `provide.fill`, at most `room`;
- **packet records** with `provide.fill_packets`, at most `entries`.

`provide.fill_packets` stages at most `entries` records and returns how many it took. Each
staged record takes 64 bytes of the **port's room** `n`, the one payer of every byte a server
keeps ([MEM-24](budgets.md#mem-24-logical-charges), Charge parity), as staged payload bytes
already do. It never takes them from the server's current limit. When the room cannot hold
every record the call would stage, `fill_packets` stages none and raises `Capacity` in the
server, as for any reply that needs more room than is left. The caller is never charged. The staged bytes return to
the room exactly once, when the call settles, whichever way it settles:

- an accepted reply, after the caller has copied the records out;
- a reply that fails validation, when the server fails with `Fail`;
- a withdrawal of the call by its caller;
- the call being dropped (its caller cancelled or ended);
- the seal of the port, for every call still staged.

The settlement takes the staging with it, so no later path can return the same bytes. With
one spare entry, 64 bytes free in the room and none in the server's current limit, the
record is staged. With 0 bytes free in the room and plenty in the current limit, the server
raises `Capacity`. The caller derives each `at` itself from the
running total of `appended`. So a receive with room 0 and one entry can still return the
peer, the whole length, the ECN bits and `truncated` (`len > appended`). A `UdpPackets(count)`
reply passes when `count` equals the staged records and they and the staged bytes pass the
validator above with `r` set to `room`. Otherwise the server fails with `Fail` before the
caller changes. After validation, the caller's runtime silently discards and counts every
peer outside an opened socket's `UdpSend` rules, using the same check as the host. It
appends the remaining packets and their bytes in order. When none remain, it queues the
same receive again with its original deadline and cancellation state. The reply succeeds
and settles its staging in either case. `UdpTryRecv` is staged and answered as `UdpRecv`,
except that its server answers at once: `UdpPackets(0)` with nothing staged is its reply
when nothing is queued, and a batch the caller's runtime discards entirely settles it with
`Ok(0)` instead of queueing it again. A `Count` reply to `UdpSend` above its packet count
fails validation the same way. A
`UdpSockets(first, count, addr)` reply answers `UdpOpen` or `UdpBind` and passes the creation
validator above. `count` must be 1 for `UdpOpen` and equal the request's `members` for
`UdpBind`. The ids `first` to `first + count − 1` must be nonzero, must not wrap, and must
not be live, and the room must hold 32 bytes for each. For `UdpBind`, `addr` has the
request's family and address, and a port that equals a nonzero request port or is nonzero
for a request port of 0. For `UdpOpen`, which names no address, `addr` is the requested
family's unspecified address with port 0. A reply that fails any check fails the server with
`Fail`, as an id reply does under the port contract. The caller validates all of this and
reserves every id before it appends any handle, so a group is created whole or not at all. The caller has already checked the rules, the options and the
handle state before queueing the call, and has admitted the pool. A simulated network
(`std.sim.udp`) is a server over exactly these calls. It decides loss, delay,
reordering, duplication and address rebinding from its seed, applies the same `steer`
function and the same named discards, and `hirsel test --sim` stands in for the host
through it.

### NET-17: UDP datapaths

NET-16's behaviour is the same on both host backends. This section describes the
Linux datapath.

**Backend.** A socket uses its owning slot's poller. The host binds
[`host.udp.backend`](../operator-settings.md#host-udp-backend) at reactor creation.
UDP and other Net sockets use the same provider. A group's intake
uses the poller of its home slot (NET-16).
Set `HIRSEL_NETWORK_SETTINGS` to the path of a typed `host_v1.Network` document
to supply the reactor's open-time settings. The native artifact takes its send-window
widths from the `[host.net]` Buck configuration or, in a Cargo build, from
`HIRSEL_NET_SEND_MESSAGES` and `HIRSEL_NET_IOVECS` at compilation.

**One datapath.** Both backends move UDP datagrams with the same system calls on the owning
poller's thread: `recvmmsg` into a pool and `sendmmsg` from the caller's `data`. A backend only
tells the poller when a descriptor is ready, by an io_uring multishot poll (Two rings, below) or by epoll. So no completion queue entry carries a datagram, a send's result
or a retirement, and a UDP socket adds one readiness watch to its ring and nothing more.

**Two rings.** On io_uring, each poller has two rings with different loss rules:

- The **readiness ring** carries producers whose completions may be lost and recovered:
  multishot readiness polls, their removals, and `MSG_RING` wakes. Its queue is shared and
  unbounded in what it is offered. It can therefore drop a completion (below), and every
  loss is recovered.
- The **completion ring** carries every operation whose completion is the only record of
  its state. Ordinary SEND and SEND_ZC share the transmit completion table. Each send
  owns its bytes through the CQE that reports the accepted prefix or error. SEND_ZC
  keeps them through any promised buffer notification. Cancellation withdraws an
  unpublished entry or names the in-flight send by its unique id. Only the send's
  result can report accepted bytes. A late result for a detached send releases the
  ring's claim without waking a replacement writer. Its queue is sized to one submission batch, and its overflow is
  kept rather than dropped. Each io_uring poller opens it at the submission depth (64
  entries) times the most completions one entry posts: two, a zero-copy send's result and
  its notification. That is 128 entries, 2 KiB of queue. A file operation and a send's
  cancellation each post one. More completions than that may be outstanding, for example
  2,048 zero-copy sends at once. The kernel keeps those it cannot post on its overflow list,
  because the ring requires `IORING_FEAT_NODROP` (`io_uring.c:628-649`). It sets
  `IORING_SQ_CQ_OVERFLOW`, and an enter with `IORING_ENTER_GETEVENTS` moves them into the
  room reaping made. Zero-copy sends may hold at most 4,096 data entries, two per send,
  which bounds the slot bytes the kernel can pin. A zero-copy send that finds no room sends
  by copying instead, the way `HIRSEL_NET_SEND_ZC` already lets a send copy
  ([HTTP](http.md)). So does one the kernel refuses with `-ENOMEM` because the user's
  memory-lock limit cannot account its pages. That refusal takes no bytes, and the socket's
  writer has no later send in flight, so the copy keeps the stream in order. A refused send
  that is not sent again, because it was cancelled before the refusal arrived or its socket
  was released, answers `-ECANCELED`, so the limit never decides a send's outcome. File operations are submitted when queued, at most one per unit. A
  CLOSE retains ownership of its descriptor through submission and completion.

The poller treats the overflow list as part of the queue. Every turn it reaps what is
posted, enters with `GETEVENTS` while `IORING_SQ_CQ_OVERFLOW` is set, and does not block
while the queue is nonempty or the overflow flag is set. So every overflowed completion is
reaped, in order, and no waiter on it stays parked. The kernel drops a completion only when
it cannot allocate an overflow entry. On this ring that would lose the only record of an
operation. The poller reads the ring's `cq_overflow` word every turn, and a nonzero word fails
the poller with a resource failure, so the process stops as `HostPoll` instead of leaving a
waiter parked. No recovery is attempted for this ring. The readiness ring holds a multishot
poll on the completion ring's descriptor, which is readable while its queue holds completions
(`io_uring.c:2240-2275`). An epoll poller adds that descriptor to its epoll set. A poller
also reads the completion ring's queue head and tail and its overflow flag, which are shared
memory, in every turn. So the completion ring can be reaped even if its readiness edge was
lost. The epoll backend has no zero-copy sends.

**Lost readiness.** The readiness ring's completion queue is shared by every producer on it.
When the queue is full, the kernel keeps an overflow entry only while it can allocate one.
Otherwise it drops the completion, counts it in the ring's `cq_overflow` word, and sets a
dropped bit (`io_uring.c:628-649`). User space maps that word at `cq_off.overflow`
(`io_uring.c:2896`). A waiter blocked in `io_uring_enter` is woken. Its wait returns `EBADR`
while the dropped bit is set, and the enter that returns `EBADR` clears it
(`wait.c:287-296`, `io_uring.c:2654-2660`). Nothing on this ring is the only record of any
state. A dropped completion can only be a readiness edge, a removal's answer, a terminal
poll completion or a wake. So the poller reads the word every turn, and treats a changed
word or `EBADR` this way:

- It treats the drop as a wake for every wake consumer it has. It drains its mailbox, marks
  every UDP source it owns runnable (below), and readies every Net waiter parked on it. Each
  waiter retries its system call before it commits a result, as after any stale edge.
  Member readers and writers recheck their queue or retry their window (NET-16, Member
  queues).
- It reaps the completion ring.
- It marks every readiness watch on the ring for replacement, since a multishot poll whose
  terminal completion was dropped has ended without notice. Recovery budgets at most 64
  submission entries per turn. Each replacement takes two, a removal and an arm. Each
  retry of a retired watch's removal takes one. Recovery carries unfinished work into the
  next turn and the poller uses a zero timeout while work remains. The sockets' waiters
  recheck after the drop, so they can resume while recovery is still running.

The recovery needs no completion of its own. A runnable source is read by a nonblocking
`recvmmsg`, and `EAGAIN` simply makes it idle. A second drop during recovery starts it
again, with every watch marked once more. Replacement is idempotent: an extra removal of a
retired id returns `-ENOENT`. So repeated drops delay readiness and lose no state. An epoll
backend drops no readiness.

**Watch identity.** Each arming of a readiness poll gets its own **watch id**: the poller
takes it from a 62-bit counter per ring, and it never repeats in the ring's life. That id is
the poll's `user_data`, and it keys the poller's watch table. The table maps an id to its
socket (slot index and full 32-bit generation) and records whether the id is the socket's
**current** watch. The socket keeps a list of its **retired** ids. A removal's `user_data`
is the id with bit 62 set, so its completion names the watch it removed. The values with the
top bit set stay reserved for wakes and transmit completions. Arming and removal follow
these rules:

- **Replace.** To replace a watch, the poller moves the current id to retired, submits a
  removal of it, and arms a fresh id as current. It never waits for the old watch to end.
- **Terminal.** When a poll completion without `IORING_CQE_F_MORE` arrives, the poller
  re-arms with a fresh id only if that id is still current and its socket still
  registered. A retired id is erased, and nothing is re-armed. A readiness result from a
  retired id still readies waiters, who retry their system calls.
- **Removal answer.** A removal's completion erases the retired id it names on `0` or
  `-ENOENT`. With `0` the poll was removed and its terminal completion follows.
  `-ENOENT` means the poll had already ended. With `-EALREADY` pending task work owns
  the poll and can keep it armed. The id stays retired and the poller retries its removal
  within the same submission budget as a replacement.
- **Teardown.** Teardown submits a removal for the current id and for every retired id not
  yet erased. A removal matches the first poll with that `user_data` (`poll.c:912-925`).
  Every live poll has a distinct id, so each removal ends exactly one poll, and no poll is
  left holding the file.
- **Recovery.** An overflow recovery replaces each current watch. It also resubmits a removal
  for each retired id still in the table, since both of that id's completions may have been
  dropped.

The counter cannot wrap in a ring's life: 2^62 arms at one per nanosecond take 146 years. A
ring that would reach the end fails its poller with a resource failure. It never reuses an
id.

**Poller turn budget.** All UDP host work on one poller shares one budget per poller turn.
The reactor binds [`host.net.udp_batch`](../operator-settings.md#host-net-udp-batch) for logical
datagrams and [`host.net.udp_bytes`](../operator-settings.md#host-net-udp-bytes) for payload bytes.
A **logical datagram** is one datagram split from a record. It counts whether it is delivered, copied
into a member queue, or discarded by the ingress filter, a full or dropped member, or the
cut-record exception. The budget covers:

- an intake's reading and dispatch;
- the reading and filtering a waiting `udp_recv` does before it can deliver. The datagrams
  it delivers are paid for by the call's own steps (NET-16), and it delivers a whole batch
  once it starts. If an expired receive's attempt runs out of turn budget, it can defer
  once for another poller turn without waiting for socket readiness.

Retirement drains nothing, so it is not on that list. The kernel's own work queueing
datagrams for a socket, which its softirq does, is not host work and not charged to a turn.

The budget is enforced before each step, and a step starts only if its worst case fits what
is left. A read asks `recvmmsg` for as many messages as the smallest of three counts: the
free slots, the logical datagrams left, and the whole slot payload rooms that fit in the
bytes left. When that count is 0, the read waits for a later turn. A copy into a member
queue starts only if the datagram's length fits in the bytes left. A slot's payload room is at most
65,536 bytes and a datagram at most 65,527, so the settings guarantee a fresh turn can
start a maximum-sized read or copy. A record can hold
up to 128 datagrams (NET-16), so the budget can end inside a record. The record then keeps
its slot and its cursor, and dispatch resumes there in a later turn.

A source with work left when the budget ends stays **runnable**: a partly dispatched record,
a kernel queue that was not read to `EAGAIN`, or a `udp_recv` still waiting. Each poller turn starts
at the runnable source after the one that started the previous turn.
[`host.net.poll_order`](../operator-settings.md#host-net-poll-order) selects which kind of
source gets the first turn when both a direct read and a group are runnable. They alternate
after that. Within a complete rotation of the runnable sources, each starts a fresh turn,
where its read or copy fits. A busy intake cannot hold the head of every turn, and no source that needs a whole room
starves behind sources that need less. Runnable sources need no fresh readiness edge. A
poller does not block while it has a runnable source, a pending member wake (NET-16, Member
queues), a nonempty completion ring or completion overflow list, or a readiness overflow it
has not handled: its next wait has a zero timeout.

**Reaping.** A turn examines at most
[`host.net.completions`](../operator-settings.md#host-net-completions) completions on each
ring, within the reactor's event reservation. It counts every completion it examines,
including removal answers, completions for retired watches, transmit completions that
ready no writer, and wakes. The rest stay queued for the next turn, whose wait then has a
zero timeout.

**Receiving.** The pool is the iovec array of a `recvmmsg`, one slot per message. `MSG_TRUNC`
is among its input flags, so each message's length is its record's whole length even after
the slot cut it (`udp.c:2162-2163`). The first 256 bytes of each slot hold the host's
per-record header: the source address, the control space for the `UDP_GRO` and TOS/TCLASS
messages, and the record's length and cursor. The rest is payload room. A standalone
socket's waiting `udp_recv` reads on its owner's poller. An intake is read on its home
poller, by host work under the budget.

**Sending.** The host validates the whole list first (NET-16) and then sends it in
**windows**, in order, under one deadline. A message is one GSO train or one single datagram,
and an empty packet is always a single message. Each packet is one iovec over its slice of
`data`, so the packets of a train need not be contiguous in `data`, and they may overlap.
`UDP_SEGMENT` cuts the concatenation of a message's iovecs at the stride, and every packet of a
train but the last has exactly that length, so the cut gives back the packets in order. A
window is the longest run of next messages within
[`host.net.send_messages`](../operator-settings.md#host-net-send-messages) and
[`host.net.iovecs`](../operator-settings.md#host-net-iovecs). A GSO train holds at most the
window's iovec width or the host GSO segment limit, whichever is smaller. This lets every
message fit in an empty window. Both build settings size the inline scratch together.

A window is one `sendmmsg` with `UDP_SEGMENT` and `IP_TOS`/`IPV6_TCLASS` control messages, on
both backends, below the kernel's window of 1,024 messages (`UIO_MAXIOV`, `socket.c:2704`).
It returns how many messages the kernel accepted, which is a prefix, and reports an error only
when the first message failed. It discards the error of any later message
(`socket.c:2752-2754`). `k` is the sum of the packets that the accepted messages carried. After
a short count the next window starts at the first unaccepted message. That window gets that
message's new result, which may be a success. The refusal the kernel discarded is not
recovered. On `EAGAIN` for a window's first
message the host waits for the socket to be writable under the deadline, then retries from the
same message. Any other error on a window's first message ends the call: GSO refusals are
handled as below, and otherwise the call returns `Ok(k)`, or the error when `k` is 0. The
kernel copies a datagram's bytes inside the call, so the caller's borrow of `data` ends when
`udp_send` returns. The next window is issued only after the previous one has returned. No
chain of submissions exists that a short enter could split. `SEND_ZC` is not used for UDP.

**GSO refusal.** The kernel refuses a whole train at once, since a train is one skb, so a
refused train sends nothing (`udp.c:1139-1159`). The host learns a refusal as the error of a
window's first message, and treats it this way:

- `EMSGSIZE` means a segment is larger than the device MTU (`udp.c:1143-1145`). A single
  datagram of that size would fail too, so the refusal is `Oversize(0)` for the train's first
  packet (NET-16), and GSO stays on.
- `EIO` means the route uses IPsec transformation (`udp.c:1155-1157`). The host resends the
  train as single datagrams in the following windows, and sends that socket's later packets
  without GSO, as `quinn-udp` does (`quinn-udp/src/unix.rs:553-566`). The singles commit one
  at a time (NET-16).
- `EINVAL` comes past 128 segments (`UDP_MAX_SEGMENTS`, `include/linux/udp.h:133`,
  `udp.c:1147-1149`), or from a driver. The host's limit of 64 segments stays under 128, and
  the host never sets `SO_NO_CHECK`, so `EINVAL` can only come from a driver. The host
  handles it as `EIO`.

**Teardown.** Retirement (NET-16) works the same way on both backends. The host removes the
socket's readiness watch, closes its descriptor and frees its pool, and then emits the
retirement event. These steps run without waiting for a completion. On io_uring the removal is a
poll-remove submission, and a cancelled poll gives up its reference to the file through task
work (`io_uring/poll.c:380-385`). So the kernel socket and its bound endpoint can outlive the
close briefly. The pool does not depend on them. Retirement therefore does not promise that
the endpoint is free. A bind of the same fixed port just after a drop can get the kernel's
refusal, `InUse`, which is delivered as any bind error is.

A move of a standalone socket removes its watch on the old poller and adds it on the new one.
It carries every filled slot not yet delivered, and the cursor of a partly delivered record. A
member's move touches no descriptor and no ring (NET-16, Member queues).

The host binds [`host.udp.ingress_measure`](../operator-settings.md#host-udp-ingress-measure)
when opening ingress rules and
[`host.udp.group_measure`](../operator-settings.md#host-udp-group-measure) when opening a
group's poller. Ordinary receives skip diagnostic counters and clock reads.

A group's receive rate is bounded by its one intake core.

### UDP build laws

- [UDP laws](../../core/std/tests/net.hirsel)
- [Native UDP runner](../../core/tools/std_native.py)
- [Runtime networking laws](../../crates/hirsel-core-rt/src/net_tests.rs)

### NET-20: Shared receives

A `SharedReceive` takes the bytes of many stream sockets, and sends on the write halves
lent to it, through one holder, so that no task waits per socket. It is an opaque resource
of `core`, neither `send` nor crossable, and its operations are in `host`. Only
`shared_info` and `shared_detach_reader` wait.

```hirsel signatures core/host
pub fn shared_receive(tx: Sender[u64], note: u64) -> Result[SharedReceive, NetError]
pub fn shared_add(mut s: SharedReceive, take r: ReadHalf, key: u64) -> Result[(), NetError]
pub fn shared_remove(mut s: SharedReceive, key: u64) -> Result[(), NetError]
pub fn shared_detach_reader(mut s: SharedReceive, key: u64, mut residual: Bytes) -> Result[ReadHalf, NetError] waits
pub fn shared_take(mut s: SharedReceive, mut buf: Bytes) -> Result[(u64, u64), NetError]
pub fn shared_take_stamped(mut s: SharedReceive, mut buf: Bytes) -> Result[(u64, u64, Option[RxStamp]), NetError]
pub fn shared_add_writer(mut s: SharedReceive, take w: WriteHalf, key: u64) -> Result[(), NetError]
pub fn shared_remove_writer(mut s: SharedReceive, key: u64) -> Result[(), NetError]
pub fn shared_detach_writer(mut s: SharedReceive, key: u64) -> Result[WriteHalf, NetError]
pub fn shared_send(mut s: SharedReceive, key: u64, prefix: Bytes, tail: Bytes) -> Result[u64, NetError]
pub fn shared_send_stamped(mut s: SharedReceive, key: u64, prefix: Bytes, tail: Bytes) -> Result[(u64, u32), NetError]
pub fn shared_tx_stamp(mut s: SharedReceive) -> Result[TxStamp, NetError]
pub fn shared_tx_stamps_dropped(s: SharedReceive) -> u64 noalloc
pub fn shared_info(s: SharedReceive, key: u64) -> Result[TcpInfo, NetError] waits noalloc
pub fn shared_commit(mut s: SharedReceive, key: u64, prefix: Bytes, tail: Bytes) -> Result[(), NetError]
pub fn shared_writable(mut s: SharedReceive) -> Result[(u64, u64), NetError]
pub fn shared_watch[T: cross](mut s: SharedReceive, i: Inbox[T], key: u64) -> Result[(), NetError]
pub fn shared_reserve[T: cross](mut s: SharedReceive, c: Client[T], room: u64, key: u64) -> Result[(), NetError]
pub fn shared_forget(mut s: SharedReceive, key: u64) -> Result[(), NetError]
```

`shared_receive` makes an empty shared receive that keeps its own sender of `tx`'s channel
until it is dropped. `shared_add` gives it the read half `r` under the name `key`. The
half is consumed whatever the result: on an error it is closed. A half of a process pipe
or of a datagram socket, and a name the shared receive already holds, are refused with
`Other(EINVAL)`. Bytes that reached the socket before the add are taken
like any others. A TLS stream's read half gives its decrypted application bytes, and its
failures are those of a TLS receive ([TLS-2](tls.md#tls-2-plaintext-on-a-tls-stream)).

`std.net.shared_add_credit(mut s, take r, key, credit)` adds a read half with an initial
allowance in application bytes. Its ownership and duplicate-name rules match `shared_add`.
Each take spends the number of bytes returned. At zero the socket stays open and offers
neither data nor EOF. Other members continue to be serviced.
`std.net.shared_credit(mut s, key, credit)` replaces the remaining allowance. A positive
allowance resumes the member in stream order, including a pending EOF. A missing read
key returns `Other(ENOENT)`; a member added without credit control returns `Other(EINVAL)`.

Credit-controlled members use readiness on all pollers. A plain socket read and a served
Net receive request fit both the caller's room and the member's allowance. Shrinking
credit withdraws an outstanding served receive if its room exceeds the new limit;
bytes a server already committed remain in order. TLS authenticates whole records and
retains any undispatched plaintext in its bounded session buffer.

`shared_take` appends one piece to `buf` and returns `(key, n)`: `n > 0` bytes of the
socket named `key`, at most `buf`'s spare room, or `n = 0` when that socket finished, by
its peer's end or by a failure. A finished socket gives nothing more. Pieces of one socket
come in stream order; across sockets they come in the order they became available, and a
socket that always has bytes does not keep the others from being taken. With nothing to
take the result is `Error(TimedOut)`, and with no spare room in `buf` it is
`Error(Other(ENOBUFS))`.

`shared_remove` closes the read half named `key` and forgets the name; bytes received on
it and not yet taken are dropped. It returns `Ok(())` for a socket that was live or ended
by its peer, the failure for a socket that failed, and `Error(Other(ENOENT))` for a name
the shared receive does not hold. Dropping the `SharedReceive` closes every half it
holds and drops its sender. The run releases the set entry and its queues. Its creation
ordinal remains unique for the run, including after reuse of a reactor slot.

**Lent write halves.** `shared_add_writer` lends the write half `w` under the name `key`.
Write names are apart from read names, so one socket's two halves may share a name. The
half is consumed whatever the result, and the refusals are those of `shared_add`. Every
operation on a name the shared receive has not been lent returns `Error(Other(ENOENT))`.

`shared_send` attempts `prefix` then `tail` once and returns `Ok(n)`: the first `n` bytes
of the two are committed to the stream, in order, and no later byte is. When nothing can
be committed now it returns `Error(TimedOut)`: nothing was committed, no byte of the
caller's buffers is kept, and the half is owed one wake. Any other error is terminal for
the half. On a TLS stream a committed byte is sealed into the session's ciphertext slot
and is never sealed again ([TLS-2](tls.md#tls-2-plaintext-on-a-tls-stream)); the shared receive
moves committed ciphertext to the socket at the half's later writable edges without
waking the holder. A send of two empty buffers commits nothing: it returns `Ok(0)` when
no committed ciphertext is left to move and `Error(TimedOut)`, with a wake owed, until
then.

`shared_commit` is the guarded all-or-wait form for a TLS stream. It returns `Ok(())`
when all of `prefix` and `tail` were sealed, `Error(TimedOut)` with nothing sealed and a
wake owed when they do not fit the slot now, and `Error(Oversize(max))` when they could
never fit an empty slot, where `max` is the most that could. On a plain half it returns
`Error(Other(EINVAL))`.

`shared_writable` returns `(key, n)` for the next owed wake, in the order the wakes came
due: the half named `key` can make progress again. `n` is `0` for a socket and, for a
served socket's half, the bytes its pending send committed (below). Readiness is
checked at the moment a send blocks, so room that appeared during the attempt is a wake.
A half is owed at most one wake however many attempts blocked, and none after its
removal. With no wake due the result is `Error(TimedOut)`.

`shared_remove_writer` forgets the name and closes the write half, as dropping it would:
an owed wake and any uncollected `TxStamp` entries matching `key` are discarded, so a half
later lent under the same name starts clean.

**Live half detachment.** `shared_detach_reader(mut s, key, mut residual)` removes a plain
TCP read half named `key` from `s` and returns it owned (without closing) so the caller
can reunite it with `net.join`. Because an `io_uring` shared receive runs a multishot
receive into provided ring buffers, `shared_detach_reader` cancels any active receive for
`key`, awaits its terminal completion, drains every untaken queued or in-flight byte for
`key` in exact stream order by appending it to `residual`, restores read interest on the
half, and preserves its `TcpOptions`, kernel charge, and timestamp state. Bytes taken via
`shared_take`, bytes appended into `residual`, and subsequent bytes read from the detached
`ReadHalf` (or rejoined `Socket`) partition the peer's stream with zero loss and zero
duplication. If the member has already reached peer EOF or a socket failure (whether
previously observed by `shared_take` or encountered while draining in-flight completions),
`shared_detach_reader` still appends any untaken bytes received before EOF or error into
`residual`, closes the read half, and returns the terminal `NetError` (`Reset` for peer
EOF, or the socket failure) rather than returning a dead `ReadHalf`. Missing keys return
`Error(Other(ENOENT))`; non-plain-TCP members (TLS, Unix domain sockets, process pipes)
return `Error(Other(net.OPTION_UNSUPPORTED))` leaving `key` intact in `s`.

`shared_detach_writer(mut s, key)` removes a lent plain TCP write half named `key` from `s`
and returns it owned without closing it, discarding any owed writable wake and any
uncollected `TxStamp` entries for `key` while preserving `TcpOptions`, kernel charge, and
TX byte cursor state. Missing keys return `Error(Other(ENOENT))`; non-plain-TCP writers
return `Error(Other(net.OPTION_UNSUPPORTED))` leaving `key` intact in `s`. On a provided
Net, if a lent write half has an uncollected committed send wake, `shared_detach_writer`
returns `Error(TimedOut)` leaving `key` intact until `shared_writable` collects it.
Under active tape recording or replay, both `shared_detach_reader` and
`shared_detach_writer` fail closed with `Error(Other(net.RECORDING_UNSUPPORTED))` before
mutating `s`.

**Stamped shared receive and TX completions.** `shared_take_stamped` works on mixed sets:
unstamped members and EOF (`n == 0`) return `None`, while RX-stamped members return
`Some(RxStamp)` (readiness mode is used on io_uring for RX-stamped members so `recvmsg`
ancillary data is captured identically to epoll). `shared_send_stamped` performs a
nonblocking stamped send on a lent plain TCP write half opened with at least one `tx_*`
flag (refusing unstamped writers with `Other(22)` and TLS streams with
`Other(net.OPTION_UNSUPPORTED)`), returning `Ok((committed_bytes, seq_tskey))` where
`seq_tskey` is the `u32` stream byte offset of the last committed byte. `shared_tx_stamp`
drains the next queued `TxStamp` in errqueue arrival order or returns `Error(TimedOut)` when
empty, participating in the same `note` publication cycle as `shared_take` and
`shared_writable`. `shared_tx_stamps_dropped` reports completions dropped due to the bounded
[`host.net.tx_stamp_queue`](../operator-settings.md#host-net-tx-stamp-queue) cap. A lent
TX-stamped writer counts as an outside wait while registered and open. `shared_info(s, key)`
queries `TcpInfo` for a read member or lent writer by `key` (`Other(ENOENT)` if absent).

**A provided Net's sockets.** A served socket has no readiness of its own: its server
answers calls ([core](core.md#provide)). The shared receive issues those calls with no
task waiting on them, on storage it owns, and each call's reply is its one completion.

- A read half's call is `Ready` while nothing is known to be there. After its reply the
  next take issues `Recv` with the take's room, at most 65,536 bytes, and returns
  `Error(TimedOut)`; the bytes the server staged are the member's next pieces, a count of
  0 is the peer's end and `Failed` the member's failure. `Ready` is asked again once the
  staged bytes are all taken, so an idle member holds no receive room.
- `shared_send` on a lent half copies the first 65,536 bytes of `prefix` then `tail` into
  one `Send` call, with no tail, and returns `Error(TimedOut)`: the bytes are with the
  server, none is committed yet and the half is owed one wake. That wake is the server's
  reply. `shared_writable` returns it once as `(key, n)`, where `n` is the count the
  server committed of the bytes that send offered, and the holder continues after them. A
  `Failed` reply is the wake `(key, 0)`, and that error is what every later send on the
  half returns. A send while an unsettled `Send` is still with the server withdraws that
  `Send` under the port lock (a later reply to it is `Withdrawn`): two empty buffers clear
  the owed wake and return `Ok(0)`, and non-empty buffers replace it with a new `Send` and
  return `Error(TimedOut)`. Once the previous `Send` has settled, any send before its wake
  is collected returns `Error(TimedOut)` (or its failure) and issues nothing.
  `shared_commit` returns `Error(Other(EINVAL))`.
- Removing a member or a half ends its pending call and frees that call's storage. A
  reply the server gives afterwards is `Withdrawn`, and it is no piece or wake of a
  member later added under the same name.

A member's server is part of the program, so a served member is no outside wait: a run
whose every task waits while a server holds such a call is deadlocked
([FAIL-15](failure.md)).

**The unit's own connections.** The same `shared_writable` reports the holder's
connections ([CONC-17](tasks.md#conc-17-connections)), so a holder that moves bytes
between sockets and connections waits in one place. Their keys share the lent halves'
names: the holder keeps them apart.

- `shared_watch(s, i, key)` watches an inbox the holder's unit owns. `shared_writable`
  returns `(key, 0)` once when `conn.try_receive(i)` would no longer return `Empty`: an
  item is there, or the last client is gone. It is checked when the watch is set, so a
  watch on such an inbox wakes at once. The watch ends with its wake and the holder sets
  it again after it has drained the inbox. An inbox has one watch: a later one replaces
  it. Cleaning the inbox ends its watch with no wake.
- `shared_reserve(s, c, room, key)` reserves room for one send of at most `room` content
  bytes, or the whole room if that is less, through any of the unit's clients of `c`'s
  connection. The reservation waits in the connection's send order as a waiting send
  does, and `shared_writable` returns `(key, 0)` once when it is the oldest and `room`
  fits, or when the inbox is cleaned. From then until it ends, no other unit's send is
  accepted: a `conn.try_send` behind it returns `Full` and a `conn.send` waits. The
  reservation ends when a send of the holder's unit of at most `room` takes its place,
  which is accepted without waiting, or when it is forgotten; the sends behind it are
  then served. The holder sends after the wake: a send of its unit before it is behind
  the reservation like any other. A `conn.try_send` that returned `Full` leaves nothing
  behind and brings no wake by itself.
- `shared_forget(s, key)` ends the watch or reservation under `key` with any wake it is
  owed, and is `Ok(())` when there is none. Setting a watch or reservation under a key
  first forgets what was there. Dropping the shared receive forgets every key.

A watch is one of its unit's waits, and a reservation whose wake has not come is an
outside wait of the run, as a lent half owed a wake is.

**The note.** The holder learns that there is something to take from the channel: the
scheduler sends `note` on it between tasks when a take would return a piece or
`shared_writable` a wake ([CONC-10](tasks.md#conc-10-event-order)). After one publication
it sends no more until a take or `shared_writable` has returned `Error(TimedOut)`, so a
holder that drains both until then misses nothing and is never noted twice for the same
pieces or wakes. A full channel delays the note to a later scheduler turn; it is never
dropped. A shared receive that still holds an unfinished socket with read credit or a lent half that is
owed a wake, and whose channel has a receiver, is an outside wait: the run is not
deadlocked while its holder waits for the note.

**Datapaths.** On io_uring each unbounded plain socket has one multishot receive over the ring's provided
buffers. The kernel picks a buffer only when bytes arrive, so an idle socket holds none,
and a take copies one completion's bytes out and gives the buffer back from the taking
thread. When the ring has no free buffer the kernel leaves the bytes in the socket, and
each buffer given back arms the receive that has waited longest. On epoll and kqueue a
socket is queued at its readable edge and a take reads it without waiting; a socket that
filled the take's room goes to the back of the queue. Both give the same results.

**Runner ingress.** The Front adds each framed network session's plain read half to
its shared receive and feeds pieces to that session's WebSocket decoder in stream
order, starting with any bytes received with the HTTP upgrade. The Place's session
task sends the cumulative call and byte bound. The Front subtracts spend and forfeits
in input order and applies the remaining bound before growing a Call beyond scratch. Each admitted
binary message occupies one span on the Place connection. Shared receive can keep
taking a socket while the Place has consumed its transport credit. The Front
accounts for the excess per session and continues serving other sockets on a
refusal. In-process dials feed the same decoder through their own reader, and so do the
sockets of a provided Net.
[Runner session and credit rules](../../core/programs/runner/RUNNER-SPEC.md#3-sessions-principals-and-frames)

**Recording.** The publication of the note, each take that returned a piece, each send or
commit that returned a committed count or a terminal error, and each wake
`shared_writable` returned are inputs
([shared wake, shared take and shared send](../recording.md)). A replay adds no socket to
a poller and reads and writes none: it publishes each note where the recording did and
returns each recorded piece, count, error and wake. A served member's calls are not
inputs: its port's server answers them again on replay, as it answers the port's other
calls ([core](core.md#provide)), and only the note's publication is replayed.

### Shared receive laws

- [Runtime law](../../core/std/tests/net.hirsel)
- [Replay law](../../crates/hirsel-core-rt/src/tape/schedule_cases/fifo.rs)
- [Reactor laws](../../crates/hirsel-rt-reactor/src/reactor/shared_tests.rs)

### NET-21: Live TCP handover

A [dedicated serving process](launch.md#live-tcp-handover) can transfer a whole
plain TCP stream or listener and application state to its replacement. The
kernel retains the stream queues and listener backlog. The application must
include any bytes it has already read but has yet to process in the state.
For a shared receive, detach both halves, retain the reader's residual bytes
in order and join the live halves before staging.

```hirsel signatures core/handover
pub fn claim(h: Handover, n: Net, clock: Option[Clock], until: Until) -> Result[HandoverClaim, HandoverError] waits
pub fn wait_request(h: Handover, until: Until) -> Result[HandoverRequest, HandoverError] waits
pub fn begin(h: Handover, req: HandoverRequest) -> Result[HandoverBatch, HandoverError]
pub fn stage_socket(mut batch: HandoverBatch, take s: Socket, take state: Bytes) -> Result[(), (HandoverError, Socket, Bytes)]
pub fn stage_listener(mut batch: HandoverBatch, take l: Listener, take state: Bytes) -> Result[(), (HandoverError, Listener, Bytes)]
pub fn commit(h: Handover, take batch: HandoverBatch, until: Until) -> Result[HandoverCommit, HandoverError] waits
pub fn decline(h: Handover, id: u64, reason: String) -> Result[(), HandoverError] waits
```

The first claim returns `Empty` on a cold or recorded run. A second claim
fails with `AlreadyClaimed`. A live claim returns `Claimed` with the offer id
and entries in staging order only after activation. Each stream carries its
origin, local address, peer and state. A listening entry carries its address
and state. State is opaque bytes with no descriptor or capability authority.

A serving process can be asked to export only after its own `wait_request`.
A claim never opts the successor in to its next replacement: after
activation it must call `wait_request` again. A replacement of a process that
has not opted in is refused at once, and the process keeps every socket.
The launcher does not wait for the opt-in, so a process that reacts to a
cutover opts in ahead of it: a `wait_request` whose deadline has already
passed opts in and returns `TimedOut`.

A request sets the id, time budget, socket count and individual and total
state limits. Only its active id can begin a batch. The batch owns staged
entries until commit or drop. A failed stage returns the original endpoint
and state. Split or busy endpoints, inherited fd-3 listeners, TLS sessions
and pending hello inspection, Unix sockets, pipes, virtual sockets, UDP and
transmit timestamping are ineligible. Dropping the batch closes its entries.

Before preparing, the recipient checks the descriptor type, listening state,
local address and stream peer. Accepted streams and listeners require Listen
authority on their local address. Outgoing streams require Connect authority
on the peer, including the public reach restriction. The recipient checks
kernel TCP options, buffer sizes and timestamp flags against the offer and
its own socket ceiling. Receive timestamps require a live Clock. It admits
the kernel charges, entry list and state bytes before preparation. Refusal
of any entry releases the entire incoming batch without delivering any part.

Deadlines and cancellation apply until the complete offer or preparation
has been sent. After that point only the broker's decision or loss of the
channel settles the operation. On rollback the original process receives
all entries with their charges intact. Commit closes its originals before
acknowledging the fence. A successor cannot read, write or accept before
activation. Bytes, queued accepts, EOF and reset remain observable by the
active owner without replaying application data.
