//! Register, limit and take a shared receive's read halves.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;

/// # Safety
/// A live shared receive and a uniquely owned read half, which is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_add(
    context: *mut Context,
    shared: u64,
    half: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded live set and uniquely owned half.
    unsafe { add(context, shared, half, name, None) }
}

/// # Safety
/// A live shared receive and a uniquely owned read half, which is consumed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_add_credit(
    context: *mut Context,
    shared: u64,
    half: u64,
    name: u64,
    credit: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: forwarded live set and uniquely owned half.
    unsafe { add(context, shared, half, name, Some(credit)) }
}

unsafe fn add(
    context: *mut Context,
    shared: u64,
    half: u64,
    name: u64,
    credit: Option<u64>,
) -> Outcome {
    // SAFETY: the task owns the half and pins its run's files.
    unsafe {
        let set = set_of(shared);
        let files = set.files;
        if let Some(provider) = served::half(context, files, half, 1)
            && !set.members.contains_key(&name)
        {
            return match set.add_served(provider, half, name) {
                Ok(reader) => {
                    set.members.insert(
                        name,
                        Member {
                            carrier: half,
                            done: None,
                            credit,
                            served: Some(reader),
                        },
                    );
                    Outcome::default()
                }
                Err(outcome) => {
                    hirsel_core_socket_drop(context, half);
                    outcome
                }
            };
        }
        // A pipe and a datagram socket have no stream in this registry.
        if !stream_half(context, files, half, 1) || set.members.contains_key(&name) {
            hirsel_core_socket_drop(context, half);
            return crate::os_net::error(libc::EINVAL);
        }
        if let Some(source) = source(files, half) {
            let poller = match (*files).sockets.poller() {
                Ok(poller) => poller,
                Err(e) => {
                    hirsel_core_socket_drop(context, half);
                    return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
                }
            };
            // A TLS stream's bytes are its session's to open.
            let layered = (*files).tls_sessions.contains_key(&(source & !3));
            let added = if credit.is_some() {
                (*files)
                    .sockets
                    .shared_add_bounded(set.reactor, source, name, layered)
            } else if layered {
                (*files)
                    .sockets
                    .shared_add_layered(set.reactor, source, name)
            } else {
                (*files).sockets.shared_add(set.reactor, source, name)
            };
            if let Err(e) = added {
                hirsel_core_socket_drop(context, half);
                return crate::os_net::error(e.raw_os_error().unwrap_or(libc::EIO));
            }
            if credit == Some(0) {
                (*files).sockets.shared_pause(source, true);
            }
            hirsel_rt_kernel::tasks::attach_net(&raw mut (*files).sockets, poller);
        }
        set.members.insert(
            name,
            Member {
                carrier: half,
                done: None,
                credit,
                served: None,
            },
        );
        Outcome::default()
    }
}

impl Set {
    /// Update the taker's allowance and its readiness as one transition.
    unsafe fn credit(&mut self, name: u64, credit: u64) -> Outcome {
        let Some(member) = self.members.get_mut(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        let Some(remaining) = &mut member.credit else {
            return crate::os_net::error(libc::EINVAL);
        };
        let old = std::mem::replace(remaining, credit);
        if let Some(reader) = &mut member.served {
            self.served.credit(name, reader, old, credit);
        } else if (old == 0) != (credit == 0) {
            // SAFETY: the set owns this read half and its files.
            unsafe {
                if let Some(key) = source(self.files, member.carrier) {
                    (*self.files).sockets.shared_pause(key, credit == 0);
                }
            }
        }
        Outcome::default()
    }
}

/// # Safety
/// A live shared receive, exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_credit(
    _context: *mut Context,
    shared: u64,
    name: u64,
    credit: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins the set.
    unsafe { set_of(shared).credit(name, credit) }
}

/// # Safety
/// A live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_remove(
    _context: *mut Context,
    shared: u64,
    name: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files.
    unsafe {
        let set = set_of(shared);
        let Some(mut member) = set.members.remove(&name) else {
            return crate::os_net::error(libc::ENOENT);
        };
        match member.served.take() {
            Some(reader) => set.remove_served_reader(name, member.carrier, reader),
            None => release(set.files, member.carrier),
        }
        match member.done {
            Some(errno) if errno != 0 => failed(errno as i32),
            _ => Outcome::default(),
        }
    }
}

