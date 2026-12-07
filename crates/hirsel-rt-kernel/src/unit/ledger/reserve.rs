//! NET-20: a room reservation is a waiting send with no item. It takes its
//! turn in the connection's send order; once it is the oldest and its bytes
//! fit, its holder is told once and the reservation stays the oldest, so no
//! other send is accepted, until the holder's own send takes its place or
//! the holder releases it.
use super::*;

/// Called once when the reservation's bytes fit or the inbox was cleaned,
/// from whichever unit frees the room.
pub type RoomWake = Arc<dyn Fn() + Send + Sync>;

pub(super) struct Hold {
    wake: RoomWake,
    ready: bool,
}

impl Hold {
    /// The inbox was cleaned: the holder's next send answers `Closed`.
    pub(super) fn closed(&self) {
        (self.wake)();
    }
}

/// A place in one connection's send order.
pub struct Reservation {
    conn: Arc<ConnCore>,
    port: crate::unit::ledger::PortRef,
    id: u32,
}

impl Reservation {
    /// Give the place up. A reservation its holder's send already took, or
    /// one the seal ended, is gone already.
    pub fn release(self) {
        let c = &*self.conn;
        let mut s = c
            .slow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(queue) = s.waiters.as_mut() else {
            return;
        };
        let Some(i) = queue.iter().position(|w| {
            w.id == self.id && w.hold.is_some() && std::ptr::eq(&*w.sender, &*self.port)
        }) else {
            return;
        };
        queue.remove(i);
        UnitCtx::serve(c, &mut s);
    }
}

impl ConnCore {
    /// The oldest waiting send is a reservation: tell its holder, once, that
    /// its bytes fit. Nothing is admitted while it waits, so they still fit
    /// when the holder sends.
    pub(super) fn offer(&self, s: &mut Slow) {
        #[expect(clippy::unwrap_used, reason = "callers offer to a waiting reservation")]
        let head = s.waiters.as_mut().and_then(|q| q.front_mut()).unwrap();
        let bytes = head.bytes;
        #[expect(clippy::unwrap_used, reason = "callers offer to a waiting reservation")]
        let hold = head.hold.as_mut().unwrap();
        let w = self.hot.word.load(Ordering::Acquire);
        if !hold.ready && self.room.admit_item(w, bytes).is_some() {
            hold.ready = true;
            (hold.wake)();
        }
    }

    /// `port`'s send of `bytes` takes the place of the ready reservation it
    /// holds at the front: the word before its admission.
    #[expect(clippy::unwrap_used, reason = "the claim heads the waiters")]
    pub(super) fn claim(
        &self,
        s: &mut Slow,
        port: &crate::unit::ledger::PortRef,
        bytes: u64,
    ) -> Option<u64> {
        let head = s.waiters.as_ref()?.front()?;
        let hold = head.hold.as_ref()?;
        if !hold.ready || bytes > head.bytes || !std::ptr::eq(&**port, &*head.sender) {
            return None;
        }
        let before = self
            .hot
            .word
            .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                if w & SEALED == 0 {
                    self.room.admit_item(w, bytes)
                } else {
                    None
                }
            })
            .ok()?;
        s.waiters.as_mut().unwrap().pop_front();
        Some(before)
    }
}

impl UnitCtx {
    /// Publish the item whose send took its reservation's place, then serve
    /// the sends that waited behind the reservation.
    pub(super) fn place(c: &ConnCore, s: &mut Slow, before: u64, mut item: Outgoing, bytes: u64) {
        if let Outgoing::Ledger(v) = &mut item {
            Self::pay_into_room(c, v);
        }
        Self::publish_item(c, before, item, bytes);
        Self::serve(c, s);
    }

    /// Reserve room for one item of at most `bytes` content bytes (at most
    /// the whole room) on `c`, behind every send that waits now.
    pub fn reserve(&mut self, c: &Arc<ConnCore>, bytes: u64, wake: RoomWake) -> Reservation {
        let id = self.next_send;
        self.next_send += 1;
        let mut s = c
            .slow
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let open = c
            .hot
            .word
            .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                (w & SEALED == 0).then_some(w | WAITERS)
            })
            .is_ok();
        if open {
            s.waiters
                .get_or_insert_with(Box::default)
                .push_back(Waiter {
                    id,
                    sender: self.port.clone(),
                    item: Outgoing::Ledger(Value::plain(Default::default())),
                    bytes: bytes.min(c.room.bytes()),
                    hold: Some(Hold { wake, ready: false }),
                    #[cfg(feature = "unit-check")]
                    label: format!("{}.R{id}", self.label),
                });
            Self::serve(c, &mut s);
        } else {
            drop(s);
            wake();
        }
        Reservation {
            conn: c.clone(),
            port: self.port.clone(),
            id,
        }
    }
}
