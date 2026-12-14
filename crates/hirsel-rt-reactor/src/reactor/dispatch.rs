use super::*;
use crate::ready::Ready;

pub(super) struct Edges<'a> {
    pub(super) slots: &'a mut [Slot],
    pub(super) waiting: &'a mut usize,
    pub(super) sets: &'a mut shared::Sets,
}

pub(super) struct Registrations {
    dispatch: fn(&mut Sockets, u64, Ready, &mut dyn FnMut(u64)),
    pub(super) retire: fn(&Sockets),
}

static REGISTRATIONS: Registrations = Registrations {
    dispatch: |sockets, identity, flags, ready| {
        Sockets::dispatch_edge(&mut sockets.edges(), identity, flags, ready);
    },
    retire: Sockets::retire_registrations,
};

impl Sockets {
    pub(super) fn register(&mut self, key: u64) -> io::Result<()> {
        let index = ((key >> 2) as u32) as usize;
        if self.slots[index].record.as_ref().unwrap().registered {
            return Ok(());
        }
        self.poller()?;
        let (home, owner) = match &self.shared {
            Some(shared) => (shared.slots.here)().map_or((0, false), |h| (h.slot, true)),
            None => (0, true),
        };
        let tag = Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
        let (poller, _) = self.home(home);
        let poller = poller.clone();
        let record = self.slots[index].record.as_mut().unwrap();
        poller.add(record.watch_fd(&poller)?, tag, owner)?;
        record.home = home;
        record.registered = true;
        self.registrations = Some(&REGISTRATIONS);
        Ok(())
    }