/// # Safety
/// A live shared receive and a live Bytes carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_take(
    _context: *mut Context,
    shared: u64,
    operand: *mut Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the task pins its run's files and the carrier.
    unsafe {
        let set = set_of(shared);
        let buffer = (*operand).appendable();
        let room = buffer.capacity.saturating_sub(buffer.len);
        if room == 0 {
            return crate::os_net::error(libc::ENOBUFS);
        }
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        if hirsel_rt_kernel::io_sweep::synchronous(SHARED_TAKE, _site) {
            return crate::os_net::error(libc::EIO);
        }
        let out = std::slice::from_raw_parts_mut(buffer.data.add(buffer.len), room);
        #[cfg(feature = "record")]
        let group = hirsel_rt_kernel::tasks::current_group();
        // Each take is an in-operation take point, whatever it finds.
        #[cfg(feature = "record")]
        Group::reach(group);
        // A served member's server answers a replay too: nothing is recorded.
        let served = set.take_served(out);
        #[cfg(feature = "record")]
        let replayed = group
            .filter(|group| served.is_none() && group.replaying())
            .map(|group| {
                use crate::recording::Piece;
                let ordinal = shared_ordinal(shared);
                let Some((key, piece, frame)) = crate::recording::shared_taken_due(group, ordinal)
                else {
                    return SharedTaken::Empty;
                };
                let bytes = match &piece {
                    Piece::Bytes(bytes) => bytes.len(),
                    _ => 0,
                };
                if !set.members.get(&key).is_some_and(|member| {
                    member.served.is_none()
                        && member.done.is_none()
                        && member.credit != Some(0)
                        && bytes <= room
                        && bytes as u64 <= member.credit.unwrap_or(u64::MAX)
                }) {
                    crate::recording::shared_mismatch(
                        group,
                        &frame,
                        "a take that does not fit this member",
                    );
                    return SharedTaken::Empty;
                }
                match piece {
                    Piece::Bytes(bytes) => {
                        out[..bytes.len()].copy_from_slice(&bytes);
                        SharedTaken::Bytes {
                            key,
                            len: bytes.len(),
                        }
                    }
                    Piece::Ended => SharedTaken::Ended { key },
                    Piece::Failed(errno) => SharedTaken::Failed {
                        key,
                        errno: errno as i32,
                    },
                }
            });
        #[cfg(not(feature = "record"))]
        let replayed: Option<SharedTaken> = None;
        let taken = match served.or(replayed) {
            Some(taken) => taken,
            None => {
                let taken = take_live(set, out);
                #[cfg(feature = "record")]
                {
                    use hirsel_tape_format::Taken;
                    let ordinal = shared_ordinal(shared);
                    let record = crate::recording::shared_taken;
                    match taken {
                        SharedTaken::Empty | SharedTaken::Readable { .. } => {}
                        SharedTaken::Bytes { key, len } => {
                            record(group, ordinal, key, Taken::Bytes(&out[..len]));
                        }
                        SharedTaken::Ended { key } => record(group, ordinal, key, Taken::Ended),
                        SharedTaken::Failed { key, errno } => {
                            record(group, ordinal, key, Taken::Failed(errno as u32));
                        }
                    }
                }
                taken
            }
        };
        let finish = |set: &mut Set, key: u64, errno: u32| {
            if let Some(member) = set.members.get_mut(&key) {
                member.done = Some(errno);
            }
            Outcome {
                value: key,
                ..Outcome::default()
            }
        };
        match taken {
            SharedTaken::Empty | SharedTaken::Readable { .. } => {
                set.armed = true;
                crate::os_net::signal(6)
            }
            SharedTaken::Bytes { key, len } => {
                if let Some(credit) = set.members[&key].credit {
                    set.credit(key, credit - len as u64);
                }
                (*operand).len = buffer.len + len;
                Outcome {
                    value: key,
                    written: len as u64,
                    ..Outcome::default()
                }
            }
            SharedTaken::Ended { key } => finish(set, key, 0),
            // A failure is never errno 0.
            SharedTaken::Failed { key, errno } => finish(set, key, (errno as u32).max(1)),
        }
    }
}

/// The next piece of a live set. A TLS member's bytes come through its
/// session, which may hold more than one take's worth.
unsafe fn take_live(set: &mut Set, out: &mut [u8]) -> SharedTaken {
    // SAFETY: the run pins its files, and a layered member has a session.
    unsafe {
        let files = set.files;
        loop {
            let (key, socket) =
                match (*files)
                    .sockets
                    .shared_take_with_credit(set.reactor, out, |key| {
                        set.members[&key].credit.unwrap_or(u64::MAX) as usize
                    }) {
                    SharedTaken::Readable { key, socket } => (key, socket),
                    taken => return taken,
                };
            let fd = (*files).sockets.fd(socket);
            #[expect(
                clippy::unwrap_used,
                reason = "a readable member here is layered, so it has a session"
            )]
            let stream = (*files).tls_sessions.get_mut(&(socket & !3)).unwrap();
            let room = out
                .len()
                .min(set.members[&key].credit.unwrap_or(u64::MAX) as usize);
            match stream.receive(fd, &mut out[..room]) {
                // It read the socket dry: its next edge queues it again.
                None => {}
                Some(got) if got.error == IoError::OK && got.status == 0 && got.value != 0 => {
                    (*files).sockets.shared_requeue(socket);
                    return SharedTaken::Bytes {
                        key,
                        len: got.value as usize,
                    };
                }
                Some(got) => {
                    (*files).sockets.shared_finish(socket);
                    return if got.error == IoError::OK && got.status == 0 {
                        SharedTaken::Ended { key }
                    } else {
                        SharedTaken::Failed {
                            key,
                            errno: pack(got) as i32,
                        }
                    };
                }
            }
        }
    }
}
