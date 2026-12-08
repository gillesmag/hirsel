use super::*;
use hirsel_core_ids::host_op::{NetCall, delivers_exhausted};

pub(super) mod detached;

impl Port {
    fn admits_grant(&self, handle: u64) -> bool {
        self.withdrawn.is_none() && (handle == self.root || self.grants.contains(&handle))
    }

    pub(super) fn stale(&self, request: &Request) -> bool {
        let handle = request.handle;
        if handle & PORT_ROOT != 0 || self.vocab == Vocab::Stream {
            return handle != self.root;
        }
        let root = matches!(
            request.operation,
            CONNECT
                | LISTEN
                | RESOLVE
                | EXEC_SPAWN
                | DATAGRAM_OPEN
                | UDP_OPEN
                | UDP_BIND
                | UDP_BIND_GROUP
        ) || UnixOperation::describe(request.operation)
            .is_some_and(|op| matches!(op.fields.first(), Some(UnixField::Root(_))));
        if root {
            return !self.admits_grant(handle);
        }
        (PORT_KEYS..2 * PORT_KEYS).contains(&handle) && !self.keys.contains_key(&(handle & !3))
    }

    pub(super) fn net_words(&self, request: &Request) -> Option<[u64; 11]> {
        if udp_operation(request.operation) {
            return self.udp_words(request);
        }
        if let Some(op) = UnixOperation::describe(request.operation) {
            // SAFETY: the Unix adapter pins this extension through delivery.
            let n = unsafe { &*request.path.cast::<UnixRequest>() };
            let mut w = [0; 11];
            w[0] = op.served;
            let b = request.buffer;
            for (word, field) in w[1..].iter_mut().zip(op.fields) {
                *word = match field {
                    UnixField::Listener => self.socket(request.handle, Kind::UnixListener)?,
                    UnixField::Datagram => self.socket(request.handle, Kind::Datagram)?,
                    UnixField::Root(_) => n.root.len() as u64,
                    UnixField::Path => n.path.len() as u64,
                    UnixField::Backlog => u64::from(n.backlog),
                    UnixField::Bytes => b.len as u64,
                    UnixField::Room => b.capacity.saturating_sub(b.len) as u64,
                };
            }
            return Some(w);
        }
        // SAFETY: every Net adapter pins its NetworkRequest in `path`.
        let n = unsafe { &*request.path.cast::<hirsel_rt_host::net::NetworkRequest>() };
        let a = n.address;
        let b = request.buffer;
        let spare = (b.capacity.saturating_sub(b.len)) as u64;
        let address = [u64::from(a.family), a.hi, a.lo, u64::from(a.port)];
        let mut w = [0; 11];
        match request.operation {
            CONNECT => {
                w[0] = NET_CONNECT;
                w[1..5].copy_from_slice(&address);
                // NET-18: `public`, so the server refuses its own addresses.
                w[5] = u64::from(n.public);
            }
            RESOLVE => {
                // The name as the caller wrote it, which its rules covered,
                // and room for that many address records (NOTES 34).
                // SAFETY: RESOLVE pins its ResolveRequest in `path`.
                let name = unsafe {
                    (*request
                        .path
                        .cast::<hirsel_rt_host::resolve::ResolveRequest>())
                    .raw_name
                    .len
                };
                let room = spare.saturating_mul(hirsel_core_net::IP_RECORD_LEN as u64);
                w[..3].copy_from_slice(&[NET_RESOLVE, name as u64, room]);
            }
            LISTEN => {
                w[0] = NET_LISTEN;
                w[1..5].copy_from_slice(&address);
                w[5] = u64::from(n.backlog);
                w[8] = u64::from(request.mode);
            }
            ACCEPT => {
                let id = self.socket(request.handle, Kind::Listener)?;
                w[..2].copy_from_slice(&[NET_ACCEPT, id]);
            }
            RECV_BOUNDED => {
                let id = self.socket(request.handle, Kind::Socket)?;
                w[..4].copy_from_slice(&[NET_RECV, id, spare, n.max_receive]);
            }
            RECV_READY => {
                let id = self.socket(request.handle, Kind::Socket)?;
                w[..2].copy_from_slice(&[NET_READY, id]);
            }
            LOCAL_ADDR => {
                let id = self
                    .socket(request.handle, Kind::Socket)
                    .or_else(|| self.socket(request.handle, Kind::Listener))?;
                w[..2].copy_from_slice(&[NET_LOCAL_ADDR, id]);
            }
            PEER_ADDR => {
                let id = self.socket(request.handle, Kind::Socket)?;
                w[..2].copy_from_slice(&[NET_PEER_ADDR, id]);
            }
            SEND_PAIR => {
                let id = self.socket(request.handle, Kind::Socket)?;
                // SAFETY: SEND_PAIR pins its tail carrier through delivery.
                let tail = unsafe { (*n.send_tail).len } as u64;
                w[..4].copy_from_slice(&[NET_SEND, id, b.len as u64, tail]);
            }
            SEND_SECRET => {
                // A TLS write half; the Secrets themselves go to the call.
                let id = self.socket(request.handle, Kind::Socket)?;
                // SAFETY: SEND_SECRET pins its SendRequest and its marks'
                // bytes through delivery.
                let (secrets, marks) = unsafe {
                    let send = &*request.path.cast::<hirsel_rt_host::secret::SendRequest>();
                    (
                        send.designations.len() as u64,
                        (*n.send_tail).len as u64 / 8,
                    )
                };
                w[..5].copy_from_slice(&[NET_SEND_SECRET, id, b.len as u64, secrets, marks]);
            }
            TLS_CONNECT | TLS_CONNECT_PROFILED => {
                // The Socket is whole: `tls.connect` takes it before any split.
                let id = self.socket(request.handle, Kind::Socket)?;
                // SAFETY: TLS_CONNECT pins its TlsRequest in `path`.
                let tls = unsafe { &*request.path.cast::<hirsel_rt_host::tls::TlsRequest>() };
                w[6] = u64::from(tls.profile);
                w[..6].copy_from_slice(&[
                    if tls.presents() {
                        NET_PRESENT
                    } else {
                        NET_HANDSHAKE
                    },
                    id,
                    tls.name.len as u64,
                    tls.alpn.len as u64,
                    u64::from(tls.trust == 0),
                    tls.chain.len as u64,
                ]);
            }
            TLS_HELLO => {
                // The ClientHello's server name is staged, at most 253
                // bytes, then its ALPN offers.
                let id = self.socket(request.handle, Kind::Socket)?;
                w[..3].copy_from_slice(&[NET_HELLO, id, hirsel_core_net::tls::HELLO_ROOM]);
            }
            TLS_ACCEPT | TLS_ACCEPT_PROFILED => {
                // SAFETY: TLS_ACCEPT pins its TlsAcceptRequest in `path`.
                let accept = unsafe {
                    &*request
                        .path
                        .cast::<hirsel_rt_host::tls_server::TlsAcceptRequest>()
                };
                let id = self.socket(request.handle, Kind::Socket)?;
                w[6] = u64::from(accept.profile);
                if accept.verifies() {
                    // The server stages the verified client's name.
                    w[..6].copy_from_slice(&[
                        NET_VERIFY,
                        id,
                        accept.chain.len as u64,
                        accept.alpn.len as u64,
                        accept.roots.len as u64,
                        253,
                    ]);
                    w[7] = accept.expected.len as u64;
                } else {
                    w[..4].copy_from_slice(&[
                        NET_SERVE,
                        id,
                        accept.chain.len as u64,
                        accept.alpn.len as u64,
                    ]);
                }
            }
            _ => return None,
        }
        Some(w)
    }
}

