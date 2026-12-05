//! NET-20: shared receives on the evaluator for served `Net` sockets and
//! local `Inbox`/`Client` connections.
use super::*;

/// The carrier tag of a shared receive: disjoint from `PORT_KEYS` and OS
/// socket keys, matching native `hirsel-rt-host` (`TAG = 1 << 62`).
const TAG: u64 = 1 << 62;
const TAG_MASK: u64 = 7 << 61;

/// Maximum bytes one detached served `Recv` or `Send` holds (native `served::ROOM`).
const ROOM: usize = 64 * 1024;

/// NetError tag for `Other(errno)` and standard Linux errno codes matching `os_net::error`.
const ERR_DENIED: u64 = 1;
const ERR_RESET: u64 = 5;
const ERR_WOULD_BLOCK: u64 = 6;
const ERR_OTHER: u64 = 8;
const ENOENT: u64 = 2;
const EINVAL: u64 = 22;
const ENOBUFS: u64 = 105;

pub(super) fn is_shared(key: u64) -> bool {
    key & TAG_MASK == TAG
}

/// Identifies the shared-receive member or writer that issued a detached `PortCall`.
#[derive(Clone, Copy)]
pub(super) struct DetachedOwner {
    pub(super) set_id: u64,
    pub(super) writer: bool,
    pub(super) name: u64,
    pub(super) call_id: u64,
}

enum Read {
    Waiting(u64),
    Readable,
    Receiving { call_id: u64, room: u64 },
    Holding(Vec<u8>, usize),
    Ended,
    Failed(u64, u64),
    Done,
}

struct Member {
    carrier: u64,
    port: usize,
    server_id: u64,
    done: Option<(u64, u64)>,
    credit: Option<u64>,
    state: Read,
}

struct Writer {
    carrier: u64,
    port: usize,
    server_id: u64,
    blocked: bool,
    pending: Option<u64>,
    failed: Option<(u64, u64)>,
}

enum LocalKind {
    Watch(usize),
    Reserve { conn_idx: usize, room: u64 },
}

struct LocalEntry {
    woke: bool,
    kind: LocalKind,
}

#[derive(Default)]
struct Local {
    entries: BTreeMap<u64, LocalEntry>,
    woken: VecDeque<u64>,
}

impl Local {
    fn forget(&mut self, key: u64) {
        self.entries.remove(&key);
        self.woken.retain(|&queued| queued != key);
    }

    fn wake(&mut self) -> Option<u64> {
        let key = self.woken.pop_front()?;
        if matches!(
            self.entries.get(&key).map(|e| &e.kind),
            Some(LocalKind::Watch(_))
        ) {
            self.entries.remove(&key);
        }
        Some(key)
    }
}

struct Set {
    chan: usize,
    note: u64,
    armed: bool,
    members: BTreeMap<u64, Member>,
    writers: BTreeMap<u64, Writer>,
    readable: VecDeque<u64>,
    woken: VecDeque<(u64, u64)>,
    local: Local,
}

