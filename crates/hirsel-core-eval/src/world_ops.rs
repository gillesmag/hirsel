use super::*;

impl Sched {
    pub(super) fn take_wakes(&mut self, now: u64) {
        for k in std::mem::take(&mut self.cancels) {
            let r = &mut self.tasks[k];
            if r.state == State::Provider && r.cancel && r.cancellable {
                r.cancelled = true;
                r.state = State::Ready;
                self.timers.retain(|&(_, j)| j != k);
                self.ready.push_back(k);
            }
        }
        let expired = self.timers.partition_point(|&(d, _)| d <= now);
        let due: Vec<_> = self.timers.drain(..expired).collect();
        for (_, k) in due {
            if matches!(self.tasks[k].state, State::Waiting(_)) {
                self.wake_waiting(k);
            } else {
                self.tasks[k].state = State::Ready;
                self.ready.push_back(k);
            }
        }
    }

    pub(super) fn wake_waiting(&mut self, k: usize) {
        let State::Waiting(condition) = self.tasks[k].state else {
            unreachable!("task is parked");
        };
        let waiters = self.waiting.get_mut(&condition).unwrap();
        waiters.retain(|&j| j != k);
        if waiters.is_empty() {
            self.waiting.remove(&condition);
        }
        self.timers.retain(|&(_, j)| j != k);
        self.tasks[k].state = State::Ready;
        self.ready.push_back(k);
    }
}

impl Condition {
    pub(super) fn is_receive(self) -> bool {
        matches!(self, Self::Receive(_) | Self::ConnReceive(_))
    }
}

impl Task {
    pub(super) fn byte_grant(&self, current: bool) -> [u64; 2] {
        let nested = current && self.limits.len() > 1;
        let kind = if nested { 2 } else { u64::from(self.k != 0) };
        let grant = if current {
            self.limits.last().unwrap()
        } else {
            &self.limits[0]
        };
        [
            kind,
            if current {
                grant.cap()
            } else {
                grant.0.initial
            },
        ]
    }
}