pub(super) fn reply_error(vocab: Vocab, call: &PortCall, tag: u64, code: u64) -> Option<IoError> {
    let op = call.words[0];
    // An IoError's tags are 1 to 5; a NetError's are 1 to 9, plus 10
    // (`BoundNotListening`) on ListenUnix and 13 (`Exhausted`) with code 0 on an accept.
    let ok = match vocab {
        Vocab::Net => {
            (1..=9).contains(&tag)
                || (op == SERVED_UNIX_LISTEN && tag == 10)
                || (tag == 13 && code == 0 && delivers_exhausted(NetCall::Served(op)))
        }
        _ => (1..=5).contains(&tag),
    };
    ok.then_some(IoError {
        tag: tag as u8,
        code: code as u32,
    })
}

/// A caller key's Net port, when `provider` (the socket's recorded one) is
/// a port's.
pub(super) fn net_port(provider: &Provider) -> Option<&Mutex<Port>> {
    if !owns(provider) {
        return None;
    }
    // SAFETY: the run pins every cell until teardown.
    match unsafe { cell(provider.state) } {
        Cell::Port(port) => Some(port),
        _ => None,
    }
}

#[unsafe(export_name = "hirsel_rt_port_exec")]
fn exec_port(provider: &Provider) -> bool {
    net_port(provider).is_some_and(|port| lock(port).vocab == Vocab::Exec)
}

/// `net.split` on a port's socket: both halves are live and the server is
/// asked nothing. Allocates nothing.
#[unsafe(export_name = "hirsel_rt_port_split_socket")]
fn split_socket(provider: &Provider, key: u64) {
    if let Some(port) = net_port(provider) {
        let mut p = lock(port);
        if let Some(&id) = p.keys.get(&(key & !3)) {
            p.handles.update(&id, |h| h.write = Some(State::Live));
        }
    }
}

