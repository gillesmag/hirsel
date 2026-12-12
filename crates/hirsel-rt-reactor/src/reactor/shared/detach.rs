//! Detaching socket halves from `SharedReceive` without losing unread bytes (`NET-20`).
//!
//! Detaching a read half cancels any active `io_uring` multishot receive, waits
//! for its terminal `!F_MORE` completion, drains every untaken queued/in-flight
//! arrival for that socket into `residual` in exact stream order, and either
//! returns the live read half (restoring full readiness interest) or releases it
//! when the member has already reached EOF or error.
use super::*;

/// Outcome of finalizing a `SharedReceive` read-half detach.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedDetached {
    /// The read half is still live and now owned by the caller (not closed).
    Live,
    /// The member reached peer EOF (either already taken or drained from in-flight
    /// completions); the read half was released/closed.
    Ended,
    /// The member failed with `errno` (either already taken or drained from
    /// in-flight completions); the read half was released/closed.
    Failed(i32),
}

impl Sockets {
    /// Begin detaching read half `key` from its `SharedReceive` set.
    ///
    /// Returns `true` when the half is already quiescent (epoll/kqueue/bounded,
    /// or `io_uring` multishot receive already inactive) so the caller may call
    /// [`Self::shared_detach_reader_finish`] immediately. Returns `false` when
    /// an `io_uring` `AsyncCancel` is in flight and the caller must wait until
    /// [`Self::shared_detach_reader_ready`] returns `true`.
    pub fn shared_detach_reader_begin(&mut self, key: u64) -> bool {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = key;
            true
        }
        #[cfg(target_os = "linux")]
        {
            let record = self.record(key);
            let Some(receive) = record.shared.as_ref().and_then(|member| member.receive) else {
                return true;
            };
            let (poller, owner) = self.home(record.home);
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            let done = ring.receive_begin_detach(receive);
            if !done {
                poller.submit_or_wake(owner);
            }
            done
        }
    }

    /// Whether read half `key` has no in-flight `io_uring` multishot receive
    /// remaining and is ready for [`Self::shared_detach_reader_finish`].
    pub fn shared_detach_reader_ready(&self, key: u64) -> bool {
        #[cfg(not(target_os = "linux"))]
        {
            let _ = key;
            true
        }
        #[cfg(target_os = "linux")]
        {
            let record = self.record(key);
            let Some(receive) = record.shared.as_ref().and_then(|member| member.receive) else {
                return true;
            };
            let (poller, _) = self.home(record.home);
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            !ring.receive_is_live(receive)
        }
    }

    /// Finalize detaching read half `key` after [`Self::shared_detach_reader_ready`]
    /// is `true`.
    ///
    /// Appends every untaken buffered/in-flight byte for `key` into `residual`
    /// in exact stream order. Returns `(outcome, last_half_closed)`. When
    /// `outcome` is [`SharedDetached::Live`], `key` remains open and owned by
    /// the caller with its `TcpSocketState` intact and `read_drained` cleared.
    /// When `outcome` is [`SharedDetached::Ended`] or [`SharedDetached::Failed`],
    /// `key` is released (closed).
    pub fn shared_detach_reader_finish(
        &mut self,
        key: u64,
        residual: &mut Vec<u8>,
    ) -> (SharedDetached, bool) {
        debug_assert!(self.shared_detach_reader_ready(key));
        let Some(member) = self.record_mut(key).shared.take() else {
            return (SharedDetached::Ended, false);
        };
        if member.queued {
            let set = self.sets.entries.get_mut(&member.set).unwrap();
            set.ready.retain(|&queued| queued != key);
        }
        #[cfg(not(target_os = "linux"))]
        let _ = residual;
        #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
        let mut terminal: Option<i32> = None;
        #[cfg(target_os = "linux")]
        let had_receive = member.receive.is_some();
        #[cfg(target_os = "linux")]
        if had_receive {
            let matching = {
                let arrivals = &self.sets.entries[&member.set].arrivals;
                let mut queue = arrivals.queue();
                let mut matching = Vec::new();
                let mut kept = VecDeque::with_capacity(queue.len());
                while let Some(arrival) = queue.pop_front() {
                    if arrival.socket == key {
                        matching.push(arrival);
                    } else {
                        kept.push_back(arrival);
                    }
                }
                *queue = kept;
                matching
            };
            let record = self.record(key);
            let (poller, owner) = self.home(record.home);
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            let mut needs_submit = false;
            for arrival in matching {
                if arrival.result > 0 {
                    let buffer = arrival.buffer.unwrap();
                    let start = arrival.taken as usize;
                    let len = arrival.result as usize - start;
                    let ptr = ring.receive_buffer(buffer);
                    // SAFETY: `buffer` stays out of the kernel ring until
                    // `receive_return` below; `start <= arrival.result`.
                    let slice = unsafe { std::slice::from_raw_parts(ptr.add(start), len) };
                    residual.extend_from_slice(slice);
                    if ring.receive_return(buffer) {
                        needs_submit = true;
                    }
                } else {
                    if let Some(buffer) = arrival.buffer
                        && ring.receive_return(buffer)
                    {
                        needs_submit = true;
                    }
                    if terminal.is_none() {
                        terminal = Some(if arrival.result == 0 {
                            0
                        } else {
                            -arrival.result
                        });
                    }
                }
            }
            if needs_submit {
                poller.submit_or_wake(owner);
            }
        }
        if member.done || terminal.is_some() {
            #[cfg(target_os = "linux")]
            if had_receive {
                let index = slot_of(key);
                let tag =
                    Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
                let record = self.record(key);
                let (poller, owner) = self.home(record.home);
                if record.owners & !(1 << 1) != 0 {
                    let Backend::Uring(ring) = &poller.backend else {
                        unreachable!()
                    };
                    ring.set_interest(tag, sys::INTEREST);
                    poller.submit_or_wake(owner);
                }
            }
            let last_closed = self.release(key);
            let outcome = match terminal {
                Some(errno) if errno != 0 => SharedDetached::Failed(errno),
                _ => SharedDetached::Ended,
            };
            return (outcome, last_closed);
        }
        #[cfg(target_os = "linux")]
        if had_receive {
            let index = slot_of(key);
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            let record = self.record(key);
            let (poller, owner) = self.home(record.home);
            let Backend::Uring(ring) = &poller.backend else {
                unreachable!()
            };
            ring.set_interest(tag, sys::INTEREST);
            poller.submit_or_wake(owner);
        }
        self.record_mut(key).read_drained = false;
        (SharedDetached::Live, false)
    }

    /// Detach the lent write half `key` from its `SharedReceive` set without
    /// closing it. Clears any armed writable wait, queued writable wake,
    /// rescheduled errqueue entry, and uncollected TX timestamps for its name.
    pub fn shared_detach_writer(&mut self, key: u64) -> bool {
        let Some(writer) = self.record_mut(key).lent.take() else {
            return false;
        };
        if writer.armed {
            self.waiting -= 1;
        }
        self.sets.forget_writer(&writer, key);
        true
    }
}