    fn retire_registrations(&self) {
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(record) = &slot.record
                && record.registered
            {
                let tag = Self::registration_tag(self.shared_unit(), index, slot.generation);
                let _ = self.unregister(record, tag, record.own_listener);
            }
        }
    }

    /// Register a socket once and publish this direction's current waiter.
    /// Only the registry's holder dispatches completions, so readiness
    /// reported before the waiter is published still finds it.
    pub fn arm(&mut self, key: u64, write: bool, token: u64) -> io::Result<u64> {
        self.register(key)?;
        let index = ((key >> 2) as u32) as usize;
        let generation = self.slots[index].generation;
        let r = self.record_mut(key);
        if r.waiters[usize::from(write)].replace(token).is_none() {
            self.waiting += 1;
        }
        Ok(tag(index, generation))
    }
    pub fn disarm(&mut self, key: u64, write: bool) {
        if self.record_mut(key).waiters[usize::from(write)]
            .take()
            .is_some()
        {
            self.waiting -= 1;
        }
    }
    /// An edge names a live socket. A direction's waiter still retries its
    /// syscall before committing a result, including after stale readiness.
    pub fn dispatch(&mut self, identity: u64, flags: Ready, mut ready: impl FnMut(u64)) {
        if let Some(operations) = self.registrations {
            (operations.dispatch)(self, identity, flags, &mut ready);
        }
    }

    fn edges(&mut self) -> Edges<'_> {
        Edges {
            slots: &mut self.slots,
            waiting: &mut self.waiting,
            sets: &mut self.sets,
        }
    }

    fn dispatch_edge(
        edges: &mut Edges<'_>,
        identity: u64,
        flags: Ready,
        mut ready: impl FnMut(u64),
    ) {
        let index = identity as usize & (SOCKET_SLOT_LIMIT - 1);
        let Edges {
            slots,
            waiting,
            sets,
        } = edges;
        let Some(slot) = slots.get_mut(index) else {
            return;
        };
        // A shared tag keeps 16 generation bits. A stale edge that matches
        // only readies a waiter that retries its syscall.
        if slot.generation & 0xffff != (identity >> SOCKET_SLOT_BITS) as u32 & 0xffff {
            return;
        }
        let Some(r) = slot.record.as_mut() else {
            return;
        };
        let mut failed = flags.is_failed();
        if flags.is_error()
            && let Some(config) = r
                .tcp
                .as_ref()
                .filter(|tcp| tcp.tx_opt_id_armed)
                .and_then(|tcp| tcp.options.stamps)
        {
            let fd = r.fd.as_raw_fd();
            let so_error = if let Some(writer) = r.lent.as_ref() {
                let key = (u64::from(slot.generation) << 34) | ((index as u64) << 2) | 2;
                sets.drain_tx_errqueue(writer.set, key, writer.user, fd, config)
            } else {
                let (_hit_cap, so_error) = super::tcp::stamps::drain_errqueue_fd(
                    fd,
                    None,
                    config,
                    crate::TimestampSettings::DEFAULT.tx_stamp_batch as usize,
                    |_| {},
                );
                so_error
            };
            if so_error != 0 {
                if let Some(tcp) = r.tcp.as_mut()
                    && tcp.pending_error.is_none()
                {
                    tcp.pending_error = Some(so_error);
                }
                failed = true;
            } else {
                // `EPOLLERR` with `SO_ERROR == 0` came solely from `MSG_ERRQUEUE`.
                failed = flags.is_hang_up();
            }
        }
        let terminal = failed || flags.is_read_closed();
        if terminal || flags.is_readable() {
            r.read_drained = false;
            r.read_terminal |= terminal;
            if let Some(token) = r.waiters[0].take() {
                **waiting -= 1;
                ready(token);
            }
            if let Some(member) = r.shared.as_mut() {
                let key = (u64::from(slot.generation) << 34) | ((index as u64) << 2) | 1;
                sets.readable(member, key);
            }
        }
        if failed || flags.is_writable() {
            if let Some(token) = r.waiters[1].take() {
                **waiting -= 1;
                ready(token);
            }
            if let Some(writer) = r.lent.as_mut() {
                let key = (u64::from(slot.generation) << 34) | ((index as u64) << 2) | 2;
                sets.writable(writer, key, waiting);
            }
        }
    }
    /// Poll only returned registrations while holding the driver token
    /// and exclusive access to the socket registry.
    pub fn poll(
        &mut self,
        timeout_ns: Option<u64>,
        mut ready: impl FnMut(u64),
    ) -> io::Result<usize> {
        if self.shared.is_some() {
            return Ok(0);
        }
        if self.sets.has_errqueue_pending() {
            shared::Sets::drain_rescheduled(self);
        }
        let Some(poller) = self.poller.as_ref() else {
            return Ok(0);
        };
        let errqueue_due = self.sets.has_errqueue_pending();
        // Shared readers keep poll interest between notifications, even without a task waiter.
        if timeout_ns == Some(0) && self.waiting == 0 && !poller.has_udp_groups() && !errqueue_due {
            return Ok(0);
        }
        let timeout_ns = if errqueue_due { Some(0) } else { timeout_ns };
        let poller = poller.clone();
        (poller.operations.poll_registry)(&poller, self.edges(), timeout_ns, &mut ready)
    }

    pub(super) fn poll_registry(
        poller: &Poller,
        edges: Edges<'_>,
        timeout_ns: Option<u64>,
        ready: &mut dyn FnMut(u64),
    ) -> io::Result<usize> {
        let Some(events) = poller.poll(timeout_ns)? else {
            return Ok(0);
        };
        Ok(Self::dispatch_batch(edges, events, ready))
    }

    /// Apply a poll from this registry's driver. Closing or reusing a slot
    /// invalidates any edge still in a worker's poll batch.
    pub fn dispatch_polled(&mut self, events: PollEvents<'_>, ready: impl FnMut(u64)) -> usize {
        Self::dispatch_batch(self.edges(), events, ready)
    }

    fn dispatch_batch(
        mut edges: Edges<'_>,
        events: PollEvents<'_>,
        mut ready: impl FnMut(u64),
    ) -> usize {
        for event in &events.0[..events.1] {
            if event.token() != WAKE {
                Self::dispatch_edge(&mut edges, event.token(), event.ready(), &mut ready);
            }
        }
        events.1
    }
}
