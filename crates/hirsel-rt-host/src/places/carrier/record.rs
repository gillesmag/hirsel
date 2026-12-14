//! A Tier 1 end's records on its socket: how a frame is written inline or in a sealed
//! `memfd`, how a sealed frame keeps its room until the peer takes it, and how a record
//! is read into the inbound queue.
use super::{FRAME_LIMIT, Frame, Queue};
use crate::{host::link_rights, places::link::Rights};
use std::{
    collections::VecDeque,
    io::{self, IoSlice, Write},
    os::{fd::AsFd, fd::AsRawFd, unix::net::UnixStream},
    sync::Arc,
    time::Duration,
};

/// Whether the peer has closed its socket entirely (both directions), as opposed to a
/// half-close (`SHUT_WR` on the peer or `SHUT_RD` locally).
pub(super) fn peer_hung_up(stream: &UnixStream) -> bool {
    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: `pfd` is a valid single-element array for the live fd.
    let rc = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    rc > 0 && (pfd.revents & (libc::POLLHUP | libc::POLLERR)) != 0
}

pub(super) enum ReadFrame {
    Queued,
    /// The inbound queue closed while the record waited for room.
    Closed,
    Eof,
    Broken,
}

/// The longest frame a Tier 1 record carries inline when a sealed `memfd` can be made.
pub(in crate::places) const INLINE_LIMIT: usize = 4096;
/// The record-header bit that says the frame rides in the record's sealed `memfd`.
pub(in crate::places) const SEALED: u64 = 1 << 63;

/// The first and longest waits between a write thread's checks for sealed frames the peer
/// has taken, while it holds some and has nothing to write.
pub(super) const RECEIPT_POLL_FIRST: Duration = Duration::from_micros(50);
pub(super) const RECEIPT_POLL_LAST: Duration = Duration::from_millis(20);

/// Sealed frames a write thread has written whose `memfd` the peer has not yet taken,
/// oldest first. Each keeps its bytes and slot in the outbound room until the socket's
/// unread bytes show its record was read; dropping this frees the rest.
pub(super) struct Sent {
    queue: Arc<Queue>,
    /// Each frame's length and the value of `written` once its record was written.
    pub(super) frames: VecDeque<(u64, u64)>,
    /// The socket's unread bytes each record added, as measured around its write. A read
    /// during the write only lowers a measure, so a frame is never freed early.
    written: u64,
}

impl Sent {
    pub(super) fn new(queue: Arc<Queue>) -> Self {
        Self {
            queue,
            frames: VecDeque::new(),
            written: 0,
        }
    }

    /// Free every frame whose record and everything before it the peer has read: the
    /// socket's unread bytes fit within what was written after it.
    pub(super) fn settle(&mut self, socket: &UnixStream) {
        let Some(unread) = link_rights::unread(socket) else {
            return;
        };
        let (mut len, mut count) = (0, 0);
        while let Some(&(frame, mark)) = self.frames.front()
            && unread <= self.written.saturating_sub(mark)
        {
            self.frames.pop_front();
            len += frame;
            count += 1;
        }
        if count > 0 {
            self.queue.release_sent(len, count);
        }
    }

    fn measured<T>(
        &mut self,
        socket: &UnixStream,
        write: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<T> {
        let before = if self.frames.is_empty() {
            None
        } else {
            link_rights::unread(socket)
        };
        let done = write()?;
        if let (Some(before), Some(after)) = (before, link_rights::unread(socket)) {
            self.written += after.saturating_sub(before);
        }
        Ok(done)
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        let len = self.frames.iter().map(|&(len, _)| len).sum();
        if !self.frames.is_empty() {
            self.queue.release_sent(len, self.frames.len());
        }
    }
}

/// Write one frame's record. A sealed `memfd` replaces the frame's heap copy before the
/// send, and the frame's room covers whichever copy exists until the peer has taken it.
pub(super) fn write_frame(
    socket: &UnixStream,
    frame: Frame,
    sent: &mut Sent,
) -> std::io::Result<()> {
    let Frame {
        bytes,
        _lease: lease,
    } = frame;
    if bytes.len() > INLINE_LIMIT
        && let Some(fd) = link_rights::sealed(&bytes)
    {
        let header = (bytes.len() as u64 | SEALED).to_le_bytes();
        drop(bytes);
        let len = sent.queue.hold_sent(lease);
        sent.frames.push_back((len, u64::MAX));
        sent.measured(socket, || {
            let n = link_rights::send_with_right(socket, &header, fd.as_fd())?;
            { socket }.write_all(&header[n..])
        })?;
        if let Some(last) = sent.frames.back_mut() {
            last.1 = sent.written;
        }
        return Ok(());
    }
    let written = sent.measured(socket, || {
        write_frame_parts(socket, &(bytes.len() as u64).to_le_bytes(), &bytes)
    });
    drop(lease);
    written
}

pub(in crate::places) fn write_frame_parts(
    socket: &UnixStream,
    header: &[u8; 8],
    body: &[u8],
) -> io::Result<()> {
    write_frame_parts_with(header, body, |parts| link_rights::send(socket, parts, None))
}

pub(in crate::places) fn write_frame_parts_with(
    header: &[u8; 8],
    body: &[u8],
    mut send: impl FnMut(&[IoSlice<'_>]) -> io::Result<usize>,
) -> io::Result<()> {
    let mut parts = [IoSlice::new(header), IoSlice::new(body)];
    let mut remaining = parts.as_mut_slice();
    while !remaining.is_empty() {
        let written = send(remaining)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        IoSlice::advance_slices(&mut remaining, written);
    }
    Ok(())
}

/// Read one record into `inbound`. The header is peeked, so its room is reserved before
/// the record and any `memfd` on it leave the socket; a header the stream delivers in
/// pieces is taken first instead.
pub(super) fn read_frame(reader: &mut Rights, inbound: &Arc<Queue>) -> ReadFrame {
    let mut word = [0; 8];
    let peeked = match link_rights::peek(&reader.stream, &mut word) {
        Some(0) => return ReadFrame::Eof,
        Some(peeked) => peeked,
        None => return ReadFrame::Broken,
    };
    let reserved_first = peeked == word.len();
    if !reserved_first && reader.read_exact(&mut word).is_none() {
        return ReadFrame::Broken;
    }
    let header = u64::from_le_bytes(word);
    let Ok(len) = usize::try_from(header & !SEALED) else {
        return ReadFrame::Broken;
    };
    if len > FRAME_LIMIT || len as u64 > inbound.lock().room {
        return ReadFrame::Broken;
    }
    let sealed = header & SEALED != 0;
    if sealed && len <= INLINE_LIMIT {
        return ReadFrame::Broken;
    }
    let Some(lease) = inbound.stage_blocking(len as u64) else {
        return ReadFrame::Closed;
    };
    if reserved_first && reader.read_exact(&mut word).is_none() {
        return ReadFrame::Broken;
    }
    let fd = reader.fds.pop();
    if sealed != fd.is_some() {
        return ReadFrame::Broken;
    }
    let frame = match fd {
        Some(fd) => match link_rights::unseal(fd, len) {
            Some(frame) => frame,
            None => return ReadFrame::Broken,
        },
        None => {
            let mut frame = vec![0; len];
            if reader.read_exact(&mut frame).is_none() || !reader.fds.is_empty() {
                return ReadFrame::Broken;
            }
            frame
        }
    };
    if inbound.push_staged(lease, frame) {
        ReadFrame::Queued
    } else {
        ReadFrame::Closed
    }
}
