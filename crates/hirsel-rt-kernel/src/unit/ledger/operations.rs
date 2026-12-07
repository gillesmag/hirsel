use super::*;

/// What a take did.
#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    Credits,
    LastRelease,
    HelperEnd,
    Accepted(u32),
    Closed(u32),
    Withdrawn(u32),
    Item,
    Close,
    SealAnswer,
    Cancel,
    SharedRelease,
}

/// The arrival kind, affected identity, and optional checker name.
pub type LedgerTake = (Took, usize, TakeInfo);

impl UnitCtx {
    pub(super) fn blank(#[allow(unused)] label: String, port: PortRef) -> UnitCtx {
        UnitCtx {
            owns_registration: false,
            port,
            #[cfg(feature = "unit-check")]
            books: Vec::new(),
            first_connection: None,
            #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
            held: None,
            #[cfg(feature = "record")]
            parking: false,
            #[cfg(feature = "record")]
            released_own: false,
            join: 0,
            helper: false,
            #[cfg(feature = "unit-check")]
            cell_res: None,
            #[cfg(feature = "unit-check")]
            cell: None,
            rare: None,
            #[cfg(feature = "unit-check")]
            next_conn: 0,
            #[cfg(feature = "unit-check")]
            next_spawn: 0,
            #[cfg(feature = "unit-check")]
            next_shared: 0,
            #[cfg(feature = "unit-check")]
            next_board: 0,
            next_send: 0,
            wait_form: 0,
            #[cfg(feature = "unit-check")]
            next_bound: 0,
            #[cfg(feature = "unit-check")]
            label,
        }
    }

    pub(super) fn retention(&mut self) -> &mut UnitRetention {
        self.rare().retained.get_or_insert_with(Box::default)
    }

    /// The rarely live ledger state, installed on first use.
    pub(crate) fn rare(&mut self) -> &mut Rare {
        self.rare.get_or_insert_with(Box::default)
    }

    pub(super) fn retained(&self) -> Option<&UnitRetention> {
        self.rare.as_ref()?.retained.as_deref()
    }

    pub(super) fn retained_mut(&mut self) -> Option<&mut UnitRetention> {
        self.rare.as_mut()?.retained.as_deref_mut()
    }

    pub(crate) fn socket_registry(&self) -> *mut hirsel_rt_reactor::Sockets {
        self.rare
            .as_ref()
            .map_or(std::ptr::null_mut(), |rare| rare.sockets)
    }

    pub(crate) fn lang_operations_mut(&mut self) -> Option<&mut crate::units_lang::UnitOperations> {
        self.rare.as_mut()?.operations.as_deref_mut()
    }

    /// Whether more than `n` (0 or 1) tasks wait on something another
    /// unit settles: the scheduler does not call such a wait a deadlock.
    #[inline(always)]
    pub(crate) fn waits_over(&self, n: u8) -> bool {
        debug_assert!(n < 2);
        self.wait_form > n
    }

    #[cfg(feature = "unit-check")]
    pub(crate) fn waits(&self) -> usize {
        match self.wait_form {
            0 | 1 => usize::from(self.wait_form),
            _ => self.rare.as_ref().map_or(0, |rare| rare.waits),
        }
    }

    pub(crate) fn wait_add(&mut self) {
        match self.wait_form {
            0 => self.wait_form = 1,
            1 => {
                // The full count is stored before the second wait is accepted.
                self.rare().waits = 2;
                self.wait_form = 2;
            }
            _ => self.rare().waits += 1,
        }
    }

    pub(crate) fn wait_sub(&mut self) {
        match self.wait_form {
            #[expect(clippy::panic, reason = "each wait ends once")]
            0 => panic!("a wait ended twice"),
            1 => self.wait_form = 0,
            _ => {
                let rare = self.rare();
                rare.waits -= 1;
                if rare.waits == 1 {
                    self.wait_form = 1;
                }
            }
        }
    }