impl Set {
    fn pending(&self) -> bool {
        !self.readable.is_empty() || !self.woken.is_empty() || !self.local.woken.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Sets {
    live: BTreeMap<u64, Set>,
    next: u64,
}

fn err_errno(errno: u64) -> Vec<u64> {
    vec![0, ERR_OTHER, errno, 0]
}

fn err_signal(tag: u64) -> Vec<u64> {
    vec![0, tag, 0, 0]
}

impl Machine<'_> {
    fn shared_id(key: u64) -> u64 {
        key & !TAG_MASK
    }

    /// A served stream socket half of direction `direction` (1 read, 2 write).
    fn served_stream_half(&self, key: u64, direction: u64) -> Option<(usize, u64, bool)> {
        if key & 3 != direction || self.host.world.datagrams.contains_key(&key) {
            return None;
        }
        let &(c, _, _) = self.host.world.port_keys.get(&(key & !3))?;
        if !matches!(
            self.host.world.cells[c],
            VirtualCell::Port {
                vocab: Vocab::Net,
                ..
            }
        ) {
            return None;
        }
        let original = self.port_socket(key, PORT_SOCKET);
        if original.is_some_and(|(_, _, live)| live) {
            return original;
        }
        let unix = self.port_socket(key, PORT_UNIX_SOCKET);
        if unix.is_some_and(|(_, _, live)| live) {
            return unix;
        }
        original.or(unix)
    }

    /// Queue a detached call on served Net port `c`, waking any waiting server.
    fn issue_detached(
        &mut self,
        c: usize,
        live: bool,
        words: [u64; 9],
        fields: Vec<Vec<u8>>,
        set_id: u64,
        writer: bool,
        name: u64,
    ) -> Result<u64, (u64, u64)> {
        if self.host.world.withdrawn.contains(&c) {
            return Err((ERR_RESET, 0));
        }
        let VirtualCell::Port {
            sealed,
            next,
            calls,
            servers,
            ..
        } = &mut self.host.world.cells[c]
        else {
            return Err((ERR_RESET, 0));
        };
        if *sealed {
            return Err((ERR_RESET, 0));
        }
        if !live {
            return Err((ERR_DENIED, 0));
        }
        let id = *next;
        *next += 1;
        let mut call = PortCall::new(0, words);
        call.fields = fields;
        call.detached = Some(DetachedOwner {
            set_id,
            writer,
            name,
            call_id: id,
        });
        calls.insert(id, call);
        let servers: Vec<usize> = servers.iter().map(|&(k, _)| k).collect();
        for k in servers {
            self.ready_provider(k);
        }
        Ok(id)
    }

    fn withdraw_detached(&mut self, c: usize, call_id: u64) {
        if let Some(cell @ VirtualCell::Port { .. }) = self.host.world.cells.get_mut(c) {
            if let Some(call) = cell.port().0.get_mut(&call_id) {
                call.finished = true;
                call.detached = None;
            }
            cell.free_staged(call_id);
            cell.prune(call_id);
        }
    }

    /// Complete a settled detached call from `port_reply`, `port_drop`, or `withdraw_port`.
    pub(super) fn shared_complete_detached(
        &mut self,
        owner: DetachedOwner,
        row: Vec<u64>,
        staged: Vec<u8>,
    ) {
        let Some(set) = self.host.world.shared.live.get_mut(&owner.set_id) else {
            return;
        };
        let ok = row.get(1).copied().unwrap_or(ERR_RESET) == 0;
        let err_tag = row.get(1).copied().unwrap_or(ERR_RESET);
        let err_code = row.get(2).copied().unwrap_or(0);
        if owner.writer {
            let Some(writer) = set.writers.get_mut(&owner.name) else {
                return;
            };
            if writer.pending != Some(owner.call_id) {
                return;
            }
            writer.pending = None;
            let committed = if ok {
                row.first().copied().unwrap_or(0)
            } else {
                writer.failed = Some((err_tag, err_code));
                0
            };
            set.woken.push_back((owner.name, committed));
            return;
        }
        let Some(member) = set.members.get_mut(&owner.name) else {
            return;
        };
        let matches_call = match &member.state {
            Read::Waiting(id) => *id == owner.call_id,
            Read::Receiving { call_id, .. } => *call_id == owner.call_id,
            _ => false,
        };
        if !matches_call {
            return;
        }
        member.state = match std::mem::replace(&mut member.state, Read::Done) {
            Read::Waiting(_) => {
                if ok {
                    Read::Readable
                } else {
                    Read::Failed(err_tag, err_code)
                }
            }
            Read::Receiving { .. } => {
                if !ok {
                    Read::Failed(err_tag, err_code)
                } else if staged.is_empty() {
                    Read::Ended
                } else {
                    Read::Holding(staged, 0)
                }
            }
            other => other,
        };
        if member.credit != Some(0) && !set.readable.contains(&owner.name) {
            set.readable.push_back(owner.name);
        }
    }

    /// Poll local watches/reserves and deliver readiness notes between turns.
    pub(super) fn publish_shared_notes(&mut self) {
        let mut to_deliver: Vec<(u64, usize, u64)> = Vec::new();
        for (&set_id, set) in &mut self.host.world.shared.live {
            for (&key, entry) in &mut set.local.entries {
                if entry.woke {
                    continue;
                }
                let ready = match entry.kind {
                    LocalKind::Watch(conn_idx) => self.host.conns[conn_idx].inbox_ready(),
                    LocalKind::Reserve { conn_idx, room } => {
                        self.host.conns[conn_idx].client_ready(room)
                    }
                };
                if ready {
                    entry.woke = true;
                    set.local.woken.push_back(key);
                }
            }
            if set.armed && set.pending() {
                to_deliver.push((set_id, set.chan, set.note));
            }
        }
        for (set_id, chan, note) in to_deliver {
            let delivered = {
                let c = &mut self.host.chans[chan];
                if c.receiver == End::Open && (c.queue.len() as u64) < c.cap {
                    c.queue.push_back(note.to_le_bytes().to_vec());
                    true
                } else {
                    false
                }
            };
            if delivered {
                if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                    set.armed = false;
                }
                self.wake(Condition::Receive(chan));
            }
        }
    }

