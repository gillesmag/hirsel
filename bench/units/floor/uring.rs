use super::{Echo, SIZE, probe};
use io_uring::{
    IoUring, cqueue,
    opcode::RecvMulti,
    types::{BufRingEntry, Fixed},
};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU16, Ordering};

const N: u16 = 256;

// A page-aligned descriptor page followed by one frame per provided buffer.
// Keep the mapping live through the final CQE and ring close.
struct Buffers {
    base: *mut BufRingEntry,
    tail: u16,
}

impl Buffers {
    const LEN: usize = N as usize * (size_of::<BufRingEntry>() + SIZE);

    fn new() -> Self {
        // SAFETY: anonymous, zero-filled pages, aligned for the ring and its tail.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                Self::LEN,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(ptr, libc::MAP_FAILED);
        Self {
            base: ptr.cast(),
            tail: 0,
        }
    }

    fn address(&self, id: u16) -> *mut u8 {
        assert!(id < N);
        self.base
            .wrapping_add(N.into())
            .cast::<u8>()
            .wrapping_add(id as usize * SIZE)
    }

    fn give(&mut self, id: u16) {
        // SAFETY: only return a consumed entry. The owner is the sole publisher.
        unsafe {
            let slot = &mut *self.base.add((self.tail % N).into());
            slot.set_addr(self.address(id) as u64);
            slot.set_len(SIZE as u32);
            slot.set_bid(id);
            self.tail = self.tail.wrapping_add(1);
            AtomicU16::from_ptr(BufRingEntry::tail(self.base).cast_mut())
                .store(self.tail, Ordering::Release);
        }
    }
}

impl Drop for Buffers {
    fn drop(&mut self) {
        // SAFETY: the ring is dropped first, and the mapping is ours.
        unsafe {
            libc::munmap(self.base.cast(), Self::LEN);
        }
    }
}

pub(super) fn serve<const TRACE: bool>(echo: &mut Echo) {
    let mut buffers = Buffers::new();
    let mut ring: IoUring = IoUring::builder()
        .setup_single_issuer()
        .setup_defer_taskrun()
        .setup_taskrun_flag()
        .build(512)
        .unwrap();
    ring.submitter()
        .register_files(&[echo.stream.as_raw_fd()])
        .unwrap();
    // SAFETY: stable mapping until ring teardown. Fixed file zero and group one
    // are registered before submitting the only live receive.
    unsafe {
        ring.submitter()
            .register_buf_ring_with_flags(buffers.base as u64, N, 1, 0)
            .unwrap();
        for id in 0..N {
            buffers.give(id);
        }
        ring.submission()
            .push(&RecvMulti::new(Fixed(0), 1).build())
            .unwrap();
    }
    assert_eq!(ring.submit().unwrap(), 1);
    let (sq_submit, mut sq, mut cq) = ring.split();
    loop {
        if TRACE {
            probe::look();
        }
        cq.sync();
        assert_eq!(cq.overflow(), 0);
        let event = cq.next();
        if TRACE {
            probe::turn(event.is_none());
        }
        let Some(event) = event else {
            if sq.taskrun() || sq.cq_overflow() {
                if TRACE {
                    probe::count(0);
                }
                // SAFETY: GETEVENTS with no sigmask or timeout, no new SQEs.
                unsafe {
                    sq_submit.enter::<libc::sigset_t>(0, 0, 1, None).unwrap();
                }
            }
            continue;
        };
        if TRACE {
            probe::ready();
            probe::resume();
        }
        let n = event.result();
        if n == 0 {
            break;
        }
        // A full ring can terminate multishot receive with ENOBUFS. All
        // earlier CQEs have returned their buffers before we rearm it.
        if !cqueue::more(event.flags()) && (n > 0 || n == -libc::ENOBUFS) {
            sq.sync();
            // SAFETY: the previous receive ended. The group and file are live.
            unsafe {
                sq.push(&RecvMulti::new(Fixed(0), 1).build()).unwrap();
            }
            sq.sync();
            if TRACE {
                probe::count(0);
            }
            assert_eq!(sq_submit.submit().unwrap(), 1);
            if n < 0 {
                continue;
            }
        }
        assert!(n > 0 && n <= SIZE as i32, "recv {n}");
        let id = cqueue::buffer_select(event.flags()).unwrap();
        // SAFETY: CQE transferred these initialized bytes to us until give().
        let bytes = unsafe { std::slice::from_raw_parts(buffers.address(id), n as usize) };
        if TRACE && n as usize + echo.used > SIZE {
            let prefix = SIZE - echo.used;
            echo.accept::<TRACE>(&bytes[..prefix]);
            probe::ready();
            probe::resume();
            echo.accept::<TRACE>(&bytes[prefix..]);
        } else {
            echo.accept::<TRACE>(bytes);
        }
        buffers.give(id);
    }
}