    /// The oldest arrival queued ahead of a take. Queued arrivals are rare,
    /// so the pop stays out of the inlined pump.
    #[inline(never)]
    fn pop_reached(&mut self) -> Option<ArrivalRef> {
        self.rare.as_mut()?.reached.pop_front()
    }

    pub(super) fn reached_is_empty(&self) -> bool {
        self.rare
            .as_ref()
            .is_none_or(|rare| rare.reached.is_empty())
    }

    #[cfg(feature = "unit-check")]
    pub fn take_finalizer_nodes(&mut self) -> Vec<Option<Shared>> {
        self.retained_mut()
            .map_or_else(Vec::new, |r| std::mem::take(&mut r.fin_made))
    }

    /// A language unit: the program's limits account for its bytes.
    pub fn unfunded() -> UnitCtx {
        UnitCtx::blank(String::new(), Port::new())
    }

    pub(crate) fn on_port(port: PortRef) -> Self {
        Port::install_inbox_drop();
        Self::blank(String::new(), port)
    }

    /// Bind the unit to the pool unit `id`: a publish to a parked port wakes it.
    pub fn bind(&self, id: crate::unit::UnitKey) {
        self.port.set_wake(id);
    }

    /// The running receiver can take its own item without dispatching an
    /// inbox wake. Older arrivals and batches still go through `take`.
    /// Inlined: it is the receive fast path in the dispatcher and in both
    /// receive forms, and a call here costs `x_pingpong` about 2% of its Ir.
    #[inline(always)]
    pub fn take_single_item(&mut self, c: &ConnCore) -> bool {
        if !self.reached_is_empty() {
            return false;
        }
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        if self.hooked() {
            return false;
        }
        let Some(arrival) = self.port.take_single_item(c) else {
            return false;
        };
        #[expect(clippy::unreachable, reason = "a single item arrival is an item")]
        let Ok((_, item, _)) = self.intake_one(arrival).into_item() else {
            unreachable!();
        };
        c.side().taken.push_back(c, item);
        true
    }

    /// Take the next arrival, parking the pool unit until one is published.
    /// Must run on the bound pool unit.
    pub fn wait(&mut self) -> LedgerTake {
        loop {
            if let Some(t) = self.take() {
                return t;
            }
            if !self.port.spin_before_park(None) && self.port.arm() {
                crate::unit::park_receiver();
            }
        }
    }

    #[expect(clippy::expect_used, reason = "language units have limits")]
    pub(super) fn funding(&self) -> &Funding {
        self.retained()
            .and_then(|r| r.funding.as_ref())
            .expect("a language unit admits through its program's limits")
    }

    /// Admit `n` bytes into the current scope. A refusal raises no capacity
    /// event: the caller reports it.
    pub(super) fn admit(&self, n: u64) -> Result<Account, Cap> {
        // SAFETY: the account follows the charge. Zero-byte refunds never read it.
        unsafe { self.funding().unit_charge(n) }
            .map(Account::limit)
            .map_err(|avail| Cap { req: n, avail })
    }

    // -- local operations -------------------------------------------------

    pub fn alloc_block(&mut self, size: u64) -> Result<Value, Cap> {
        let r = self.admit(size)?;
        Ok(Value::plain(Charges::One(Charge { size, payer: r })))
    }

