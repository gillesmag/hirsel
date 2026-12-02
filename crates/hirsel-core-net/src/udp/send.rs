use super::{
    Socket, TxPacket,
    socket::{address, checked},
    socket_error,
};
use crate::host::udp as host;
use std::{
    io,
    os::fd::{AsFd, AsRawFd},
    sync::atomic::Ordering,
};

/// host.net.send_messages. Defaults to 32 messages per send window. Values outside 1 through 1,024 refuse the build. The message headers, addresses, controls, committed-prefix indices and iovecs must fit 16,384 bytes of inline scratch together.
const MESSAGES: usize = match width(option_env!("HIRSEL_NET_SEND_MESSAGES"), 32) {
    Ok(width) => width,
    Err(()) => panic!("host.net.send_messages must be in 1..=1024"),
};
/// host.net.iovecs. Defaults to 64 iovecs per send window. Values outside 1 through 1,024 refuse the build. An unfunded combined inline scratch reservation refuses the build. A GSO train uses at most this many vectors and at most 64 segments.
const VECTORS: usize = match width(option_env!("HIRSEL_NET_IOVECS"), 64) {
    Ok(width) => width,
    Err(()) => panic!("host.net.iovecs must be in 1..=1024"),
};
const _: () = assert!(
    scratch_fits(MESSAGES, VECTORS),
    "host.net.send_messages and host.net.iovecs exceed the 16384-byte send scratch budget",
);
const OS_WIDTH: usize = 1024;
const SCRATCH_BYTES: usize = 16 * 1024;

const fn width(configured: Option<&str>, default: usize) -> Result<usize, ()> {
    let Some(configured) = configured else {
        return Ok(default);
    };
    let mut value = 0;
    let mut at = 0;
    while at < configured.len() {
        let byte = configured.as_bytes()[at];
        if !byte.is_ascii_digit() {
            return Err(());
        }
        value = value * 10 + (byte - b'0') as usize;
        if value > OS_WIDTH {
            return Err(());
        }
        at += 1;
    }
    if value == 0 { Err(()) } else { Ok(value) }
}

const fn scratch_fits(messages: usize, vectors: usize) -> bool {
    let per_message = size_of::<host::Message>()
        + size_of::<libc::sockaddr_storage>()
        + size_of::<Control>()
        + size_of::<usize>();
    messages * per_message + vectors * size_of::<libc::iovec>() <= SCRATCH_BYTES
}
const MAX_GSO_SEGMENTS: usize = 64;
const MAX_TRAIN_BYTES: u64 = 65_507;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Window {
    Sent(usize),
    RetryAsSingles,
}

#[repr(align(8))]
struct Control([u8; 64]);

impl Control {
    fn put(&mut self, offset: usize, level: i32, kind: i32, data: &[u8]) -> usize {
        let word = host::CMSG_ALIGN;
        let header = size_of::<libc::cmsghdr>().next_multiple_of(word);
        let length = header + data.len();
        let padded = length.next_multiple_of(word);
        assert!(offset + padded <= self.0.len());
        let cmsg = libc::cmsghdr {
            cmsg_len: length as _,
            cmsg_level: level,
            cmsg_type: kind,
        };
        // SAFETY: the checked control range holds a complete cmsg header.
        unsafe {
            self.0
                .as_mut_ptr()
                .add(offset)
                .cast::<libc::cmsghdr>()
                .write_unaligned(cmsg)
        };
        self.0[offset + header..offset + length].copy_from_slice(data);
        offset + padded
    }
}

impl Socket {
    /// Attempt one nonblocking sendmmsg window. The result counts logical
    /// datagrams, including every packet in each accepted GSO message.
    pub fn send_window(&self, data: &[u8], packets: &[TxPacket]) -> io::Result<Window> {
        self.send_window_with::<MESSAGES, VECTORS>(data, packets)
    }