impl Machine<'_> {
    pub(super) fn park_receive(&mut self, t: &Task, condition: Condition, until: Option<Due>) {
        let host = match until {
            Some(Due::Host(at)) => Some(at),
            Some(Due::Cell(c, at)) => {
                self.cell_timer(c, at, t.k);
                None
            }
            None => None,
        };
        self.host.sched.tasks[t.k].cancellable = t.shield == 0 && t.obligations.len() == 1;
        self.park(Some(Wait::Task(condition, host)));
        if let Some(Due::Cell(c, _)) = until {
            self.remove_cell_timer(c, t.k);
        }
    }

    pub(super) fn park_task(&mut self, t: &Task, condition: Condition) {
        self.host.sched.tasks[t.k].cancellable = t.shield == 0 && t.obligations.len() == 1;
        self.park(Some(Wait::Task(condition, None)));
    }

    pub(super) fn wake(&mut self, condition: Condition) {
        if let Some(waiters) = self.host.sched.waiting.remove(&condition) {
            for k in waiters {
                if condition.is_receive() {
                    self.host.sched.timers.retain(|&(_, j)| j != k);
                }
                self.host.sched.tasks[k].state = State::Ready;
                self.host.sched.ready.push_back(k);
            }
        }
    }

    pub(super) fn rt_world(&mut self, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        let cur = t.limits.last().unwrap();
        Ok(match op {
            RtOp::Spawn { x, r } | RtOp::SpawnUnit { x, r } | RtOp::SpawnUnitOn { x, r } => {
                self.deny_describe_capability();
                let unit = matches!(op, RtOp::SpawnUnit { .. } | RtOp::SpawnUnitOn { .. });
                let cores_idx =
                    matches!(op, RtOp::SpawnUnitOn { .. }).then(|| (a[4] - CORES_BASE) as usize);
                if let Some(ci) = cores_idx
                    && self.host.world.cores[ci].available < 1
                {
                    return Ok(vec![0, 1, 0]);
                }
                let x = TypeRef(x.0);
                let r = TypeRef(r.0);
                let n = a[0];
                let charge = charge::task(self.logical(r), n).unwrap_or(u64::MAX);
                if let Err(room) = self.admit(cur, charge) {
                    return Ok(if unit {
                        vec![0, charge, room]
                    } else {
                        vec![0, room]
                    });
                }
                let owners = if unit {
                    self.cross_owners(x)
                } else {
                    Vec::new()
                };
                let moved = self.cross_charge(a[1], &owners);
                if unit && moved > n {
                    self.refund(cur.clone(), charge);
                    return Ok(vec![0, moved, n]);
                }
                if let Some(ci) = cores_idx {
                    self.host.world.cores[ci].available -= 1;
                }
                let lim = Limit::new(n, (!unit).then(|| cur.clone()), self.host.sched.tasks.len());
                let xb = self.block(self.held(x), None, 0, None);
                if unit {
                    self.check_cross_sockets(a[1], &owners);
                    let item = self.cross_take(a[1], x, &owners);
                    lim.add(moved);
                    self.cross_put(xb, &item, &owners, &lim);
                } else {
                    let bytes = self.get(a[1], self.held(x) as usize).to_vec();
                    self.put(xb, &bytes);
                }
                let rb = self.block(self.held(r), None, 0, None);
                let (step_bounds, steps) = if unit {
                    self.grant_steps(t)
                } else {
                    (self.share_steps(t), None)
                };
                let mut child = Task {
                    frame_bytes: 0,
                    stack_released: false,
                    step_bounds,
                    slice_steps: 0,
                    limits: vec![lim.clone()],
                    chain: Vec::new(),
                    cells: Vec::new(),
                    obligations: vec![Some(Cell {
                        limit: cur.clone(),
                        amount: charge::CAUSE_CELL,
                        resource: false,
                    })],
                    reserved: Vec::new(),
                    at: Vec::new(),
                    k: 0,
                    shield: 0,
                };
                let f = FuncId((a[2] - FN_BASE) as u32);
                let xc = self.m.types[x.index()].carried;
                let rc = self.m.types[r.index()].carried;
                let mut args = Vec::with_capacity(3);
                if matches!(rc, Carried::Address | Carried::Value(Ty::Vector(_))) {
                    args.push(rb)
                }
                args.push(0);
                match xc {
                    Carried::Address | Carried::Value(Ty::Vector(_)) => args.push(xb),
                    Carried::Value(t) => args.push(self.load(xb, bytes_of(t))),
                    Carried::Nothing => {}
                }
                let i = self.host.children.len();
                self.host.children.push(Child {
                    status: 0,
                    result: rb,
                    r,
                    charge,
                    n,
                    limit: Some(cur.clone()),
                    own: lim,
                    joined: false,
                    unit_owner: unit.then(|| self.host.sched.tasks[t.k].unit),
                    end_taken: false,
                    crossed_result: None,
                    unit_limit: None,
                    end_kept: 0,
                    cells: Vec::new(),
                    chain: Vec::new(),
                    primary: None,
                    steps,
                    cores_loan: cores_idx,
                });
                child.k = i + 1;
                let id = self.next_id();
                self.host.sched.tasks.push(Rec {
                    id,
                    state: State::Ready,
                    cancel: false,
                    polls: POLLS_PER_TURN,
                    cancellable: false,
                    cancelled: false,
                    start: Some((child, f, args)),
                    refunds: Vec::new(),
                    unit: if unit {
                        i + 1
                    } else {
                        self.host.sched.tasks[t.k].unit
                    },
                    notices: VecDeque::new(),
                });
                self.host.links.push(None);
                self.host.sched.ready.push_back(i + 1);
                self.event(SPAWN, id, n);
                if unit {
                    vec![TASK_BASE + i as u64, 0, 0]
                } else {
                    vec![TASK_BASE + i as u64, 0]
                }
            }
            RtOp::CoresAvailable => self.rt_cores_available(a[0]),
            RtOp::CoresSplit => self.rt_cores_split(cur, a[0], a[1] as u32),
            RtOp::Join { r } => {
                let i = self.child(a[0]);
                let id = self.host.sched.tasks[i + 1].id;
                loop {
                    self.check_cancel(t)?;
                    if self.child_end_taken(i) {
                        break;
                    }
                    self.park_task(t, Condition::Join(i));
                }
                self.joined(i, r, a[1])?
            }
            RtOp::TryJoin { r } => {
                let i = self.child(a[0]);
                if !self.child_end_taken(i) {
                    let id = self.host.sched.tasks[i + 1].id;
                    self.event(JOIN, id, JOIN_RUNNING);
                    return Ok(vec![JOIN_RUNNING, 0]);
                }
                self.joined(i, r, a[1])?
            }
            RtOp::Cancel => {
                let i = self.child(a[0]);
                self.cancel(i);
                vec![]
            }
            RtOp::Widen => {
                let (i, n) = (self.child(a[0]), a[1]);
                self.widen(cur, i, n)
            }
            RtOp::GiveBack => self.give_back(&t.limits[0], a[0]),
            RtOp::CheckCancel => {
                self.check_cancel(t)?;
                self.event(CHECK_CANCEL, 0, 0);
                vec![]
            }
            RtOp::ArgsLen => vec![self.host.world.args.len() as u64],
            RtOp::ArgsGet => vec![
                self.host
                    .world
                    .args
                    .get(a[1] as usize)
                    .copied()
                    .unwrap_or(0),
            ],
            RtOp::LaunchWord => vec![self.host.world.launch.as_ref().unwrap().word(a[0], a[1])],
            RtOp::InstalledBindings { output } => {
                self.take_installed(t, output, a[0], a[1])?;
                vec![]
            }
            RtOp::AdoptBindings { .. } => {
                self.adopt_bindings(t, a[0], a[1], a[2])?;
                vec![]
            }
            RtOp::ReleaseBindings => {
                self.release_bindings(a[0]);
                vec![]
            }
            op if op.binding_operation().is_some() => {
                self.invoke_installed(
                    t,
                    op.binding_operation().unwrap(),
                    a[1],
                    a[2],
                    a[0],
                    &a[3..],
                )?;
                vec![]
            }
            RtOp::SeatRight if a[1] == hirsel_core_ids::launch::PLACES_ENABLED_RIGHT => {
                let launch = self.host.world.launch.as_ref();
                vec![u64::from(
                    launch.is_some_and(hirsel_core_ids::launch::Metadata::has_places),
                )]
            }
            RtOp::IngressRight | RtOp::SeatRight => vec![0],
            RtOp::FrontSession => vec![std::mem::take(&mut self.host.world.startup.front)],
            RtOp::LifecycleSession => vec![std::mem::take(&mut self.host.world.startup.control)],
            RtOp::StartupScratch => vec![std::mem::take(&mut self.host.world.startup.scratch)],
            RtOp::SecretShare => vec![self.secret_share(a[0])],
            RtOp::DescribeEmit => {
                if self.host.world.launch.as_ref().unwrap().is_describe() {
                    let (bytes, _, _, _) = self.carrier(a[0]);
                    self.host.world.stdout.extend_from_slice(&bytes);
                    vec![1]
                } else {
                    vec![0]
                }
            }
            RtOp::PrepareFields { .. }
            | RtOp::ClassInstallFields { .. }
            | RtOp::ClassInstallReply => {
                return Err(Stop::Cause("no class Install Execution"));
            }
            RtOp::ServingFields { .. } => {
                let (data, len) = std::mem::take(&mut self.host.world.startup.fields);
                self.store(a[0], 8, data);
                self.store(a[0] + 8, 8, len);
                self.store(a[0] + 16, 8, 0);
                vec![]
            }
            RtOp::LaunchTarget { .. } => {
                let (data, len) = self.host.world.launch_target;
                self.store(a[0], 8, data);
                self.store(a[0] + 8, 8, len);
                self.store(a[0] + 16, 8, 0);
                vec![]
            }
            RtOp::Host(op) => self.host(t, op, a)?,
            RtOp::Flow(_) => panic!("flow execution uses the native reference"),
            RtOp::ChannelNew { item } => {
                let item = TypeRef(item.0);
                if a[0] == 0 {
                    return Err(Stop::Cause("Bounds"));
                }
                let charge = charge::channel(a[0], self.logical(item)).unwrap_or(u64::MAX);
                match self.admit(cur, charge) {
                    Err(room) => vec![0, 0, room],
                    Ok(()) => {
                        let id = self.next_id();
                        self.event(SENDERS, id, 1);
                        self.host.chans.push(Chan {
                            id,
                            item,
                            cap: a[0],
                            queue: VecDeque::new(),
                            senders: 1,
                            receiver: End::Open,
                            charge,
                            limit: Some(cur.clone()),
                        });
                        let s = CHAN_BASE + 2 * (self.host.chans.len() as u64 - 1);
                        vec![s, s + 1, 0]
                    }
                }
            }
            RtOp::ConnNew { item } => self.conn_new(&cur.clone(), item, a[0], a[1])?,
            RtOp::ConnClient => self.conn_client(a[0]),
            RtOp::ConnSend { .. } | RtOp::ConnTrySend { .. } => {
                let wait = matches!(op, RtOp::ConnSend { .. });
                self.conn_send(t, wait, a[0], a[1])?
            }
            RtOp::ConnReceive { .. }
            | RtOp::ConnTryReceive { .. }
            | RtOp::ConnReceiveUntil { .. } => {
                let wait = !matches!(op, RtOp::ConnTryReceive { .. });
                let until = matches!(op, RtOp::ConnReceiveUntil { .. })
                    .then(|| self.until(a, 2))
                    .flatten();
                let cur = cur.clone();
                self.conn_receive(t, &cur, wait, a[0], a[1], until)?
            }
            RtOp::ChannelDepth => {
                let c = &self.host.chans[((a[0] - CHAN_BASE) / 2) as usize];
                vec![c.queue.len() as u64]
            }
            RtOp::ChannelSender => {
                let c = &mut self.host.chans[((a[0] - CHAN_BASE) / 2) as usize];
                c.senders += 1;
                let (id, senders) = (c.id, c.senders);
                self.event(SENDERS, id, senders);
                vec![a[0]]
            }
            RtOp::Send { item } => {
                let i = ((a[0] - CHAN_BASE) / 2) as usize;
                loop {
                    self.check_cancel(t)?;
                    match self.publish(i, a[1], item) {
                        0 => break vec![1],
                        2 => {
                            self.event(
                                PUBLISH,
                                self.chan_id(i),
                                hirsel_core_layout::event::CHANNEL_CLOSED,
                            );
                            break vec![0];
                        }
                        _ => self.park_task(t, Condition::Send(i)),
                    }
                }
            }
            RtOp::TrySend { item } => {
                let i = ((a[0] - CHAN_BASE) / 2) as usize;
                let status = self.publish(i, a[1], item);
                let source = self.site(t);
                let event = self.host.sched.events.as_ref().map(Vec::len);
                self.event(TRY_SEND, self.chan_id(i), status);
                if let (Some(event), Some(events)) = (event, &mut self.host.sched.events) {
                    events[event].source = source;
                }
                vec![status]
            }
            RtOp::Receive { .. } => {
                let i = ((a[0] - CHAN_BASE) / 2) as usize;
                loop {
                    self.check_cancel(t)?;
                    if self.take(i, a[1]) {
                        break vec![1];
                    }
                    if self.host.chans[i].senders == 0 {
                        self.event(
                            RECEIVE,
                            self.chan_id(i),
                            hirsel_core_layout::event::CHANNEL_CLOSED,
                        );
                        break vec![0];
                    }
                    self.park_task(t, Condition::Receive(i));
                }
            }
            RtOp::ReceiveUntil { .. } => {
                use hirsel_core_layout::event::{CHANNEL_CLOSED, CHANNEL_EMPTY, CHANNEL_PARKED};
                let i = ((a[0] - CHAN_BASE) / 2) as usize;
                let until = self.until(a, 2);
                loop {
                    self.check_cancel(t)?;
                    if self.take(i, a[1]) {
                        break vec![0];
                    }
                    if self.host.chans[i].senders == 0 {
                        self.event(RECEIVE, self.chan_id(i), CHANNEL_CLOSED);
                        break vec![2];
                    }
                    if until.is_some_and(|due| self.passed(due)) {
                        self.event(RECEIVE, self.chan_id(i), CHANNEL_EMPTY);
                        break vec![1];
                    }
                    if until.is_some() {
                        self.event(RECEIVE, self.chan_id(i), CHANNEL_PARKED);
                    }
                    self.park_receive(t, Condition::Receive(i), until);
                }
            }
            RtOp::LatestNew { item } => match self.admit(cur, charge::LATEST_ROOT) {
                Err(room) => vec![0, room],
                Ok(()) => {
                    let id = self.next_id();
                    self.event(SENDERS, id, 1);
                    self.host.latests.push(Latest {
                        id,
                        item: TypeRef(item.0),
                        root: a[0],
                        handles: 1,
                        limit: Some(cur.clone()),
                    });
                    vec![LATEST_BASE + self.host.latests.len() as u64 - 1, 0]
                }
            },
            RtOp::LatestHandle => {
                let l = &mut self.host.latests[(a[0] - LATEST_BASE) as usize];
                l.handles += 1;
                let (id, handles) = (l.id, l.handles);
                self.event(SENDERS, id, handles);
                vec![a[0]]
            }
            RtOp::LatestPublish { .. } => {
                let l = &mut self.host.latests[(a[0] - LATEST_BASE) as usize];
                let (id, item, old) = (l.id, l.item, std::mem::replace(&mut l.root, a[1]));
                self.event(LATEST_PUBLISH, id, 0);
                self.release_latest_holder(t, old, item);
                vec![]
            }
            RtOp::LatestRead { .. } => {
                let l = &self.host.latests[(a[0] - LATEST_BASE) as usize];
                let (id, root) = (l.id, l.root);
                self.event(LATEST_READ, id, 0);
                self.share_counted(root, Counted::Arc);
                vec![root]
            }
            RtOp::PostedNew { item } => match self.admit(cur, charge::POSTED_ROOT) {
                Err(room) => vec![0, 0, room],
                Ok(()) => {
                    let owner = self.host.sched.tasks[self.host.sched.current].unit;
                    self.host.posteds.push(PostedReg {
                        item: TypeRef(item.0),
                        owner,
                        version: 1,
                        current: a[0],
                        handles: 2,
                        limit: Some(cur.clone()),
                    });
                    let h = POSTED_BASE + 2 * (self.host.posteds.len() as u64 - 1);
                    vec![h, h + 1, 0]
                }
            },
            RtOp::PostedReader => {
                let p = &mut self.host.posteds[((a[0] - POSTED_BASE) / 2) as usize];
                p.handles = p.handles.checked_add(1).unwrap_or_else(|| {
                    std::panic::resume_unwind(Box::new(RunStop("PostedHandles")))
                });
                vec![a[0]]
            }
            RtOp::PostedPublish { .. } => {
                let i = ((a[0] - POSTED_BASE) / 2) as usize;
                let p = &mut self.host.posteds[i];
                p.version = p.version.checked_add(1).unwrap_or_else(|| {
                    std::panic::resume_unwind(Box::new(RunStop("PostedVersions")))
                });
                let version = p.version;
                let item = p.item;
                let old = std::mem::replace(&mut p.current, a[1]);
                self.clean(t, cleanup::CleanupWork::release(old, item, true))?;
                vec![version]
            }
            RtOp::PostedRead { .. } => {
                let p = &self.host.posteds[((a[0] - POSTED_BASE) / 2) as usize];
                let (version, node) = (p.version, p.current);
                let count = self.load(node, 8) + 1;
                self.store(node, 8, count);
                vec![version, node]
            }
            RtOp::PostedReadIfNewer { .. } => {
                let p = &self.host.posteds[((a[0] - POSTED_BASE) / 2) as usize];
                if p.version <= a[1] {
                    vec![0, 0]
                } else {
                    let (version, node) = (p.version, p.current);
                    let count = self.load(node, 8) + 1;
                    self.store(node, 8, count);
                    vec![version, node]
                }
            }
            RtOp::TryReceive { .. } => {
                let i = ((a[0] - CHAN_BASE) / 2) as usize;
                let status = if self.take(i, a[1]) {
                    0
                } else if self.host.chans[i].senders == 0 {
                    2
                } else {
                    1
                };
                self.event(TRY_RECEIVE, self.chan_id(i), status);
                vec![status]
            }
            RtOp::CodeBind => vec![a[0] | 1],
            RtOp::CodeShare => vec![a[0]],
            RtOp::CodeIdentity => {
                let d = a[0] & !1;
                let len = if d == 0 { 0 } else { self.load(d + 8, 8) };
                let data = if len == 0 { 0 } else { d + 24 };
                self.store(a[1], 8, data);
                self.store(a[1] + 8, 8, len);
                self.store(a[1] + 16, 8, 0);
                vec![]
            }
            RtOp::CodeRevision => vec![self.code_revision(a[0], a[1])],
            RtOp::ResourceOrigin { .. } | RtOp::ReleaseStaticBytes => vec![],
            RtOp::StaticString => vec![a[0], 0],
            RtOp::DropStaticStrings => vec![],
            RtOp::ShareStaticFrozen => vec![0],
            RtOp::ByteCapacity { .. } => vec![a[0]],
            RtOp::StaticFrozen => vec![a[0], hirsel_core_layout::FROZEN_STATIC_UNCHARGED],
            RtOp::HeldNew { item } => {
                if let Err(room) = self.admit(cur, a[2]) {
                    return Ok(vec![0, room]);
                }
                let size = self.held(TypeRef(item.0));
                let owner = self.block(40 + size, Some(cur.clone()), a[2], None);
                let hash = self.get(a[1], 32).to_vec();
                let payload = self.get(a[0], size as usize).to_vec();
                self.put(owner, &hash);
                self.store(owner + 32, 8, u64::from(item.0));
                self.put(owner + 40, &payload);
                vec![owner, 0]
            }
            RtOp::HeldTake { item } => {
                if self.get(a[0], 32) != self.get(a[1], 32) {
                    vec![0]
                } else {
                    let data = self
                        .get(a[0] + 40, self.held(TypeRef(item.0)) as usize)
                        .to_vec();
                    self.put(a[2], &data);
                    self.free(a[0]);
                    vec![1]
                }
            }
            RtOp::CodeLoad => vec![11],
            RtOp::CodeSlotNew => vec![0],
            RtOp::CodeActivate => vec![3],
            RtOp::CodeDispatchBegin => vec![0],
            RtOp::CodeDispatchEnd => vec![],
            _ => unreachable!("{op:?} is a core engine operation"),
        })
    }

    pub(super) fn drop_world_handle(&mut self, t: &mut Task, at: u64, h: Handle) -> bool {
        match h {
            Handle::Flow => panic!("flow execution uses the native reference"),
            Handle::Socket => {
                self.socket_drop(self.load(at, 8));
                false
            }
            Handle::Media => {
                self.drop_media(self.load(at, 8));
                false
            }
            Handle::Secret => {
                self.secret_drop(self.load(at, 8));
                false
            }
            Handle::HostFile => {
                let h = self.load(at, 8);
                if h & LISTING_HANDLE != 0 {
                    self.host.world.listings[(h & !LISTING_HANDLE) as usize] = None;
                    return false;
                }
                if (secret_hse1::HSE1_BASE..PORT_HANDLE).contains(&h) {
                    let state = self.host.world.hse1.remove(&h).unwrap();
                    let (payer, charge) = state.charge;
                    self.refund(payer, charge);
                    return false;
                }
                if (secret_redact::REDACTOR_BASE..secret_hse1::HSE1_BASE).contains(&h) {
                    let redactor = self.host.world.redactors.remove(&h).unwrap();
                    for (payer, charge) in redactor.charges {
                        self.refund(payer, charge);
                    }
                    return false;
                }
                if (SCRAM_BASE..secret_redact::REDACTOR_BASE).contains(&h) {
                    let (_, payer) = self.host.world.scrams.remove(&h).unwrap();
                    self.refund(payer, 32);
                    return false;
                }
                if (PORT_HANDLE..CALL_BASE).contains(&h) {
                    self.port_release(h);
                    return false;
                }
                if h >= CALL_BASE || (SERVED_BASE..SERVED_BASE + PORT_GRANT).contains(&h) {
                    self.port_drop(h);
                    return false;
                }
                if (CELL_BASE..LISTING_HANDLE).contains(&h) {
                    return false;
                }
                if let Some(trace) = &mut self.trace {
                    trace.push(h);
                }
                if let Some(file) = h
                    .checked_sub(FILE_BASE)
                    .and_then(|i| self.host.world.files.get_mut(i as usize))
                {
                    *file = None;
                }
                false
            }
            Handle::Task => {
                let i = self.child(self.load(at, 8));
                let id = self.host.sched.tasks[i + 1].id;
                t.shield += 1;
                self.cancel(i);
                while !self.child_end_taken(i) {
                    self.park_task(t, Condition::Join(i));
                }
                self.event(JOIN, id, 2);
                let (status, result, r) = {
                    let c = &self.host.children[i];
                    (c.status, c.result, c.r)
                };
                let failed = if let Some(item) = self.host.children[i].crossed_result.take() {
                    self.cross_discard(&item, &self.cross_owners(r));
                    false
                } else {
                    status == 0
                        && self
                            .clean(t, cleanup::CleanupWork::value(result, r))
                            .expect("world cleanup")
                };
                for c in std::mem::take(&mut self.host.children[i].chain) {
                    if c.message[2] != 0 {
                        self.free(c.message[0]);
                    }
                }
                for (l, n) in self.settle_child(i, 0) {
                    self.refund(l, n);
                }
                t.shield -= 1;
                failed
            }
            Handle::Sender => {
                let i = ((self.load(at, 8) - CHAN_BASE) / 2) as usize;
                self.host.chans[i].senders -= 1;
                let (id, senders) = (self.host.chans[i].id, self.host.chans[i].senders);
                self.event(SENDERS, id, senders);
                if senders == 0 {
                    self.event(CLOSE, id, 0);
                    self.wake(Condition::Receive(i));
                }
                self.chan_freed(i);
                false
            }
            Handle::Client => {
                self.client_drop(self.load(at, 8));
                false
            }
            Handle::Inbox => {
                t.shield += 1;
                self.inbox_drop(self.load(at, 8));
                t.shield -= 1;
                false
            }
            Handle::PostedPublisher | Handle::PostedReader => {
                self.posted_drop(t, self.load(at, 8));
                false
            }
            Handle::Cores => {
                self.drop_cores_handle(at);
                false
            }
            Handle::Latest => {
                let i = (self.load(at, 8) - LATEST_BASE) as usize;
                self.host.latests[i].handles -= 1;
                let (id, handles) = (self.host.latests[i].id, self.host.latests[i].handles);
                self.event(SENDERS, id, handles);
                if self.host.latests[i].handles != 0 {
                    return false;
                }
                let latest = &mut self.host.latests[i];
                let (item, root, limit) = (latest.item, latest.root, latest.limit.take().unwrap());
                self.release_latest_holder(t, root, item);
                self.refund(limit, charge::LATEST_ROOT);
                false
            }
            Handle::Receiver => {
                let i = ((self.load(at, 8) - CHAN_BASE) / 2) as usize;
                self.host.chans[i].receiver = End::Cleaning;
                t.shield += 1;
                self.event(CLOSE, self.host.chans[i].id, 1);
                self.wake(Condition::Send(i));
                let mut failed = false;
                while let Some(bytes) = self.host.chans[i].queue.pop_back() {
                    let tmp = self.block(bytes.len() as u64, None, 0, None);
                    self.put(tmp, &bytes);
                    failed |= self
                        .clean(t, cleanup::CleanupWork::value(tmp, self.host.chans[i].item))
                        .expect("world cleanup");
                }
                self.host.chans[i].receiver = End::Gone;
                self.chan_freed(i);
                t.shield -= 1;
                failed
            }
            Handle::Held => {
                let owner = self.load(at, 8);
                let row = TypeRef(self.load(owner + 32, 8) as u32);
                let failed = self
                    .clean(t, cleanup::CleanupWork::value(owner + 40, row))
                    .expect("world cleanup");
                self.free(owner);
                failed
            }
            _ => unreachable!("{h:?} is a core handle"),
        }
    }

    pub(super) fn posted_drop(&mut self, t: &mut Task, handle: u64) {
        let i = ((handle - POSTED_BASE) / 2) as usize;
        self.host.posteds[i].handles -= 1;
        if self.host.posteds[i].handles != 0 {
            return;
        }
        let p = &mut self.host.posteds[i];
        let (item, owner, current, limit) = (p.item, p.owner, p.current, p.limit.take().unwrap());
        let _ = self.clean(t, cleanup::CleanupWork::release(current, item, true));
        self.notify(owner, conn::UnitNotice::Refund(limit, charge::POSTED_ROOT));
        if self.unit_dest(owner) == self.host.sched.tasks[self.host.sched.current].unit {
            self.take_unit_notices();
        }
    }

    pub(super) fn posted_drop_detached(&mut self, handle: u64) {
        let i = ((handle - POSTED_BASE) / 2) as usize;
        self.host.posteds[i].handles -= 1;
        if self.host.posteds[i].handles != 0 {
            return;
        }
        let p = &mut self.host.posteds[i];
        let (owner, current, limit) = (p.owner, p.current, p.limit.take().unwrap());
        let count = self.load(current, 8);
        if count > 1 {
            self.store(current, 8, count - 1);
        }
        self.notify(owner, conn::UnitNotice::Refund(limit, charge::POSTED_ROOT));
    }

    pub(super) fn socket_drop(&mut self, key: u64) {
        if shared::is_shared(key) {
            self.shared_drop(key);
            return;
        }
        if let Some(payer) = self.host.world.exec_handles.remove(&key) {
            self.refund(payer, charge::EXEC_HANDLE);
        }
        if key & 3 == 2 {
            self.host.world.tls_writes.remove(&(key & !3));
        }
        self.host.world.tls_hellos.remove(&key);
        self.retire_udp(key);
        if !self.port_socket_part(key, false) && !(PORT_KEYS..2 * PORT_KEYS).contains(&key) {
            self.host.world.network.sockets.release(key);
        }
    }

    fn joined(&mut self, i: usize, r: TypeId, to: u64) -> X<Vec<u64>> {
        let id = self.host.sched.tasks[i + 1].id;
        let status = self.host.children[i].status;
        let mut moved = 0;
        if status == 0 {
            if let Some(item) = self.host.children[i].crossed_result.take() {
                let payer = self.host.children[i].limit.as_ref().unwrap().clone();
                self.cross_put(to, &item, &self.cross_owners(TypeRef(r.0)), &payer);
                moved = item.charge;
            } else {
                let n = self.held(TypeRef(r.0)) as usize;
                let bytes = self.get(self.host.children[i].result, n).to_vec();
                self.put(to, &bytes);
            }
        }
        self.event(JOIN, id, u64::from(status != 0));
        let cells = self.settle_child(i, moved);
        Ok(if status == 0 {
            vec![0, 0]
        } else {
            let chain = std::mem::take(&mut self.host.children[i].chain);
            vec![u64::from(status), self.deliver(chain, cells)?]
        })
    }
}

