//! `SharedReceive` TX timestamp sends, bounded errqueue ring, and batch drain.
use super::*;
use hirsel_core_net::tcp_options::{TimestampConfig, TxStamp};

pub(super) fn drain_tx_errqueue_for_set(
    sets: &mut Sets,
    set_id: u32,
    writer_key: u64,
    user: u64,
    fd: i32,
    config: TimestampConfig,
) -> i32 {
    let Some(set) = sets.entries.get_mut(&set_id) else {
        let (_hit_cap, so_error) = super::super::tcp::stamps::drain_errqueue_fd(
            fd,
            None,
            config,
            crate::TimestampSettings::DEFAULT.tx_stamp_batch as usize,
            |_| {},
        );
        return so_error;
    };
    let batch = set.tx_stamp_batch;
    let (hit_cap, so_error) =
        super::super::tcp::stamps::drain_errqueue_fd(fd, Some(user), config, batch, |stamp| {
            set.push_tx_stamp(stamp);
        });
    if hit_cap && !set.errqueue_reschedule.contains(&writer_key) {
        set.errqueue_reschedule.push_back(writer_key);
        sets.errqueue_pending.insert(set_id);
        set.mark_ready();
    }
    so_error
}

impl Sockets {
    pub fn shared_send_stamped(
        &mut self,
        key: u64,
        prefix: &[u8],
        tail: &[u8],
    ) -> SharedSentStamped {
        let Some(stamps) = self
            .record(key)
            .tcp
            .as_ref()
            .and_then(|tcp| tcp.options.stamps)
            .filter(|stamps| stamps.mask.any_tx())
        else {
            return SharedSentStamped::Invalid;
        };
        if let Some(errno) = self.take_pending_error(key) {
            return SharedSentStamped::Failed(errno);
        }
        if prefix.is_empty() && tail.is_empty() {
            return SharedSentStamped::Committed { len: 0, seq: 0 };
        }
        let fd = self.record(key).fd.as_raw_fd();
        match super::super::tcp::stamps::send_stamped_fd(fd, prefix, tail, stamps.mask) {
            Ok(0) => SharedSentStamped::Committed { len: 0, seq: 0 },
            Ok(committed) => {
                let seq = self.advance_tx_cursor(key, committed);
                SharedSentStamped::Committed {
                    len: committed,
                    seq,
                }
            }
            Err(libc::EAGAIN) => {
                self.shared_arm(key);
                SharedSentStamped::Blocked
            }
            Err(libc::EOPNOTSUPP) => SharedSentStamped::Unsupported,
            Err(errno) => SharedSentStamped::Failed(errno),
        }
    }

    pub fn shared_tx_stamp(&mut self, set: u32) -> Option<TxStamp> {
        if let Some(stamp) = self
            .sets
            .entries
            .get_mut(&set)
            .unwrap()
            .tx_stamps
            .pop_front()
        {
            return Some(stamp);
        }
        let pending = &mut self.sets.entries.get_mut(&set).unwrap().errqueue_reschedule;
        let writer_key = pending.pop_front();
        if pending.is_empty() {
            self.sets.errqueue_pending.remove(&set);
        }
        if let Some(writer_key) = writer_key {
            self.drain_one_rescheduled(set, writer_key);
            return self
                .sets
                .entries
                .get_mut(&set)
                .unwrap()
                .tx_stamps
                .pop_front();
        }
        None
    }

    pub fn shared_tx_stamps_dropped(&self, set: u32) -> u64 {
        self.sets.entries[&set].tx_stamps_dropped
    }

    #[cfg(test)]
    pub(in crate::reactor) fn shared_set_tx_stamp_limits(
        &mut self,
        set: u32,
        queue: usize,
        batch: usize,
    ) {
        let entry = self.sets.entries.get_mut(&set).unwrap();
        entry.tx_stamp_queue = queue;
        entry.tx_stamp_batch = batch;
    }

    fn drain_one_rescheduled(&mut self, set_id: u32, writer_key: u64) {
        let index = slot_of(writer_key);
        let generation = (writer_key >> 34) as u32;
        let Some(slot) = self.slots.get_mut(index) else {
            return;
        };
        if slot.generation != generation {
            return;
        }
        let Some(record) = slot.record.as_mut() else {
            return;
        };
        let Some(config) = record
            .tcp
            .as_ref()
            .filter(|tcp| tcp.tx_opt_id_armed)
            .and_then(|tcp| tcp.options.stamps)
        else {
            return;
        };
        let Some(writer) = record.lent.as_ref().filter(|w| w.set == set_id) else {
            return;
        };
        let user = writer.user;
        let fd = record.fd.as_raw_fd();
        let so_error =
            drain_tx_errqueue_for_set(&mut self.sets, set_id, writer_key, user, fd, config);
        if so_error != 0 {
            if let Some(tcp) = record.tcp.as_mut()
                && tcp.pending_error.is_none()
            {
                tcp.pending_error = Some(so_error);
            }
            record.read_drained = false;
            record.read_terminal = true;
            if let Some(member) = record.shared.as_mut() {
                let read_key = (writer_key & !3) | 1;
                self.sets.readable(member, read_key);
            }
            if let Some(writer) = record.lent.as_mut() {
                self.sets.writable(writer, writer_key, &mut self.waiting);
            }
        }
    }

    pub(super) fn shared_drain_rescheduled_errqueues(&mut self) {
        let mut work = Vec::new();
        for set_id in std::mem::take(&mut *self.sets.errqueue_pending) {
            let set = self.sets.entries.get_mut(&set_id).unwrap();
            work.extend(
                set.errqueue_reschedule
                    .drain(..)
                    .map(|writer_key| (set_id, writer_key)),
            );
        }
        for (set_id, writer_key) in work {
            self.drain_one_rescheduled(set_id, writer_key);
        }
    }
}
