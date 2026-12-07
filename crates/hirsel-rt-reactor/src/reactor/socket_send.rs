//! One outstanding prefix write per socket writer. Readiness backends own the
//! offered prefix and attempt it on the next turn, then only after a writable
//! edge if the descriptor would block. A turn posts the exact syscall result.
use super::{Backend, Poller, Sockets};
use crate::ready::{Event, Ready};
use std::{
    collections::{HashMap, VecDeque},
    io,
    mem::ManuallyDrop,
    os::fd::{AsRawFd, OwnedFd},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

const PENDING: i64 = i64::MIN;

struct Write {
    fd: Arc<OwnedFd>,
    bytes: Box<[u8]>,
    split: usize,
    result: Arc<AtomicI64>,
}

#[derive(Default)]
pub(super) struct ReadySends {
    initial: VecDeque<u64>,
    pending: HashMap<u64, Write>,
}

impl ReadySends {
    /// Return true when the caller's result can be delivered.
    fn attempt(&mut self, tag: u64) -> bool {
        let Some(write) = self.pending.get(&tag) else {
            return false;
        };
        let result = loop {
            // SAFETY: the operation owns the fd and bytes for the syscall.
            let n = unsafe {
                let fd = write.fd.as_raw_fd();
                let flags = libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT;
                let (prefix, tail) = write.bytes.split_at(write.split);
                if prefix.is_empty() || tail.is_empty() {
                    libc::send(fd, write.bytes.as_ptr().cast(), write.bytes.len(), flags)
                } else {
                    let mut parts = [prefix, tail].map(|slice| libc::iovec {
                        iov_base: slice.as_ptr().cast_mut().cast(),
                        iov_len: slice.len(),
                    });
                    let mut msg: libc::msghdr = std::mem::zeroed();
                    msg.msg_iov = parts.as_mut_ptr();
                    msg.msg_iovlen = parts.len() as _;
                    libc::sendmsg(fd, &msg, flags)
                }
            };
            if n >= 0 {
                break n as i32;
            }
            let errno = io::Error::last_os_error().raw_os_error().unwrap();
            if errno == libc::EAGAIN || errno == libc::EWOULDBLOCK {
                return false;
            }
            if errno != libc::EINTR {
                break -errno;
            }
        };
        write.result.store(i64::from(result), Ordering::Release);
        self.pending.remove(&tag);
        true
    }

    fn cancel(&mut self, tag: u64, result: &Arc<AtomicI64>) {
        if self
            .pending
            .get(&tag)
            .is_some_and(|w| Arc::ptr_eq(&w.result, result))
        {
            self.pending.remove(&tag);
            self.initial.retain(|&id| id != tag);
            result.store(i64::from(-libc::ECANCELED), Ordering::Release);
        }
    }
}

/// A receipt for one operation. A positive count is the accepted prefix of
/// prefix followed by tail. The rest belongs to the caller's next operation.
pub struct SocketSend(Receipt);

enum Receipt {
    #[cfg(target_os = "linux")]
    Ring(super::TxSlot),
    Ready {
        poller: Arc<Poller>,
        tag: u64,
        result: Arc<AtomicI64>,
    },
}

impl SocketSend {
    pub fn take_result(&mut self) -> Option<i32> {
        match &mut self.0 {
            #[cfg(target_os = "linux")]
            Receipt::Ring(slot) => slot.take_result(),
            Receipt::Ready { result, .. } => {
                i32::try_from(result.swap(PENDING, Ordering::AcqRel)).ok()
            }
        }
    }

    pub fn cancel(&self) {
        match &self.0 {
            #[cfg(target_os = "linux")]
            Receipt::Ring(slot) => slot.cancel(),
            Receipt::Ready {
                poller,
                tag,
                result,
            } => poller.ready_sends().lock().unwrap().cancel(*tag, result),
        }
    }
}

impl Drop for SocketSend {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Sockets {
    /// The ring and tag that zero-copy sends on `key` use: Some only for a
    /// socket of an io_uring poller that sends zero-copy, and only on the
    /// thread that owns its home poller, the one that may submit there (a
    /// send's completions are task work on its submitter). Registers the
    /// socket, so a send's answer readies its writer.
    pub fn send_target(&mut self, key: u64) -> io::Result<Option<(Arc<Poller>, u64)>> {
        self.register(key)?;
        let (poller, owner) = self.home(self.record(key).home);
        let poller = poller.clone();
        #[cfg(target_os = "linux")]
        if let Backend::Uring(ring) = &poller.backend
            && ring.zc
            && owner
        {
            let r = self.record_mut(key);
            let fd = r.fd.as_raw_fd();
            if !*r.zero_copy.get_or_insert_with(|| super::zero_copy_peer(fd)) {
                return Ok(None);
            }
            let index = ((key >> 2) as u32) as usize;
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            return Ok(Some((poller, tag)));
        }
        let _ = (poller, owner);
        Ok(None)
    }

    /// A send on `key` was abandoned (cancelled or past its deadline): until
    /// the next send starts, closing the socket resets it (`SO_LINGER{1,0}`),
    /// so bytes still queued for a peer that stopped reading are dropped at
    /// once instead of being retried after the close. The caller cancels its
    /// own zero-copy send, if any: one left in the kernel holds the socket
    /// open past its close.
    pub fn abandon_send(&mut self, key: u64) {
        self.record_mut(key).abandoned = true;
        Self::linger(self.fd(key), true);
    }

    /// A send on `key` starts: a close after it delivers what it queued.
    pub fn resume_send(&mut self, key: u64) {
        let r = self.record_mut(key);
        if std::mem::take(&mut r.abandoned) {
            Self::linger(r.fd.as_raw_fd(), false);
        }
    }

    fn linger(fd: i32, reset: bool) {
        let linger = libc::linger {
            l_onoff: i32::from(reset),
            l_linger: 0,
        };
        // SAFETY: a live socket; an initialized option value.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&raw const linger).cast(),
                size_of::<libc::linger>() as u32,
            )
        };
    }

    pub fn start_send(&mut self, key: u64, prefix: &[u8], tail: &[u8]) -> io::Result<SocketSend> {
        self.register(key)?;
        let index = ((key >> 2) as u32) as usize;
        let tag = Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
        let record = self.record(key);
        let (poller, owner) = self.home(record.home);
        #[cfg(target_os = "linux")]
        if matches!(poller.backend, Backend::Uring(_)) {
            return poller
                .queue_send(tag, prefix, tail, owner)
                .map(|slot| SocketSend(Receipt::Ring(slot)));
        }
        let len = prefix
            .len()
            .saturating_add(tail.len())
            .min(i32::MAX as usize);
        let first = prefix.len().min(len);
        let mut bytes = Vec::with_capacity(len);
        bytes.extend_from_slice(&prefix[..first]);
        bytes.extend_from_slice(&tail[..len - first]);
        let result = Arc::new(AtomicI64::new(PENDING));
        let mut queue = poller.ready_sends().lock().unwrap();
        if queue.pending.contains_key(&tag) {
            return Err(io::Error::from_raw_os_error(libc::EBUSY));
        }
        queue.pending.insert(
            tag,
            Write {
                fd: record.fd.clone(),
                bytes: bytes.into_boxed_slice(),
                split: first,
                result: result.clone(),
            },
        );
        queue.initial.push_back(tag);
        drop(queue);
        if !owner {
            poller.wake();
        }
        Ok(SocketSend(Receipt::Ready {
            poller: poller.clone(),
            tag,
            result,
        }))
    }
}

