use super::*;
mod transfer;

use hirsel_core_net::tcp_options::{
    OPTION_UNSUPPORTED, RxStamp, RxStampAbi, TCP_INFO_WIRE_BYTES, TimestampDomain, TxStage,
    TxStamp, TxStampAbi,
};

/// Disjoint from `PORT_KEYS` and OS socket keys.
const TAG: u64 = 1 << 62;
const TAG_MASK: u64 = 7 << 61;

const ROOM: usize = 64 * 1024;
const TX_STAMP_QUEUE_CAP: usize = 256;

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
    Holding(Vec<u8>, usize, Option<RxStamp>),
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
    rx_stamped: bool,
    state: Read,
}

struct Writer {
    carrier: u64,
    port: usize,
    server_id: u64,
    blocked: bool,
    pending: Option<u64>,
    stamped: bool,
    tx_stamped: bool,
    tx_hw: bool,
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
    tx_stamps: VecDeque<TxStamp>,
    tx_stamps_dropped: u64,
    local: Local,
}

impl Set {
    fn pending(&self) -> bool {
        !self.readable.is_empty()
            || !self.woken.is_empty()
            || !self.tx_stamps.is_empty()
            || !self.local.woken.is_empty()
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

    fn served_stamps(&self, key: u64) -> u8 {
        let Some(&(c, id, _)) = self.host.world.port_keys.get(&(key & !3)) else {
            return 0;
        };
        let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
            return 0;
        };
        handles.get(&id).map_or(0, |h| h.stamp_flags)
    }

    fn served_unix(&self, key: u64) -> bool {
        let Some(&(c, id, _)) = self.host.world.port_keys.get(&(key & !3)) else {
            return false;
        };
        let VirtualCell::Port { handles, .. } = &self.host.world.cells[c] else {
            return false;
        };
        handles.get(&id).is_some_and(|h| h.kind == PORT_UNIX_SOCKET)
    }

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

    pub(super) fn shared_complete_detached(
        &mut self,
        owner: DetachedOwner,
        row: Vec<u64>,
        staged: Vec<u8>,
        rx_stamp: Option<RxStamp>,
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
            let stamped = std::mem::take(&mut writer.stamped);
            let committed = if ok {
                row.first().copied().unwrap_or(0)
            } else {
                writer.failed = Some((err_tag, err_code));
                0
            };
            if stamped && committed > 0 {
                let (stage, domain) = if writer.tx_hw {
                    (TxStage::Hardware, TimestampDomain::Hardware)
                } else {
                    (TxStage::Software, TimestampDomain::Software)
                };
                if set.tx_stamps.len() >= TX_STAMP_QUEUE_CAP {
                    set.tx_stamps_dropped = set.tx_stamps_dropped.saturating_add(1);
                } else {
                    set.tx_stamps.push_back(TxStamp {
                        key: owner.name,
                        seq: row.get(3).copied().unwrap_or(0) as u32,
                        stage,
                        domain,
                        ns: 0,
                    });
                }
            }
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
                    Read::Holding(staged, 0, rx_stamp)
                }
            }
            other => other,
        };
        if member.credit != Some(0) && !set.readable.contains(&owner.name) {
            set.readable.push_back(owner.name);
        }
    }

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
                        tx_stamps: VecDeque::new(),
                        tx_stamps_dropped: 0,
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
                let rx_stamped = self.served_stamps(half) & 1 != 0;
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
                                rx_stamped,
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
            HostOp::SharedTake => self.shared_take(Self::shared_id(a[0]), a[1]).0,
            HostOp::SharedTakeStamped => {
                self.store_rx_stamp(a[2], None);
                let (row, stamp) = self.shared_take(Self::shared_id(a[0]), a[1]);
                if row[1] == 0 {
                    self.store_rx_stamp(a[2], stamp);
                }
                row
            }
            HostOp::SharedAddWriter => {
                let set_id = Self::shared_id(a[0]);
                let half = a[1];
                let name = a[2];
                let Some((port, server_id, _)) = self.served_stream_half(half, 2) else {
                    self.socket_drop(half);
                    return err_errno(EINVAL);
                };
                let flags = self.served_stamps(half);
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
                        stamped: false,
                        tx_stamped: flags & 2 != 0,
                        tx_hw: flags & 4 != 0,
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
                    set.tx_stamps.retain(|stamp| stamp.key != name);
                    writer
                };
                if let Some(call_id) = writer.pending {
                    self.withdraw_detached(writer.port, call_id);
                }
                self.socket_drop(writer.carrier);
                vec![0, 0, 0, 0]
            }
            HostOp::SharedSend | HostOp::SharedCommit => self.shared_send(
                Self::shared_id(a[0]),
                a[1],
                op == HostOp::SharedCommit,
                5,
                a[2],
                a[3],
            ),
            HostOp::SharedSendStamped => {
                let set_id = Self::shared_id(a[0]);
                let Some(writer) = self
                    .host
                    .world
                    .shared
                    .live
                    .get(&set_id)
                    .and_then(|set| set.writers.get(&a[1]))
                else {
                    return err_errno(ENOENT);
                };
                if !writer.tx_stamped {
                    return err_errno(EINVAL);
                }
                self.shared_send(set_id, a[1], false, NET_SEND_STAMPED, a[2], a[3])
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
            HostOp::SharedTxStamp => {
                let Some(set) = self.host.world.shared.live.get_mut(&Self::shared_id(a[0])) else {
                    return err_signal(ERR_WOULD_BLOCK);
                };
                let Some(stamp) = set.tx_stamps.pop_front() else {
                    set.armed = true;
                    return err_signal(ERR_WOULD_BLOCK);
                };
                for (i, word) in TxStampAbi::encode(stamp).words.into_iter().enumerate() {
                    self.store(a[1] + 8 * i as u64, 8, word);
                }
                vec![0, 0, 0, 0]
            }
            HostOp::SharedTxStampsDropped => {
                let dropped = self
                    .host
                    .world
                    .shared
                    .live
                    .get(&Self::shared_id(a[0]))
                    .map_or(0, |set| set.tx_stamps_dropped);
                vec![dropped, 0, 0, 0]
            }
            HostOp::SharedDetachWriter => self.shared_detach_writer(Self::shared_id(a[0]), a[1]),
            _ => unreachable!("a shared receive operation"),
        }
    }
}