impl<'m> Host<'m> for WorldHost<'m> {
    fn current(&self) -> usize {
        self.sched.current
    }
    fn event(m: &mut Machine<'m, Self>, kind: u8, object: u64, value: u64) {
        m.world_event(kind, object, value);
    }
    fn drain_refunds(m: &mut Machine<'m, Self>) {
        let k = m.host.sched.current;
        if k < m.host.sched.tasks.len() && !m.host.sched.tasks[k].refunds.is_empty() {
            for (l, n) in std::mem::take(&mut m.host.sched.tasks[k].refunds) {
                m.refund(l, n);
            }
        }
    }
    fn defer_refund(m: &mut Machine<'m, Self>, l: &Limit, n: u64) -> bool {
        let owner = l.0.owner;
        if owner == m.host.sched.current || owner >= m.host.sched.tasks.len() {
            return false;
        }
        if n != 0 {
            m.event(REFUND, m.host.sched.tasks[owner].id, n);
        }
        m.host.sched.tasks[owner].refunds.push((l.clone(), n));
        true
    }
    fn withdraw_cells(m: &mut Machine<'m, Self>, l: &Limit) {
        m.withdraw_cells(l);
    }
    fn hand_over(m: &mut Machine<'m, Self>, l: &Limit, parent: &Limit) {
        m.drain_refunds();
        let unused = l.room();
        let (owner, current) = (parent.0.owner, m.host.sched.current);
        if owner < m.host.sched.tasks.len() {
            m.event(REFUND, m.host.sched.tasks[owner].id, unused);
        }
        if owner == current || owner >= m.host.sched.tasks.len() {
            parent.subtract(unused);
        } else {
            m.host.sched.tasks[owner]
                .refunds
                .push((parent.clone(), unused));
        }
    }
    fn slice_end(m: &mut Machine<'m, Self>) {
        m.event(hirsel_core_layout::event::STEP_SLICE, 0, 65_536);
        m.park_turn(None, false);
    }
    fn enter_call(m: &mut Machine<'m, Self>, t: &Task, frame: usize) {
        if m.host.sched.current != 0 {
            let used = TASK_STACK_ROOM.with(|room| room.get().0.abs_diff(frame));
            m.host.task_stack_peak = m.host.task_stack_peak.max(used);
            m.host.task_call_depth = m.host.task_call_depth.max(t.at.len() + 1);
        }
    }
    fn rt(m: &mut Machine<'m, Self>, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        let here = 0u8;
        task_stack::ensure(&here as *const u8 as usize);
        m.rt_world(t, op, a)
    }
    fn drop_handle(m: &mut Machine<'m, Self>, t: &mut Task, at: u64, h: Handle) -> X<bool> {
        let here = 0u8;
        task_stack::ensure(&here as *const u8 as usize);
        Ok(m.drop_world_handle(t, at, h))
    }
    fn drop_code(_: &mut Machine<'m, Self>, _: &mut Task, _: u64) -> X<bool> {
        Ok(false)
    }
}