    fn send_window_with<const M: usize, const V: usize>(
        &self,
        data: &[u8],
        packets: &[TxPacket],
    ) -> io::Result<Window> {
        if packets.is_empty() {
            return Ok(Window::Sent(0));
        }
        let gso = self.gso.load(Ordering::Relaxed);
        // SAFETY: zero is valid for the C structures' integer and pointer fields.
        let mut messages: [host::Message; M] = unsafe { std::mem::zeroed() };
        let mut sockets: [libc::sockaddr_storage; M] = unsafe { std::mem::zeroed() };
        let mut vectors: [libc::iovec; V] = unsafe { std::mem::zeroed() };
        let mut controls = std::array::from_fn::<_, M, _>(|_| Control([0; 64]));
        let mut ends = [0; M];
        let mut at = 0;
        let mut messages_used = 0;
        while messages_used < M && at < packets.len() && at < V {
            let train = if gso { train_len(&packets[at..], V) } else { 1 };
            if train > V - at {
                break;
            }
            let first = packets[at];
            let (raw, addr_len) = address(first.to);
            sockets[messages_used] = raw;
            for (vector, packet) in vectors[at..at + train]
                .iter_mut()
                .zip(&packets[at..at + train])
            {
                let start = usize::try_from(packet.at).map_err(|_| socket_error(libc::EINVAL))?;
                let end = packet
                    .at
                    .checked_add(packet.len)
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| socket_error(libc::EINVAL))?;
                let payload = data
                    .get(start..end)
                    .ok_or_else(|| socket_error(libc::EINVAL))?;
                *vector = libc::iovec {
                    iov_base: payload.as_ptr().cast_mut().cast(),
                    iov_len: payload.len(),
                };
            }
            let control = &mut controls[messages_used];
            let mut control_len = if self.v6 {
                let class = i32::from(first.class()).to_ne_bytes();
                control.put(0, libc::IPPROTO_IPV6, libc::IPV6_TCLASS, &class)
            } else {
                let tos = host::Tos::from(first.class()).to_ne_bytes();
                control.put(0, libc::IPPROTO_IP, libc::IP_TOS, &tos)
            };
            if train > 1
                && let Some((level, kind)) = host::SEGMENT
            {
                control_len =
                    control.put(control_len, level, kind, &(first.len as u16).to_ne_bytes());
            }
            let header = &mut messages[messages_used].msg_hdr;
            header.msg_name = (&mut sockets[messages_used] as *mut libc::sockaddr_storage).cast();
            header.msg_namelen = addr_len;
            header.msg_iov = &mut vectors[at];
            header.msg_iovlen = train as _;
            header.msg_control = control.0.as_mut_ptr().cast();
            header.msg_controllen = control_len as _;
            at += train;
            ends[messages_used] = at;
            messages_used += 1;
        }
        // SAFETY: the address, ancillary data, iovecs and borrowed payload remain live
        // through this syscall. The kernel writes only the supplied message headers.
        let sent = checked(unsafe {
            host::send(self.as_fd().as_raw_fd(), &mut messages[..messages_used])
        });
        match sent {
            Ok(0) => Ok(Window::Sent(0)),
            Ok(n) => Ok(Window::Sent(ends[n as usize - 1])),
            Err(error)
                if ends[0] > 1
                    && matches!(error.raw_os_error(), Some(libc::EIO | libc::EINVAL)) =>
            {
                self.gso.store(false, Ordering::Relaxed);
                Ok(Window::RetryAsSingles)
            }
            Err(error) => Err(error),
        }
    }
}

fn train_len(packets: &[TxPacket], vectors: usize) -> usize {
    let first = packets[0];
    if first.len == 0 || first.len > MAX_TRAIN_BYTES {
        return 1;
    }
    let mut bytes = first.len;
    let mut count = 1;
    for next in packets[1..].iter().take(vectors.min(MAX_GSO_SEGMENTS) - 1) {
        if next.to != first.to
            || next.class() != first.class()
            || next.len == 0
            || next.len > first.len
            || bytes + next.len > MAX_TRAIN_BYTES
        {
            break;
        }
        bytes += next.len;
        count += 1;
        if next.len < first.len {
            break;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::udp::Options;
    use std::net::{Ipv4Addr, UdpSocket};

    #[test]
    fn send_widths_refuse_unfunded_windows_and_bound_the_committed_prefix() {
        for invalid in ["0", "1025", "18446744073709551616", "two"] {
            assert_eq!(width(Some(invalid), 32), Err(()));
            assert_eq!(width(Some(invalid), 64), Err(()));
        }
        assert!(!scratch_fits(1024, 1024));

        let sender = Socket::open(false, Options::new(1, 1536, 0, 0).unwrap()).unwrap();
        let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        receiver.set_nonblocking(true).unwrap();
        let to = receiver.local_addr().unwrap();
        let packets = [0, 1, 2].map(|at| TxPacket {
            to,
            at,
            len: 1,
            ecn: at as u8,
            dscp: 0,
        });
        assert_eq!(
            sender.send_window_with::<1, 3>(b"abc", &packets).unwrap(),
            Window::Sent(1)
        );
        assert_eq!(
            sender.send_window_with::<3, 2>(b"abc", &packets).unwrap(),
            Window::Sent(2)
        );
        let mut bytes = [0; 1];
        for expected in [b'a', b'a', b'b'] {
            assert_eq!(receiver.recv(&mut bytes).unwrap(), 1);
            assert_eq!(bytes, [expected]);
        }
        assert_eq!(
            receiver.recv(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