    /// Drop a value. A resource's finalizer charges its grant: each charge
    /// it makes is a part of the grant's charge, and the unused part goes
    /// back when it ends. A failing finalizer returns the cause chain, a
    /// passing one its survivors.
    #[expect(clippy::expect_used, reason = "finalizers stay within their grant")]
    pub fn drop_value(&mut self, v: Value) -> Option<Value> {
        let ValueExtra {
            charges,
            shared,
            res,
            ..
        } = v.data.into_parts();
        for s in shared {
            self.drop_shared(s);
        }
        let Some((res, fin)) = res.and_then(|r| r.fin.clone().map(|f| (r, f))) else {
            for c in charges.iter() {
                repay(c.payer, c.size);
            }
            return None;
        };
        let cell = charges[res.cell];
        let grant = res.grant.map(|g| charges[g]);
        let mut unused = res.grant_size;
        let mut in_grant = |n: u64| -> Charge {
            let g = grant.expect("a finalizer charge without a grant");
            unused = unused.checked_sub(n).expect("a finalizer over its grant");
            Charge {
                size: n,
                payer: g.payer,
            }
        };
        let mut survivors = Charges::Empty;
        if fin.spawn_shared > 0 {
            let c = in_grant(fin.spawn_shared);
            let s = self.new_node(c, Charges::Empty, Vec::new());
            if fin.share_out {
                self.retention().fin_made.push(Some(s));
            } else {
                self.retention().fin_made.push(None);
                self.drop_shared(s);
            }
        }
        if fin.run_lifetime > 0 {
            let c = in_grant(fin.run_lifetime);
            self.retention().run_lifetime.push(c);
        }
        if fin.keep_survivor > 0 {
            survivors.push(in_grant(fin.keep_survivor));
        }
        let msg = (fin.fails && fin.fail_msg > 0).then(|| in_grant(fin.fail_msg));
        if let Some(g) = grant {
            repay(g.payer, unused);
        }
        for (i, c) in charges.iter().enumerate() {
            if i != res.cell && Some(i) != res.grant {
                repay(c.payer, c.size);
            }
        }
        if fin.fails {
            let mut cs = Charges::One(cell);
            cs.extend(msg);
            cs.extend(survivors.iter().copied());
            Some(Value::plain(cs))
        } else {
            repay(cell.payer, cell.size);
            (!survivors.is_empty()).then(|| Value::plain(survivors))
        }
    }

    // -- helpers --------------------------------------------------------------

    /// Spawn an owned helper whose bytes the program's limits account for
    /// (units_lang): its handle index and its unit.
    pub fn spawn_unit(&mut self, port: PortRef) -> (usize, Box<UnitCtx>) {
        self.new_helper(None, port)
    }

    pub(super) fn new_helper(
        &mut self,
        charges: Option<[Charge; 2]>,
        port: PortRef,
    ) -> (usize, Box<UnitCtx>) {
        let helpers = &mut self.retention().helpers;
        let k = helpers.len();
        helpers.push(Some(Handle {
            charges,
            state: HState::Running,
        }));
        (k, Box::new(self.child_for_join(k, port)))
    }

    /// Create a helper whose parent already owns a stable join slot.
    pub fn child_for_join(&mut self, k: usize, port: PortRef) -> UnitCtx {
        #[cfg(feature = "unit-check")]
        let label = {
            let spawn = self.next_spawn;
            self.next_spawn += 1;
            format!("{}.H{spawn}", self.label)
        };
        #[cfg(not(feature = "unit-check"))]
        let label = String::new();
        port.set_parent(self.port.clone());
        let mut h = UnitCtx::blank(label, port);
        h.join = k;
        h.helper = true;
        h
    }

    /// End a helper: a model helper's unused primary cell goes back to the
    /// cell reservation (or joins the returned cause chain), and the whole
    /// helper travels to its owner as one arrival. Publishing its end hands
    /// the context to the owner, so this is the helper's last touch of it;
    /// the pointer returned may be read only by a caller that knows the end
    /// has not been taken (the single-threaded ledger law).
    pub fn end_helper(
        #[allow(unused_mut)] mut self,
        ret: Option<Value>,
        #[allow(unused)] with_cell: bool,
    ) -> NonNull<UnitCtx> {
        assert!(self.helper, "only a helper ends this way");
        #[cfg(feature = "unit-check")]
        let ret = self.settle_cell(ret, with_cell);
        self.publish_end(HelperResult::Ledger(ret))
    }