impl Poller {
    pub(super) fn release_readiness(&mut self) {
        self.release_udp();
        let sends = match &mut self.backend {
            #[cfg(target_os = "linux")]
            Backend::Epoll { sends, .. } => sends,
            #[cfg(target_vendor = "apple")]
            Backend::Kqueue { sends, .. } => sends,
            #[cfg(target_os = "linux")]
            Backend::Uring(_) => unreachable!(),
        };
        // SAFETY: only the readiness poller's Drop calls this, once.
        unsafe { ManuallyDrop::drop(sends) };
    }

    fn ready_sends(&self) -> &Mutex<ReadySends> {
        match &self.backend {
            #[cfg(target_os = "linux")]
            Backend::Epoll { sends, .. } => sends,
            #[cfg(target_vendor = "apple")]
            Backend::Kqueue { sends, .. } => sends,
            #[cfg(target_os = "linux")]
            Backend::Uring(_) => unreachable!(),
        }
    }

    pub fn readiness_sends_due(&self) -> bool {
        !self.ready_sends().lock().unwrap().initial.is_empty()
    }

    /// Finish the readiness backend's turn for private drivers and pool slots.
    /// An edge already in the output can carry the completion it caused.
    pub fn finish_readiness_turn(&self, events: &mut [Event], mut n: usize) -> usize {
        let mut queue = self.ready_sends().lock().unwrap();
        for event in &events[..n] {
            if event.ready().is_writable() || event.ready().is_failed() {
                queue.attempt(event.token());
            }
        }
        while n < events.len() {
            let Some(tag) = queue.initial.pop_front() else {
                break;
            };
            if queue.attempt(tag) {
                events[n] = Event::new(tag, Ready::WRITABLE);
                n += 1;
            }
        }
        drop(queue);
        self.dispatch_udp_slot(&mut events[..n])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };

    fn take(poller: &Poller, send: &mut SocketSend) -> i32 {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(n) = send.take_result() {
                assert_eq!(send.take_result(), None);
                return n;
            }
            assert!(Instant::now() < end, "send failed to complete");
            drop(poller.poll(Some(10_000_000)).unwrap());
        }
    }

    fn check(poller: Arc<Poller>) {
        let (mut socket, mut peer) = UnixStream::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        peer.set_nonblocking(true).unwrap();
        let mut registry = Sockets::default();
        registry.poller = Some(poller.clone());
        let control = socket.try_clone().unwrap();
        let key = registry.insert(control.into()).unwrap();

        // The peer is the byte-count oracle, including when cancellation
        // races a result already posted for the old writer.
        let mut unsent = registry.start_send(key, b"before", b"").unwrap();
        unsent.cancel();
        assert_eq!(take(&poller, &mut unsent), -libc::ECANCELED);
        let mut bytes = [0; 16];
        assert_eq!(
            peer.read(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        let mut accepted = registry.start_send(key, b"ab", b"cd").unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while got.len() < 4 {
            assert!(Instant::now() < end);
            drop(poller.poll(Some(0)).unwrap());
            if let Ok(n) = peer.read(&mut bytes) {
                got.extend_from_slice(&bytes[..n]);
            }
        }
        accepted.cancel();
        assert_eq!(take(&poller, &mut accepted), 4);
        assert_eq!(got, b"abcd");

        let body: Vec<_> = (0..2 * 1024 * 1024).map(|i| (i % 193) as u8).collect();
        let mut offset = 0;
        while offset < body.len() {
            let mut op = registry.start_send(key, &body[offset..], &[]).unwrap();
            let n = take(&poller, &mut op);
            assert!(n > 0);
            let next = offset + n as usize;
            if offset == 0 {
                assert!(next < body.len());
            }
            let mut seen = vec![0; n as usize];
            peer.read_exact(&mut seen).unwrap();
            assert_eq!(seen, body[offset..next]);
            offset = next;
        }
        let mut filled = 0;
        let fill = [0xab; 8192];
        loop {
            match socket.write(&fill) {
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                other => panic!("fill: {other:?}"),
            }
        }
        let mut blocked = registry.start_send(key, b"x", &[]).unwrap();
        drop(poller.poll(Some(0)).unwrap());
        blocked.cancel();
        assert_eq!(take(&poller, &mut blocked), -libc::ECANCELED);
        let mut abandoned = registry.start_send(key, b"y", &[]).unwrap();
        drop(poller.poll(Some(0)).unwrap());
        assert_eq!(abandoned.take_result(), None);
        drop(abandoned);
        #[cfg(target_os = "linux")]
        if let Backend::Uring(ring) = &poller.backend {
            let end = Instant::now() + Duration::from_secs(5);
            while ring.busy_tx_slots() != 0 {
                assert!(Instant::now() < end, "abandoned send still owns its buffer");
                drop(poller.poll(Some(10_000_000)).unwrap());
            }
        }
        let mut drained = vec![0; filled];
        peer.read_exact(&mut drained).unwrap();
        assert!(drained.iter().all(|&b| b == 0xab));
        let mut next = registry.start_send(key, b"z", &[]).unwrap();
        assert_eq!(take(&poller, &mut next), 1);
        assert_eq!(peer.read(&mut bytes).unwrap(), 1);
        assert_eq!(bytes[0], b'z');
        // Shut the peer down before dropping it: a concurrent fork elsewhere
        // in the process can hold a copy of its descriptor, and the copy keeps
        // the socket open past this drop.
        peer.shutdown(std::net::Shutdown::Both).unwrap();
        drop(peer);
        let mut failed = registry.start_send(key, b"closed", &[]).unwrap();
        assert_eq!(take(&poller, &mut failed), -libc::EPIPE);
    }

    #[test]
    fn socket_send_buffer_law() {
        check(Poller::new_readiness().unwrap());
        #[cfg(target_os = "linux")]
        check(Poller::from_uring(super::super::Uring::open().unwrap()));
    }
}