/// `net.join` on a port socket's live halves: whole again, the server asked
/// nothing. False when the halves are not both live.
#[unsafe(export_name = "hirsel_rt_port_join_socket")]
fn join_socket(provider: &Provider, key: u64) -> bool {
    let Some(port) = net_port(provider) else {
        return false;
    };
    let mut p = lock(port);
    let Some(&id) = p.keys.get(&(key & !3)) else {
        return false;
    };
    p.handles.update(&id, |h| {
        let joins =
            h.kind == Kind::Socket && h.state == State::Live && h.write == Some(State::Live);
        if joins {
            h.write = None;
        }
        joins
    }) == Some(true)
}

/// A dropped port socket, half or listener (FAIL-13): queue its `Released`
/// and ready the servers, allocating nothing. Returns whether the caller now
/// holds no part of it, so its key is forgotten.
#[unsafe(export_name = "hirsel_rt_port_release_socket")]
fn release_socket(provider: &Provider, key: u64) -> bool {
    let Some(port) = net_port(provider) else {
        return true;
    };
    let mut p = lock(port);
    let (gone, marked) = p.release_socket(key);
    if marked {
        ready_servers(p);
    }
    gone
}

impl Port {
    /// The port side of `release_socket`: whether the caller now holds no
    /// part of `key`'s socket, and whether a `Released` was queued.
    pub(super) fn release_socket(&mut self, key: u64) -> (bool, bool) {
        if let Some(whole) = &mut self.withdrawn {
            // Withdrawal forgot every key; only a split socket's first half
            // leaves its caller holding the other.
            return (!whole.remove(&(key & !3)), false);
        }
        let Some(&id) = self.keys.get(&(key & !3)) else {
            return (true, false);
        };
        let stamp = self.next_id;
        let Some((marked, gone)) = self.handles.update(&id, |h| {
            let slot = if key & 3 == 2 && h.kind != Kind::PipeWrite {
                h.write.as_mut()
            } else {
                Some(&mut h.state)
            };
            let marked = match slot {
                Some(s) if *s == State::Live => {
                    *s = State::Released(stamp);
                    true
                }
                _ => false,
            };
            let gone = h.state != State::Live && h.write.is_none_or(|w| w != State::Live);
            (marked, gone)
        }) else {
            return (true, false);
        };
        if gone {
            self.keys.remove(&(key & !3));
        }
        if marked {
            self.next_id += 1;
        }
        (gone, marked)
    }
}

/// Register a narrowed grant only on the generation that authorized its parent.
#[unsafe(export_name = "hirsel_rt_port_grant_child")]
fn grant_child(provider: &Provider, parent: u64, child: u64) -> bool {
    if retired(provider) {
        return false;
    }
    let Some(port) = net_port(provider) else {
        return true;
    };
    let mut port = lock(port);
    if !port.admits_grant(parent) {
        return false;
    }
    port.grants.insert(child);
    true
}
#[unsafe(export_name = "hirsel_rt_port_grant_live")]
fn grant_live(provider: &Provider, handle: u64) -> bool {
    !retired(provider) && net_port(provider).is_none_or(|p| lock(p).admits_grant(handle))
}

/// A derived Dir or narrowed grant word lives until its issuing port withdraws.
/// An already committed reply may publish after withdrawal. Its fresh word
/// must immediately resolve to the retired provider.
#[unsafe(export_name = "hirsel_rt_port_track_derived_word")]
fn track_derived_word(
    provider: &Provider,
    handle: u64,
    words: &mut dyn FnMut() -> hirsel_rt_host::host_file::CellWords,
) {
    if let Some(port) = net_port(provider) {
        let mut p = lock(port);
        if p.withdrawn.is_none() && (p.keys.contains_key(&handle) || p.grants.contains(&handle)) {
            p.derived_words.push(words());
        } else {
            drop(p);
            words().retire();
        }
    }
}

#[unsafe(export_name = "hirsel_rt_port_socket_live")]
fn socket_live(provider: &Provider, key: u64) -> bool {
    net_port(provider).is_none_or(|p| lock(p).keys.contains_key(&(key & !3)))
}

/// NET-18 counts belong to the generation that authorized the connect.
#[unsafe(export_name = "hirsel_rt_port_denials")]
fn port_denials(
    provider: &Provider,
    handle: Option<u64>,
    increment: Option<hirsel_rt_host::net::Refusal>,
) -> Option<Result<hirsel_rt_host::net::Counts, ()>> {
    let mut p = lock(net_port(provider)?);
    if handle.is_some_and(|handle| !p.admits_grant(handle)) {
        return Some(Err(()));
    }
    if let Some(refusal) = increment {
        p.denials.record(refusal);
    }
    Some(Ok(p.denials))
}