    #[cfg(feature = "unit-check")]
    fn settle_cell(&mut self, ret: Option<Value>, with_cell: bool) -> Option<Value> {
        let cell = self.cell.take();
        match cell {
            Some(cell) if with_cell => Some(match ret {
                Some(mut v) => {
                    v.push_charge(cell);
                    v
                }
                None => Value::plain(Charges::One(cell)),
            }),
            Some(cell) => {
                repay(cell.payer, cell.size);
                ret
            }
            None => ret,
        }
    }

    /// Publish a completed language result and its ledger forwarding state
    /// together. A discarded arrival drops both without touching its parent.
    /// # Safety
    /// The parent pins the join designated at spawn until this result is taken.
    pub unsafe fn end_join(self, result: Box<dyn JoinResult>) -> NonNull<UnitCtx> {
        self.publish_end(HelperResult::Join(result))
    }

    fn publish_end(self, result: HelperResult) -> NonNull<UnitCtx> {
        let owner = self.port.parent_pin();
        #[cfg(feature = "unit-check")]
        let label = self.label.clone();
        // A publisher that already won the arm retains this generation's wake key.
        self.port.disarm();
        let finished = Box::leak(Box::new(FinishedHelper {
            context: self,
            result,
        }));
        let p = NonNull::from(&mut *finished);
        // SAFETY: the end owns the context through its take or discard.
        let context = unsafe { NonNull::new_unchecked(&raw mut (*p.as_ptr()).context) };
        let a = named!(
            owner,
            ArrivalRef::boxed(Body::HelperEnd(HelperEnd(p))),
            format!("helper:{label}"),
            format!("helper_end:{label}")
        );
        owner.publish(a);
        context
    }

    /// The end take: release the task's 256 bytes, hand over a model
    /// helper's cell reservation and root to the scope that paid for them,
    /// then forward the credits and notices it had, in the order they
    /// reached it, then those still in its port.
    #[expect(clippy::unwrap_used, reason = "a retained unit holds this live join")]
    pub(super) fn end_take(&mut self, e: HelperEnd) {
        let p = e.0;
        std::mem::forget(e);
        // SAFETY: made by Box::into_raw in `end_helper`; this take owns it.
        let FinishedHelper {
            context: mut h,
            result,
        } = *unsafe { Box::from_raw(p.as_ptr()) };
        let join = h.join;
        if matches!(result, HelperResult::Ledger(_)) {
            let hd = self.retained_mut().unwrap().helpers[join].as_ref().unwrap();
            assert!(
                matches!(hd.state, HState::Running),
                "a helper end taken twice"
            );
            if let Some([fixed, _]) = hd.charges {
                repay(fixed.payer, fixed.size);
            }
        }
        // An ended reservation joins its parent: unused bytes go back now,
        // and its charges are paid there from now on. The union may move
        // the owner's own record, so its handle is brought up to date.
        #[cfg(feature = "unit-check")]
        if let Some(cell) = h.cell_res.take() {
            // SAFETY: this owner is closing its live reservation.
            unsafe { cell.end() };
        }
        if let Some(root) = h.retained_mut().and_then(|r| r.funding.take()) {
            // SAFETY: this owner is closing its live reservation.
            unsafe { root.end() };
        }
        if let Some(f) = self.retained().and_then(|r| r.funding.as_ref()) {
            f.normalize();
        }
        if let Some(retained) = h.retained_mut() {
            self.retention().rooms.append(&mut retained.rooms);
        }
        // Publication changes the helper's existing parent pin into its
        // forwarding destination. The port keeps it through the last reader.
        debug_assert_eq!(
            h.port.fwd.load(Ordering::Acquire).cast_const(),
            ptr::from_ref(&*self.port)
        );
        let mut rest = VecDeque::new();
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        if let Some(held) = h.held.take() {
            rest.extend(held);
        }
        h.port.close_with(FORWARD, &mut rest);
        h.helper = false;
        for a in h
            .rare
            .as_mut()
            .map(|rare| rare.reached.drain())
            .into_iter()
            .flatten()
        {
            #[cfg(feature = "unit-check")]
            let mut a = a;
            if a.body.forwarded() {
                #[cfg(feature = "unit-check")]
                if let Some(n) = a.names.as_mut() {
                    n.src = format!("fwd:{}", h.label);
                }
                self.layer(a);
            }
        }
        for a in rest {
            if a.body.forwarded() {
                self.layer(a);
            }
        }
        if let Some(retained) = h.retained_mut() {
            self.retention()
                .run_lifetime
                .append(&mut retained.run_lifetime);
        }
        match result {
            HelperResult::Ledger(value) => {
                self.retained_mut().unwrap().helpers[join]
                    .as_mut()
                    .unwrap()
                    .state = HState::Ended(value)
            }
            // SAFETY: end_join transfers this result with its live parent join.
            HelperResult::Join(result) => unsafe { result.deliver(join) },
        }
    }

