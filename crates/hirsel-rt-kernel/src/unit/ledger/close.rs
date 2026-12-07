//! Closing a connection: sealing its inbox, cleaning what it holds, and
//! releasing its clients.
use super::*;

impl UnitCtx {
    /// Seal: every waiting send settles `Closed`; the seal answer comes after
    /// the items accepted before the seal.
    pub fn seal(&mut self, inbox: &Inbox) {
        let c = &*inbox.0;
        let side = c.side();
        assert!(!side.sealed, "sealed twice");
        side.sealed = true;
        let mut s = c.slow.lock().unwrap_or_else(PoisonError::into_inner);
        let w = c
            .hot
            .word
            .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                Some((w | SEALED) & !WAITERS)
            })
            .unwrap_or_else(|w| w);
        for wt in s.waiters.take().into_iter().flat_map(|queue| *queue) {
            if let Some(hold) = &wt.hold {
                hold.closed();
                continue;
            }
            let a = named!(
                wt.sender,
                ArrivalRef::boxed(Body::Settlement(wt.id, Settle::Closed(wt.item.rejected()))),
                format!("conn:{}", c.label),
                format!("settlement:{}:Closed", wt.label)
            );
            wt.sender.publish(a);
        }
        drop(s);
        let due = c.room.occupied(w) as u32 - side.reservations;
        side.reservations = due;
        if due == 0 {
            self.seal_answer(c);
        }
    }

    pub(in super::super) fn seal_answer(&mut self, c: &ConnCore) {
        let a = named!(
            self.port,
            ArrivalRef::boxed(Body::SealAnswer(c as *const ConnCore)),
            format!("conn:{}", c.label),
            format!("seal_answer:{}", c.label)
        );
        // Through the port, so it follows everything already published on
        // this connection (the seal's own `Closed` settlements, a close).
        self.port.publish(a);
    }

    /// After the seal answer: drop the unreceived items, last accepted first,
    /// then split the room. The room joins the admitting record (its
    /// survivors are charged there from now on) and the header plus the
    /// unused room stay charged until the last-release notice is taken. When
    /// no client is left the cleaning is the owner's own release: it takes
    /// through its notice before returning (`release_take`).
    pub fn clean(&mut self, inbox: &Inbox) -> (Vec<Value>, Vec<LedgerTake>) {
        let c = &*inbox.0;
        let side = c.side();
        assert!(
            side.seal_taken && !c.cleaned.load(Ordering::Relaxed),
            "cleaning before the seal answer, or twice"
        );
        let mut causes = Vec::new();
        while let Some(Taken { slot, value, .. }) = side.taken.pop_back(c) {
            side.release();
            if let Some(room) = value.cross_room() {
                c.release_item(slot, Value::cross_bytes(room));
            } else {
                c.release_item(slot, 0);
                if let Some(cause) = self.drop_value(value) {
                    causes.push(cause);
                }
            }
        }
        #[cfg(feature = "unit-check")]
        self.close_room(c);
        if c.admitting().is_some() {
            self.retention().rooms.push(inbox.0.clone());
        }
        let last = {
            let s = c.slow.lock().unwrap_or_else(PoisonError::into_inner);
            c.cleaned.store(true, Ordering::Release);
            s.clients == 0
        };
        self.remove_connection(Arc::as_ptr(&inbox.0).addr());
        let took = if last {
            inbox.0.owner.publish(Self::last_release(&inbox.0));
            self.own_release(&inbox.0)
        } else {
            Vec::new()
        };
        (causes, took)
    }

    fn last_release(c: &Arc<ConnCore>) -> ArrivalRef {
        named!(
            c.owner,
            ArrivalRef::boxed(Body::LastRelease(c.retained_after_clean(), c.clone())),
            format!("retire:{}", c.label),
            format!("last_release:{}", c.label)
        )
    }

    /// Drop a client. The last one closes an unsealed inbox, and retires a
    /// cleaned connection.
    /// cleaned connection; when this unit owns it, that is its own release
    /// and it takes through the notice before returning.
    pub fn drop_client(&mut self, cl: Client) -> Vec<LedgerTake> {
        let c = &*cl.0;
        let (close, last) = {
            let mut s = c.slow.lock().unwrap_or_else(PoisonError::into_inner);
            s.clients -= 1;
            if s.clients > 0 {
                return Vec::new();
            }
            let sealed = c.hot.word.load(Ordering::Acquire) & SEALED != 0;
            // Cloning requires a live client, so this is the sole transition to zero.
            (!sealed, c.cleaned.load(Ordering::Relaxed))
        };
        if close {
            let a = named!(
                c.owner,
                ArrivalRef::boxed(Body::Close(cl.0.clone())),
                format!("conn:{}", c.label),
                format!("close:{}", c.label)
            );
            c.owner.publish(a);
        }
        if last {
            let notice = Self::last_release(&cl.0);
            #[cfg(feature = "record")]
            let takes_now = !self.parking;
            #[cfg(not(feature = "record"))]
            let takes_now = true;
            if takes_now && c.owner.leads_to(&self.port) {
                // Forward links cannot change. Publish in the same port order
                // and take through our own notice during this Unit's turn.
                self.port.publish_arrival(notice, true);
                self.release_take(Arc::as_ptr(&cl.0).addr())
            } else {
                c.owner.publish(notice);
                self.own_release(&cl.0)
            }
        } else {
            Vec::new()
        }
    }

    /// After a retirement notice was published: when it went to this unit
    /// (the owner, or a helper whose port now forwards here), this was the
    /// owner's own release and it takes through the notice. A peer's release
    /// takes nothing; its notice waits for the owner's next take.
    fn own_release(&mut self, c: &Arc<ConnCore>) -> Vec<LedgerTake> {
        if !c.owner.leads_to(&self.port) {
            return Vec::new();
        }
        self.release_take(Arc::as_ptr(c).addr())
    }
}
