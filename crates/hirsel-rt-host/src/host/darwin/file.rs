//! File operations on Darwin: plain syscalls; there is no file ring.
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
};

fn checked(rc: isize) -> io::Result<isize> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// The longest write a pipe or a stream socket takes whole or not at all:
/// `PIPE_BUF`, which is below a stream socket's low-water mark.
const WHOLE: usize = libc::PIPE_BUF;

/// Write a prefix of `bytes` at `offset` (the file position when `None`).
/// No unit owns a file ring on Darwin, so `ring` is always false. `room` is
/// the file's cached `takes_room`.
///
/// Darwin returns no count for a write that it took part of and that then
/// failed: a writer that waits for room with a part taken gets a bare EPIPE
/// when the reader goes away. So a write to a pipe or a stream socket never
/// waits with a part taken: it waits for room first and offers no more than
/// the room there is, which the kernel takes whole.
pub fn write_part(
    fd: RawFd,
    bytes: &[u8],
    offset: Option<i64>,
    _ring: bool,
    _align: u64,
    room: bool,
) -> io::Result<usize> {
    write_offered(fd, bytes, offset, room)
}

/// A write to a descriptor no table describes, which asks the kernel its kind
/// when the write could take part.
pub(crate) fn write_syscall(fd: RawFd, bytes: &[u8], offset: Option<i64>) -> io::Result<usize> {
    let room = offset.is_none() && bytes.len() > WHOLE && takes_room(fd);
    write_offered(fd, bytes, offset, room)
}

fn write_offered(fd: RawFd, bytes: &[u8], offset: Option<i64>, room: bool) -> io::Result<usize> {
    let mut len = bytes.len();
    if room
        && offset.is_none()
        && len > WHOLE
        && let Some(room) = wait_for_room(fd)?
    {
        len = room.clamp(1, len);
    }
    // SAFETY: fd and bytes remain live through the syscall.
    let result = unsafe {
        let data = bytes.as_ptr().cast();
        match offset {
            Some(at) => libc::pwrite(fd, data, len, at),
            None => libc::write(fd, data, len),
        }
    };
    checked(result).map(|result| result as usize)
}

/// Whether a write to `fd` waits for room: `fd` is a pipe or a stream socket.
/// A descriptor's kind never changes, so a file table asks once.
pub(crate) fn takes_room(fd: RawFd) -> bool {
    // SAFETY: an all-zero stat is a valid output slot.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: one writable stat record.
    if unsafe { libc::fstat(fd, &mut stat) } < 0 {
        return false;
    }
    match stat.st_mode & libc::S_IFMT {
        libc::S_IFIFO => true,
        libc::S_IFSOCK => {
            // A datagram is one write, never a prefix.
            let mut kind: libc::c_int = 0;
            let mut size = size_of::<libc::c_int>() as libc::socklen_t;
            // SAFETY: one writable int and its length.
            let rc = unsafe {
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    (&raw mut kind).cast(),
                    &mut size,
                )
            };
            rc == 0 && kind == libc::SOCK_STREAM
        }
        _ => false,
    }
}

thread_local! {
    /// This thread's queue for room waits, made at its first wait.
    static ROOM_QUEUE: Option<OwnedFd> = {
        // SAFETY: success returns one fresh descriptor, owned here.
        let kq = unsafe { libc::kqueue() };
        (kq >= 0).then(|| unsafe { OwnedFd::from_raw_fd(kq) })
    };
}

/// Wait until `fd` has room for a write and return that room in bytes; `None`
/// when the kernel does not report it.
fn wait_for_room(fd: RawFd) -> io::Result<Option<usize>> {
    ROOM_QUEUE.with(|kq| {
        let Some(kq) = kq else {
            return Ok(None);
        };
        let change = libc::kevent {
            ident: fd as usize,
            filter: libc::EVFILT_WRITE,
            flags: libc::EV_ADD | libc::EV_ONESHOT,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        let mut changes: &[libc::kevent] = std::slice::from_ref(&change);
        loop {
            // SAFETY: an all-zero kevent is a valid output slot.
            let mut fired: libc::kevent = unsafe { std::mem::zeroed() };
            // SAFETY: live change records and one writable output record;
            // wait without a timeout.
            let n = unsafe {
                libc::kevent(
                    kq.as_raw_fd(),
                    changes.as_ptr(),
                    changes.len() as libc::c_int,
                    &mut fired,
                    1,
                    std::ptr::null(),
                )
            };
            if n < 0 {
                let error = io::Error::last_os_error();
                // The caller retries an interrupted wait; any other failure
                // leaves the plain write.
                return if error.kind() == io::ErrorKind::Interrupted {
                    Err(error)
                } else {
                    Ok(None)
                };
            }
            changes = &[];
            // A one-shot wait that an interrupted earlier call left behind
            // fires once for its own descriptor; this wait stays registered.
            if n == 1 && fired.ident != fd as usize {
                continue;
            }
            if n == 0 || fired.flags & libc::EV_ERROR != 0 {
                return Ok(None);
            }
            return Ok(Some(usize::try_from(fired.data).unwrap_or(0)));
        }
    })
}

/// Close the sole owner of `fd`. Darwin's `close` releases the descriptor
/// even when interrupted; retrying could close a reused one.
pub(crate) fn close(fd: RawFd) -> io::Result<()> {
    // SAFETY: consumes the sole owned fd.
    checked(unsafe { libc::close(fd) } as isize)?;
    Ok(())
}

/// Read a prefix of `len` bytes into `data` at `offset` (the file position
/// when `None`). There is no file ring on Darwin, so `ring` is always false.
///
/// # Safety
/// `data` is writable for `len` bytes, and the caller holds `fd` and `data`
/// until the call returns.
pub(crate) unsafe fn read_part(
    fd: RawFd,
    data: *mut u8,
    len: usize,
    offset: Option<u64>,
    _ring: bool,
) -> io::Result<isize> {
    // SAFETY: by the contract; the syscall completes before return.
    checked(unsafe {
        match offset {
            Some(at) => libc::pread(fd, data.cast(), len, at as i64),
            None => libc::read(fd, data.cast(), len),
        }
    })
}

/// One sync of `fd`, never retried: `F_FULLFSYNC` for files and directories
/// alike (`host::sync`).
pub fn sync(fd: RawFd, directory: bool, _ring: bool) -> io::Result<()> {
    let rc = if directory {
        super::sync::sync_directory(fd)
    } else {
        super::sync::sync_data(fd)
    };
    checked(rc as isize).map(drop)
}

/// Write the vector `iov` at `at`, returning the bytes written.
pub(crate) fn zero_part(fd: RawFd, iov: &[libc::iovec], at: i64, _ring: bool) -> io::Result<usize> {
    // SAFETY: fd and the initialized vector are live throughout pwritev.
    checked(unsafe { libc::pwritev(fd, iov.as_ptr(), iov.len() as i32, at) }).map(|n| n as usize)
}