    /// Join (`drop_result` false) or abandon a helper whose end was taken:
    /// releases its result slot and returns or drops the result.
    pub fn consume_helper(&mut self, k: usize, drop_result: bool) -> Option<Value> {
        #[expect(clippy::unwrap_used, reason = "a helper is consumed once, after end")]
        let hd = self.retained_mut().unwrap().helpers[k].as_mut().unwrap();
        #[expect(clippy::panic, reason = "a helper is consumed once, after end")]
        let HState::Ended(ret) = std::mem::replace(&mut hd.state, HState::Consumed) else {
            panic!("a helper consumed before its end was taken, or twice");
        };
        if let Some([_, result]) = hd.charges {
            repay(result.payer, result.size);
        }
        match ret {
            Some(v) if drop_result => {
                self.drop_value(v);
                None
            }
            r => r,
        }
    }

    // -- shared nodes and boards ----------------------------------------------

    pub(super) fn new_node(
        &mut self,
        charge: Charge,
        payload: Charges,
        nested: Vec<Shared>,
    ) -> Shared {
        #[cfg(feature = "unit-check")]
        let label = {
            let s = self.next_shared;
            self.next_shared += 1;
            format!("{}.S{s}", self.label)
        };
        let n = Box::new(Node {
            count: AtomicU64::new(1),
            charge,
            payload: UnsafeCell::new((payload, nested)),
            home: self.port.clone(),
            #[cfg(feature = "unit-check")]
            label,
        });
        Shared(NonNull::from(Box::leak(n)))
    }

    /// Release one share. The last release releases the nested nodes, then
    /// sends one credits arrival home, even when home is this unit.
    pub fn drop_shared(&mut self, s: Shared) {
        let p = s.0;
        // SAFETY: the share keeps the node alive until this count drops.
        if unsafe { p.as_ref() }.count.fetch_sub(1, Ordering::AcqRel) != 1 {
            return;
        }
        // SAFETY: the last share owns the node.
        let n = unsafe { Box::from_raw(p.as_ptr()) };
        let (payload, nested) = n.payload.into_inner();
        for s in nested {
            self.drop_shared(s);
        }
        let mut cs = Vec::with_capacity(1 + payload.len());
        cs.push(Credit {
            amount: n.charge.size,
            to: n.charge.payer,
        });
        cs.extend(payload.iter().map(|c| Credit {
            amount: c.size,
            to: c.payer,
        }));
        #[cfg(feature = "unit-check")]
        let label = n.label.clone();
        let a = named!(
            n.home,
            ArrivalRef::boxed(Body::Credits(cs)),
            format!("shared:{label}"),
            format!("credits:{label}")
        );
        n.home.publish(a);
    }

    // -- arrivals -------------------------------------------------------------

    /// Where an arrival goes once it has reached this unit.
    pub(super) fn layer(&mut self, a: ArrivalRef) {
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        if let Some(h) = self.held.as_mut() {
            h.push_back(a);
            return;
        }
        self.rare().reached.push_back(a);
    }