    pub(super) fn shared_drop(&mut self, key: u64) {
        let Some(set) = self.host.world.shared.live.remove(&Self::shared_id(key)) else {
            return;
        };
        for (_, member) in set.members {
            match member.state {
                Read::Waiting(id) | Read::Receiving { call_id: id, .. } => {
                    self.withdraw_detached(member.port, id);
                }
                _ => {}
            }
            self.socket_drop(member.carrier);
        }
        for (_, writer) in set.writers {
            if let Some(id) = writer.pending {
                self.withdraw_detached(writer.port, id);
            }
            self.socket_drop(writer.carrier);
        }
        let chan = set.chan;
        self.host.chans[chan].senders -= 1;
        let (id, senders) = (self.host.chans[chan].id, self.host.chans[chan].senders);
        self.event(SENDERS, id, senders);
        if senders == 0 {
            self.event(CLOSE, id, 0);
            self.wake(Condition::Receive(chan));
        }
        self.chan_freed(chan);
    }

    /// Execute one NET-20 shared-receive host operation.
    pub(super) fn shared_host(&mut self, op: HostOp, a: &[u64]) -> Vec<u64> {
        match op {
            HostOp::SharedReceive => {
                let chan = ((a[0] - CHAN_BASE) / 2) as usize;
                let note = a[1];
                let c = &mut self.host.chans[chan];
                c.senders += 1;
                let (id, senders) = (c.id, c.senders);
                self.event(SENDERS, id, senders);
                let ordinal = self.host.world.shared.next;
                if ordinal > !TAG_MASK {
                    std::panic::resume_unwind(Box::new(RunStop("HostHandles")));
                }
                self.host.world.shared.next += 1;
                self.host.world.shared.live.insert(
                    ordinal,
                    Set {
                        chan,
                        note,
                        armed: true,
                        members: BTreeMap::new(),
                        writers: BTreeMap::new(),
                        readable: VecDeque::new(),
                        woken: VecDeque::new(),
                        local: Local::default(),
                    },
                );
                vec![TAG | ordinal, 0, 0, 0]
            }
            HostOp::SharedAdd | HostOp::SharedAddCredit => {
                let set_id = Self::shared_id(a[0]);
                let half = a[1];
                let name = a[2];
                let credit = (op == HostOp::SharedAddCredit).then(|| a[3]);
                let Some((port, server_id, live)) = self.served_stream_half(half, 1) else {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                };
                let duplicate = self
                    .host
                    .world
                    .shared
                    .live
                    .get(&set_id)
                    .is_none_or(|set| set.members.contains_key(&name));
                if duplicate {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                }
                let mut words = [0; 9];
                words[0] = NET_READY;
                words[1] = server_id;
                match self.issue_detached(port, live, words, Vec::new(), set_id, false, name) {
                    Ok(call_id) => {
                        let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
                        set.members.insert(
                            name,
                            Member {
                                carrier: half,
                                port,
                                server_id,
                                done: None,
                                credit,
                                state: Read::Waiting(call_id),
                            },
                        );
                        vec![0, 0, 0, 0]
                    }
                    Err((tag, code)) => {
                        self.socket_drop(half);
                        vec![0, tag, code, 0]
                    }
                }
            }
            HostOp::SharedCredit => {
                let set_id = Self::shared_id(a[0]);
                let name = a[1];
                let credit = a[2];
                let revoke_info = {
                    let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                        return err_errno(ENOENT);
                    };
                    let Some(member) = set.members.get_mut(&name) else {
                        return err_errno(ENOENT);
                    };
                    let Some(remaining) = &mut member.credit else {
                        return err_errno(EINVAL);
                    };
                    let old = std::mem::replace(remaining, credit);
                    let revoked = match member.state {
                        Read::Receiving { call_id, room } if room > credit => {
                            member.state = Read::Readable;
                            Some((member.port, call_id))
                        }
                        _ => None,
                    };
                    if credit == 0 {
                        set.readable.retain(|&k| k != name);
                    } else if (old == 0 || revoked.is_some())
                        && matches!(
                            member.state,
                            Read::Readable | Read::Holding(..) | Read::Ended | Read::Failed(..)
                        )
                        && !set.readable.contains(&name)
                    {
                        set.readable.push_back(name);
                    }
                    revoked
                };
                if let Some((port, call_id)) = revoke_info {
                    self.withdraw_detached(port, call_id);
                }
                vec![0, 0, 0, 0]
            }
            HostOp::SharedRemove => {
                let set_id = Self::shared_id(a[0]);
                let name = a[1];
                let member = {
                    let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                        return err_errno(ENOENT);
                    };
                    let Some(member) = set.members.remove(&name) else {
                        return err_errno(ENOENT);
                    };
                    set.readable.retain(|&k| k != name);
                    member
                };
                match member.state {
                    Read::Waiting(id) | Read::Receiving { call_id: id, .. } => {
                        self.withdraw_detached(member.port, id);
                    }
                    _ => {}
                }
                self.socket_drop(member.carrier);
                match member.done {
                    Some((tag, code)) if tag != 0 => vec![0, tag, code, 0],
                    _ => vec![0, 0, 0, 0],
                }
            }
            HostOp::SharedTake => {
                let set_id = Self::shared_id(a[0]);
                let buf = a[1];
                let (_, data, len, cap) = self.carrier(buf);
                let room = cap.saturating_sub(len);
                if room == 0 {
                    return err_errno(ENOBUFS);
                }
                loop {
                    let next_name = {
                        let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                            return err_signal(ERR_WOULD_BLOCK);
                        };
                        set.readable.pop_front()
                    };
                    let Some(name) = next_name else {
                        if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                            set.armed = true;
                        }
                        return err_signal(ERR_WOULD_BLOCK);
                    };
                    enum Action {
                        IssueRecv {
                            port: usize,
                            server_id: u64,
                            carrier: u64,
                            take_room: u64,
                        },
                        TakeBytes {
                            bytes: Vec<u8>,
                            need_ready: Option<(usize, u64, u64)>,
                        },
                        End(u64, u64),
                        Skip,
                    }
                    let action = {
                        let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
                        let Some(member) = set.members.get_mut(&name) else {
                            continue;
                        };
                        let take_room = room.min(member.credit.unwrap_or(u64::MAX));
                        if take_room == 0 {
                            continue;
                        }
                        match std::mem::replace(&mut member.state, Read::Done) {
                            Read::Readable => Action::IssueRecv {
                                port: member.port,
                                server_id: member.server_id,
                                carrier: member.carrier,
                                take_room: take_room.min(ROOM as u64),
                            },
                            Read::Holding(bytes, at) => {
                                let n = (bytes.len() - at).min(take_room as usize);
                                let chunk = bytes[at..at + n].to_vec();
                                if let Some(credit) = &mut member.credit {
                                    *credit -= n as u64;
                                }
                                let need_ready = if at + n < bytes.len() {
                                    member.state = Read::Holding(bytes, at + n);
                                    if member.credit != Some(0) {
                                        set.readable.push_front(name);
                                    }
                                    None
                                } else {
                                    Some((member.port, member.server_id, member.carrier))
                                };
                                Action::TakeBytes {
                                    bytes: chunk,
                                    need_ready,
                                }
                            }
                            Read::Ended => {
                                member.done = Some((0, 0));
                                Action::End(0, 0)
                            }
                            Read::Failed(tag, code) => {
                                member.done = Some((tag, code));
                                Action::End(tag, code)
                            }
                            other => {
                                member.state = other;
                                Action::Skip
                            }
                        }
                    };
                    match action {
                        Action::IssueRecv {
                            port,
                            server_id,
                            carrier,
                            take_room,
                        } => {
                            let live = self
                                .served_stream_half(carrier, 1)
                                .is_some_and(|(_, _, l)| l);
                            let mut words = [0; 9];
                            words[0] = 4; // RECV_BOUNDED
                            words[1] = server_id;
                            words[2] = take_room;
                            words[3] = take_room;
                            match self.issue_detached(
                                port,
                                live,
                                words,
                                Vec::new(),
                                set_id,
                                false,
                                name,
                            ) {
                                Ok(call_id) => {
                                    if let Some(member) = self
                                        .host
                                        .world
                                        .shared
                                        .live
                                        .get_mut(&set_id)
                                        .and_then(|s| s.members.get_mut(&name))
                                    {
                                        member.state = Read::Receiving {
                                            call_id,
                                            room: take_room,
                                        };
                                    }
                                }
                                Err((tag, code)) => {
                                    if let Some(member) = self
                                        .host
                                        .world
                                        .shared
                                        .live
                                        .get_mut(&set_id)
                                        .and_then(|s| s.members.get_mut(&name))
                                    {
                                        member.done = Some((tag, code));
                                    }
                                    return vec![name, 0, 0, 0];
                                }
                            }
                        }
                        Action::TakeBytes { bytes, need_ready } => {
                            let n = bytes.len() as u64;
                            self.put(data + len, &bytes);
                            self.store(buf + 8, 8, len + n);
                            if let Some((port, server_id, carrier)) = need_ready {
                                let live = self
                                    .served_stream_half(carrier, 1)
                                    .is_some_and(|(_, _, l)| l);
                                let mut words = [0; 9];
                                words[0] = NET_READY;
                                words[1] = server_id;
                                match self.issue_detached(
                                    port,
                                    live,
                                    words,
                                    Vec::new(),
                                    set_id,
                                    false,
                                    name,
                                ) {
                                    Ok(call_id) => {
                                        if let Some(member) = self
                                            .host
                                            .world
                                            .shared
                                            .live
                                            .get_mut(&set_id)
                                            .and_then(|s| s.members.get_mut(&name))
                                        {
                                            member.state = Read::Waiting(call_id);
                                        }
                                    }
                                    Err((tag, code)) => {
                                        if let Some(set) =
                                            self.host.world.shared.live.get_mut(&set_id)
                                            && let Some(member) = set.members.get_mut(&name)
                                        {
                                            member.state = Read::Failed(tag, code);
                                            if member.credit != Some(0) {
                                                set.readable.push_back(name);
                                            }
                                        }
                                    }
                                }
                            }
                            return vec![name, 0, 0, n];
                        }
                        Action::End(_, _) => return vec![name, 0, 0, 0],
                        Action::Skip => {}
                    }
                }
            }
            HostOp::SharedAddWriter => {
                let set_id = Self::shared_id(a[0]);
                let half = a[1];
                let name = a[2];
                let Some((port, server_id, _)) = self.served_stream_half(half, 2) else {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                };
                let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                };
                if set.writers.contains_key(&name) {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                }
                set.writers.insert(
                    name,
                    Writer {
                        carrier: half,
                        port,
                        server_id,
                        blocked: false,
                        pending: None,
                        failed: None,
                    },
                );
                vec![0, 0, 0, 0]
            }
            HostOp::SharedRemoveWriter => {
                let set_id = Self::shared_id(a[0]);
                let name = a[1];
                let writer = {
                    let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                        return err_errno(ENOENT);
                    };
                    let Some(writer) = set.writers.remove(&name) else {
                        return err_errno(ENOENT);
                    };
                    set.woken.retain(|&(k, _)| k != name);
                    writer
                };
                if let Some(call_id) = writer.pending {
                    self.withdraw_detached(writer.port, call_id);
                }
                self.socket_drop(writer.carrier);
                vec![0, 0, 0, 0]
            }
            HostOp::SharedSend | HostOp::SharedCommit => {
                let set_id = Self::shared_id(a[0]);
                let name = a[1];
                let whole = op == HostOp::SharedCommit;
                let (port, server_id, carrier) = {
                    let Some(set) = self.host.world.shared.live.get(&set_id) else {
                        return err_errno(ENOENT);
                    };
                    let Some(writer) = set.writers.get(&name) else {
                        return err_errno(ENOENT);
                    };
                    if whole {
                        return err_errno(EINVAL);
                    }
                    if let Some((tag, code)) = writer.failed {
                        return vec![0, tag, code, 0];
                    }
                    if writer.blocked && writer.pending.is_none() {
                        return err_signal(ERR_WOULD_BLOCK);
                    }
                    (writer.port, writer.server_id, writer.carrier)
                };
                // A blocked send its server has not settled is withdrawn and replaced
                // (native `send_served`).
                let withdrawn = {
                    let set = self.host.world.shared.live.get_mut(&set_id).unwrap();
                    let writer = set.writers.get_mut(&name).unwrap();
                    writer.blocked = false;
                    writer.pending.take()
                };
                if let Some(call_id) = withdrawn {
                    self.withdraw_detached(port, call_id);
                }
                let prefix = self.carrier_bytes(a[2]);
                let tail = self.carrier_bytes(a[3]);
                if prefix.is_empty() && tail.is_empty() {
                    return vec![0, 0, 0, 0];
                }
                let mut bytes = Vec::with_capacity((prefix.len() + tail.len()).min(ROOM));
                bytes.extend_from_slice(&prefix[..prefix.len().min(ROOM)]);
                let tail_take = tail.len().min(ROOM - bytes.len());
                bytes.extend_from_slice(&tail[..tail_take]);
                let live = self
                    .served_stream_half(carrier, 2)
                    .is_some_and(|(_, _, l)| l);
                let mut words = [0; 9];
                words[0] = 5; // SEND_PAIR
                words[1] = server_id;
                words[2] = bytes.len() as u64;
                words[3] = 0;
                match self.issue_detached(
                    port,
                    live,
                    words,
                    vec![Vec::new(), bytes, Vec::new()],
                    set_id,
                    true,
                    name,
                ) {
                    Ok(call_id) => {
                        let writer = self
                            .host
                            .world
                            .shared
                            .live
                            .get_mut(&set_id)
                            .unwrap()
                            .writers
                            .get_mut(&name)
                            .unwrap();
                        writer.pending = Some(call_id);
                        writer.blocked = true;
                        err_signal(ERR_WOULD_BLOCK)
                    }
                    Err((tag, code)) => vec![0, tag, code, 0],
                }
            }
            HostOp::SharedWritable => {
                let set_id = Self::shared_id(a[0]);
                let Some(set) = self.host.world.shared.live.get_mut(&set_id) else {
                    return err_signal(ERR_WOULD_BLOCK);
                };
                if let Some((name, committed)) = set.woken.pop_front() {
                    if let Some(writer) = set.writers.get_mut(&name) {
                        writer.blocked = false;
                    }
                    return vec![name, 0, 0, committed];
                }
                if let Some(key) = set.local.wake() {
                    return vec![key, 0, 0, 0];
                }
                set.armed = true;
                err_signal(ERR_WOULD_BLOCK)
            }
            HostOp::SharedWatch => {
                let set_id = Self::shared_id(a[0]);
                let conn_idx = ((a[1] - conn::CONN_BASE) / 2) as usize;
                let key = a[2];
                let ready = self.host.conns[conn_idx].inbox_ready();
                if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                    set.local.forget(key);
                    set.local.entries.insert(
                        key,
                        LocalEntry {
                            woke: ready,
                            kind: LocalKind::Watch(conn_idx),
                        },
                    );
                    if ready {
                        set.local.woken.push_back(key);
                    }
                }
                vec![0, 0, 0, 0]
            }
            HostOp::SharedReserve => {
                let set_id = Self::shared_id(a[0]);
                let conn_idx = ((a[1] - conn::CONN_BASE) / 2) as usize;
                let room = a[2];
                let key = a[3];
                let ready = self.host.conns[conn_idx].client_ready(room);
                if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                    set.local.forget(key);
                    set.local.entries.insert(
                        key,
                        LocalEntry {
                            woke: ready,
                            kind: LocalKind::Reserve { conn_idx, room },
                        },
                    );
                    if ready {
                        set.local.woken.push_back(key);
                    }
                }
                vec![0, 0, 0, 0]
            }
            HostOp::SharedForget => {
                let set_id = Self::shared_id(a[0]);
                let key = a[1];
                if let Some(set) = self.host.world.shared.live.get_mut(&set_id) {
                    set.local.forget(key);
                }
                vec![0, 0, 0, 0]
            }
            _ => unreachable!("a shared receive operation"),
        }
    }
}
