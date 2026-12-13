//! Linux TCP repair for isolated established streams. All queue I/O is
//! nonblocking. Refuse short reads and option drift instead of truncating.
use hirsel_core_net::external_wire::Facts;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::time::Instant;

const RECV: u32 = 1;
const SEND: u32 = 2;
const ON: u32 = 1;
const OFF: u32 = 0;

fn check(ok: bool) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::ErrorKind::InvalidData.into())
    }
}

struct Tcp<'a>(BorrowedFd<'a>);

impl Tcp<'_> {
    fn set(&self, level: i32, key: i32, words: &[u32]) -> io::Result<()> {
        // SAFETY: Linux takes a byte length and reads the supplied UAPI words.
        if unsafe {
            libc::setsockopt(
                self.0.as_raw_fd(),
                level,
                key,
                words.as_ptr().cast(),
                std::mem::size_of_val(words) as _,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn tcp(&self, key: i32, value: u32) -> io::Result<()> {
        self.set(libc::IPPROTO_TCP, key, &[value])
    }
    fn get<const N: usize>(&self, key: i32) -> io::Result<[u32; N]> {
        let mut words = [0u32; N];
        let mut len = (4 * N) as libc::socklen_t;
        // SAFETY: the aligned output is writable for exactly len bytes.
        if unsafe {
            libc::getsockopt(
                self.0.as_raw_fd(),
                libc::IPPROTO_TCP,
                key,
                words.as_mut_ptr().cast(),
                &mut len,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        check(len as usize == 4 * N)?;
        Ok(words)
    }
    fn peek(&self, queue: u32, out: &mut [u8]) -> io::Result<u32> {
        self.tcp(libc::TCP_REPAIR_QUEUE, queue)?;
        let [seq] = self.get(libc::TCP_QUEUE_SEQ)?;
        if !out.is_empty() {
            // SAFETY: out is writable and the socket remains in repair.
            let n = unsafe {
                libc::recv(
                    self.0.as_raw_fd(),
                    out.as_mut_ptr().cast(),
                    out.len(),
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                )
            };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            check(n as usize == out.len())?;
        }
        Ok(seq)
    }
    fn inject(&self, mut data: &[u8], end: Instant) -> io::Result<()> {
        while !data.is_empty() {
            if Instant::now() >= end {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // SAFETY: data remains live through send and the fd is borrowed.
            let n = unsafe {
                libc::send(
                    self.0.as_raw_fd(),
                    data.as_ptr().cast(),
                    data.len(),
                    libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                )
            };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            check(n != 0)?;
            data = &data[n as usize..];
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    facts: Facts,
    recv_seq: u32,
    send_seq: u32,
    window: [u32; 5],
    mss: u32,
    flags: u8,
    scales: u8,
    timestamp: u32,
}

pub fn probe() -> io::Result<()> {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    Tcp(socket.as_fd()).tcp(libc::TCP_REPAIR, ON)
}

pub fn checkpoint(fd: OwnedFd, out: &mut Vec<u8>, limit: usize) -> io::Result<()> {
    let facts = Facts::read(fd.as_fd())?;
    let tcp = Tcp(fd.as_fd());
    tcp.tcp(libc::TCP_REPAIR, ON)?;
    let info = tcp.get::<2>(libc::TCP_INFO)?[1].to_ne_bytes();
    let [mss] = tcp.get(libc::TCP_MAXSEG)?;
    let [timestamp] = tcp.get(libc::TCP_TIMESTAMP)?;
    let window = tcp.get(libc::TCP_REPAIR_WINDOW)?;
    let start = out.len();
    let size = facts.receive as usize + facts.send as usize;
    check(start + size <= limit)?;
    out.resize(start + size, 0);
    let (recv, send) = out[start..].split_at_mut(facts.receive as usize);
    let recv_seq = tcp.peek(RECV, recv)?;
    let send_seq = tcp.peek(SEND, send)?;
    let header = Header {
        facts,
        recv_seq,
        send_seq,
        window,
        mss,
        flags: info[1],
        scales: info[2],
        timestamp,
    };
    let encoded = serde_json::to_vec(&header)?;
    check(out.len() + 4 + encoded.len() <= limit)?;
    out.splice(
        start..start,
        (encoded.len() as u32)
            .to_le_bytes()
            .into_iter()
            .chain(encoded),
    );
    // Last close with repair still ON suppresses FIN/RST.
    Ok(())
}

pub fn restore(bytes: &mut &[u8], end: Instant) -> io::Result<OwnedFd> {
    let n = u32::from_le_bytes(
        bytes
            .split_off(..4)
            .ok_or(io::ErrorKind::InvalidData)?
            .try_into()
            .unwrap(),
    ) as usize;
    let header: Header =
        serde_json::from_slice(bytes.split_off(..n).ok_or(io::ErrorKind::InvalidData)?)?;
    let f = &header.facts;
    let recv = bytes
        .split_off(..f.receive as usize)
        .ok_or(io::ErrorKind::InvalidData)?;
    let send = bytes
        .split_off(..f.send as usize)
        .ok_or(io::ErrorKind::InvalidData)?;
    check(f.unsent <= f.send)?;
    let socket = Socket::new(
        Domain::for_address(f.local),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    let tcp = Tcp(socket.as_fd());
    tcp.tcp(libc::TCP_REPAIR, ON)?;
    socket.bind(&f.local.into())?;
    for (queue, next, count) in [
        (RECV, header.recv_seq, f.receive),
        (SEND, header.send_seq, f.send),
    ] {
        tcp.tcp(libc::TCP_REPAIR_QUEUE, queue)?;
        tcp.tcp(libc::TCP_QUEUE_SEQ, next.wrapping_sub(count))?;
    }
    socket.connect(&f.peer.into())?;
    let mut options = vec![2, header.mss];
    if header.flags & 4 != 0 {
        let scales = u32::from(header.scales);
        options.extend([3, (scales & 15) | ((scales >> 4) << 16)]);
    }
    if header.flags & 2 != 0 {
        options.extend([4, 0]);
    }
    if header.flags & 1 != 0 {
        options.extend([8, 0]);
        tcp.tcp(libc::TCP_TIMESTAMP, header.timestamp)?;
    }
    tcp.set(libc::IPPROTO_TCP, libc::TCP_REPAIR_OPTIONS, &options)?;
    for (key, actual, force) in [
        (libc::SO_RCVBUF, f.buffers[0], libc::SO_RCVBUFFORCE),
        (libc::SO_SNDBUF, f.buffers[1], libc::SO_SNDBUFFORCE),
    ] {
        if (key == libc::SO_RCVBUF && socket.recv_buffer_size()? != actual as usize)
            || (key == libc::SO_SNDBUF && socket.send_buffer_size()? != actual as usize)
        {
            tcp.set(libc::SOL_SOCKET, force, &[actual / 2])?;
        }
    }
    tcp.tcp(libc::TCP_NODELAY, f.nodelay.into())?;
    tcp.tcp(libc::TCP_USER_TIMEOUT, f.timeout)?;
    tcp.tcp(libc::TCP_NOTSENT_LOWAT, f.lowat)?;
    if f.busy_poll != 0 {
        tcp.set(libc::SOL_SOCKET, libc::SO_BUSY_POLL, &[f.busy_poll])?;
    }
    if f.stamping != 0 {
        tcp.set(libc::SOL_SOCKET, libc::SO_TIMESTAMPING, &[f.stamping])?;
    }
    if let Some([idle, interval, count]) = f.keepalive {
        tcp.tcp(libc::TCP_KEEPIDLE, idle)?;
        tcp.tcp(libc::TCP_KEEPINTVL, interval)?;
        tcp.tcp(libc::TCP_KEEPCNT, count)?;
        socket.set_keepalive(true)?;
    }
    tcp.tcp(libc::TCP_REPAIR_QUEUE, RECV)?;
    tcp.inject(recv, end)?;
    tcp.tcp(libc::TCP_REPAIR_QUEUE, SEND)?;
    let (sent, unsent) = send.split_at((f.send - f.unsent) as usize);
    tcp.inject(sent, end)?;
    if !unsent.is_empty() {
        // Leave the unsent suffix in the normal write queue, under isolation.
        tcp.tcp(libc::TCP_REPAIR, u32::MAX)?; // OFF_NO_WP
        tcp.inject(unsent, end)?;
        tcp.tcp(libc::TCP_REPAIR, ON)?;
    }
    tcp.set(libc::IPPROTO_TCP, libc::TCP_REPAIR_WINDOW, &header.window)?;
    tcp.tcp(libc::TCP_REPAIR, OFF)?;
    check(Facts::read(socket.as_fd())? == *f)?;
    Ok(socket.into())
}