    /// Move everything published to the port into the unit. Items are
    /// numbered here, and a seal answer is made once the items accepted
    /// before the seal have all come in.
    pub(super) fn intake_remaining(&mut self, arrivals: impl Iterator<Item = ArrivalRef>) {
        for a in arrivals {
            let a = self.intake_one(a);
            self.layer(a);
        }
    }

    pub(super) fn intake_one(&mut self, #[allow(unused_mut)] mut a: ArrivalRef) -> ArrivalRef {
        if let Body::Item(c, _) = a.body {
            // SAFETY: an item's connection is held by its owner, this unit.
            let c = unsafe { &*c };
            let side = c.side();
            let seal_answer = side.intake();
            #[cfg(feature = "unit-check")]
            let seq = {
                let seq = side.intaken;
                side.intaken += 1;
                seq
            };
            #[cfg(feature = "unit-check")]
            if let Some(n) = a.names.as_mut() {
                n.ident = format!("item:{}#{seq}", c.label);
            }
            if seal_answer {
                self.seal_answer(c);
            }
        }
        a
    }

    /// Take the next arrival that has reached the unit and apply it. Inlined
    /// into the language pump, its hot caller; `release_take` is cold.
    #[inline(always)]
    pub fn take(&mut self) -> Option<LedgerTake> {
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        let hooked = self.held.is_some();
        #[cfg(not(any(feature = "unit-check", feature = "testing", feature = "record")))]
        let hooked = false;
        let reached = if self.rare.is_some() {
            self.pop_reached()
        } else {
            None
        };
        let arrival = match reached {
            Some(a) => a,
            None if hooked => return None,
            None => {
                let mut arrivals = self.port.drain();
                let first = self.intake_one(arrivals.next()?);
                // Intake accounted for the whole batch before the first take
                // in the queue path. Keep that order when taking directly.
                self.intake_remaining(arrivals);
                first
            }
        };
        match arrival.into_item() {
            Ok((c, item, info)) => {
                // SAFETY: as in `intake_one`.
                let core = unsafe { &*c };
                core.side().taken.push_back(core, item);
                Some((Took::Item, c.addr(), info))
            }
            Err(notice) => Some(self.take_notice(notice)),
        }
    }

    #[cold]
    pub(super) fn take_notice(&mut self, notice: ArrivalRef) -> LedgerTake {
        #[allow(unused_mut)]
        let (mut info, body) = notice.into_notice();
        let (t, ident) = match body {
            Body::Credits(cs) => {
                for c in cs {
                    repay(c.to, c.amount);
                }
                (Took::Credits, 0)
            }
            Body::SharedRelease(node) => (Took::SharedRelease, node),
            Body::LastRelease(retained, conn) => {
                conn.retire(retained);
                let id = Arc::as_ptr(&conn).addr();
                #[cfg(feature = "record")]
                {
                    info.connection = Some(conn);
                }
                (Took::LastRelease, id)
            }
            Body::HelperEnd(e) => {
                // SAFETY: the end arrival owns the ended helper's context.
                let ident = unsafe { e.0.as_ref() }.context.join;
                self.end_take(e);
                (Took::HelperEnd, ident)
            }
            Body::Settlement(id, Settle::Accepted(cs)) => {
                for c in cs {
                    repay(c.to, c.amount);
                }
                (Took::Accepted(id), id as usize)
            }
            Body::Settlement(id, Settle::Closed(v)) => {
                self.retention().settled.push((id, v));
                (Took::Closed(id), id as usize)
            }
            Body::Settlement(id, Settle::Withdrawn(v)) => {
                self.drop_value(v);
                (Took::Withdrawn(id), id as usize)
            }
            #[expect(clippy::unreachable, reason = "items are taken through take_item")]
            Body::Item(..) => unreachable!(),
            Body::Close(c) => {
                c.side().closed = true;
                let id = Arc::as_ptr(&c).addr();
                #[cfg(feature = "record")]
                {
                    info.connection = Some(c);
                }
                (Took::Close, id)
            }
            Body::SealAnswer(c) => {
                // SAFETY: as in `intake_one`.
                unsafe { &*c }.side().seal_taken = true;
                (Took::SealAnswer, c.addr())
            }
            Body::Cancel => (Took::Cancel, 0),
        };
        (t, ident, info)
    }

    /// An owner's own release is a take for its own retirement: take, in
    /// port order, everything up to and including the retirement notice of
    /// `conn` just published to this unit. The takes are returned in order
    /// for the caller to act on, as if it had taken them itself. A notice
    /// never jumps the queue; a peer's release waits for the next take.
    #[cold]
    pub(crate) fn release_take(&mut self, conn: usize) -> Vec<LedgerTake> {
        #[cfg(feature = "record")]
        if self.parking {
            // Its notice is taken at its recorded `TAKE`, at this take point.
            self.hold_published();
            self.released_own = true;
            return Vec::new();
        }
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        self.reach_notice(conn);
        let mut took = Vec::new();
        while let Some(arrival) = self.take() {
            let done = arrival.0 == Took::LastRelease && arrival.1 == conn;
            took.push(arrival);
            if done {
                break;
            }
        }
        took
    }

    /// The value of a waiting send settled `Closed`, back to its sender.
    pub fn closed_value(&mut self, id: u32) -> Option<Value> {
        let settled = &mut self.retained_mut()?.settled;
        let i = settled.iter().position(|(s, _)| *s == id)?;
        Some(settled.swap_remove(i).1)
    }

    /// End the run root: it retires with its run-lifetime storage, and
    /// every later arrival to it is dropped.
    pub fn end_root(&mut self) {
        #[cfg(feature = "unit-check")]
        self.books.retain(|(_, b)| !matches!(b, Book::Root(_)));
        if let Some(retained) = self.retained_mut() {
            retained.run_lifetime.clear();
        }
        self.discard_arrivals();
    }

    pub(super) fn discard_arrivals(&mut self) {
        if !matches!(self.port.head.load(Ordering::Acquire), DEAD | FORWARD) {
            self.port.close_with(DEAD, &mut VecDeque::new());
        }
        if std::mem::take(&mut self.helper) {
            // The end take never published FORWARD. No foreign publisher
            // can have borrowed this target, and the context is retiring.
            self.port.release_parent();
        }
        if let Some(rare) = self.rare.as_mut() {
            drop(rare.reached.drain());
        }
        #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
        {
            self.held = None;
        }
    }

    /// Every live, named balance: `name=used/limit`. A scope's use is its
    /// record's capacity less what it has available; a room's is the byte
    /// field of its connection word.
    #[cfg(feature = "unit-check")]
    pub fn snapshot(&self, out: &mut Vec<String>) {
        for (name, b) in &self.books {
            let (used, limit) = match b {
                Book::Root(p) | Book::Bound(p) | Book::Scope(p) => p.usage(),
                Book::Room(c) => (c.room_used(), c.room_limit()),
            };
            out.push(format!("{name}={used}/{limit}"));
        }
    }

    /// A model connection's room is a named balance until its clean.
    #[cfg(feature = "unit-check")]
    pub(super) fn book_room(&mut self, c: &Arc<ConnCore>) {
        self.books
            .push((format!("{}/room", c.label), Book::Room(c.clone())));
    }

    #[cfg(feature = "unit-check")]
    pub(super) fn close_room(&mut self, c: &ConnCore) {
        self.books
            .retain(|(_, b)| !matches!(b, Book::Room(r) if ptr::eq(&**r, c)));
    }
}

impl Drop for UnitCtx {
    fn drop(&mut self) {
        let _member = self.retire_scheduler();
        self.discard_arrivals();
    }
}
