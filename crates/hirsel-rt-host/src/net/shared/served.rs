//! NET-20 on a served Net. A served socket has no descriptor to poll: its
//! server answers calls. A member's call waits on the port with no task
//! behind it, on storage the shared receive owns, and the server's reply is
//! its one completion. A read half keeps a `Ready` call while it is idle and
//! a `Recv` call once the server said there is something; a lent write half
//! keeps the `Send` of the bytes a blocked send gave it.
//!
//! A port's server answers a replay as it answered the recording, so none of
//! this passes the replay point: only the note's publication does.
use super::*;
use hirsel_rt_kernel::readiness::Readies;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// The most bytes one pending `Send` or `Recv` holds.
const ROOM: usize = 64 * 1024;

/// A detached call's token: never an operation's, so no task is readied.
const DETACHED: u64 = 1 << 63;
static TOKENS: AtomicU64 = AtomicU64::new(1);

/// Where a port leaves the tokens of the detached calls it settled, from
/// whichever thread its server runs on.
pub struct Completions {
    done: Mutex<Vec<u64>>,
    readies: Readies,
}

impl Completions {
    /// The call `token` settled: its shared receive's scheduler looks again.
    pub fn complete(&self, token: u64) {
        self.done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(token);
        self.readies.notify();
    }
}

/// A token no operation and no other detached call has.
pub(super) fn token() -> u64 {
    DETACHED | TOKENS.fetch_add(1, Ordering::Relaxed)
}

/// One detached call and everything its request borrows, at one address
/// from issue until its answer is collected.
pub(super) struct Call {
    network: NetworkRequest,
    request: Request,
    tail: Buffer,
    bytes: Vec<u8>,
    provider: Provider,
    token: u64,
}

impl Call {
    /// The settled call's answer.
    fn collect(self: Box<Self>) -> Outcome {
        // SAFETY: the request has stayed at this address since issue.
        unsafe { crate::port::detached_collect(&self.provider, &self.request, self.token, false) }
            .unwrap_or(RESET)
    }

    /// End a call whose member left: a later reply is the server's to lose.
    fn withdraw(self: Box<Self>) {
        // SAFETY: as `collect`.
        unsafe { crate::port::detached_collect(&self.provider, &self.request, self.token, true) };
    }
}

enum Read {
    /// A `Ready` call is with the server.
    Waiting(Box<Call>),
    /// The server said a receive would not wait.
    Readable,
    /// A `Recv` call is with the server.
    Receiving(Box<Call>),
    /// Received bytes from this offset on are still to take.
    Holding(Box<Call>, usize),
    Ended,
    Failed(Outcome),
    Done,
}

pub(super) struct Reader {
    provider: Provider,
    state: Read,
}

pub(super) struct Sender {
    provider: Provider,
    pending: Option<Box<Call>>,
    failed: Option<Outcome>,
}

/// A set's served members' calls and what they completed.
pub(super) struct Served {
    done: Arc<Completions>,
    /// Each pending call's member: whether it is a writer, and its name.
    calls: BTreeMap<u64, (bool, u64)>,
    /// Read members with something to take, in completion order.
    readable: VecDeque<u64>,
    /// Owed wakes: a writer's name and the bytes its send committed.
    woken: VecDeque<(u64, u64)>,
}

impl Served {
    /// # Safety
    /// A task is running.
    pub(super) unsafe fn new() -> Self {
        #[expect(clippy::expect_used, reason = "the caller promises a running task")]
        let readies =
            hirsel_rt_kernel::tasks::run_readies().expect("a shared receive is opened by a task");
        Self {
            done: Arc::new(Completions {
                done: Mutex::new(Vec::new()),
                readies,
            }),
            calls: BTreeMap::new(),
            readable: VecDeque::new(),
            woken: VecDeque::new(),
        }
    }

    pub(super) fn completions(&self) -> Arc<Completions> {
        self.done.clone()
    }

    /// Whether a take or a wake would find something.
    pub(super) fn pending(&self) -> bool {
        !self.readable.is_empty() || !self.woken.is_empty()
    }

    /// Queue `op` on `key`'s port for the member `owner`. `bytes` are a
    /// send's bytes or a receive's room. Err ends it at once.
    unsafe fn issue(
        &mut self,
        files: *mut host_file::Files,
        provider: Provider,
        op: u8,
        key: u64,
        mut bytes: Vec<u8>,
        owner: (bool, u64),
    ) -> Result<Box<Call>, Outcome> {
        let token = token();
        let buffer = Buffer {
            data: bytes.as_mut_ptr(),
            len: if op == SEND_PAIR { bytes.len() } else { 0 },
            capacity: bytes.len(),
        };
        // SAFETY: the run pins its files.
        let mut call = unsafe {
            Box::new(Call {
                network: NetworkRequest {
                    send_tail: ptr::null(),
                    address: Address::default(),
                    sockets: &raw mut (*files).sockets,
                    until: None,
                    backlog: 0,
                    connecting: None,
                    denial: None,
                    public: false,
                    direction: (key & 3) as u8,
                    os: &crate::os_net::OPERATIONS,
                    tls: &raw mut (*files).tls_sessions,
                    tls_send_pending: false,
                    max_receive: bytes.len() as u64,
                },
                request: Request {
                    operation: op,
                    mode: 0,
                    handle: key,
                    path: ptr::null(),
                    path_len: size_of::<NetworkRequest>(),
                    buffer,
                    site: 0,
                },
                tail: empty_buffer(),
                bytes,
                provider,
                token,
            })
        };
        call.network.send_tail = &raw const call.tail;
        call.request.path = (&raw const call.network).cast();
        // SAFETY: the box keeps the request and what it borrows in place
        // until the call is collected.
        match unsafe { crate::port::detach(&provider, &raw mut call.request, token, &self.done) } {
            None => {
                self.calls.insert(token, owner);
                Ok(call)
            }
            Some(outcome) => Err(outcome),
        }
    }

    /// Revoke an oversized pending receive before new bytes can reach it.
    /// A reply that won the port lock already committed its bytes.
    pub(super) fn credit(&mut self, name: u64, reader: &mut Reader, old: u64, credit: u64) {
        let revoke =
            matches!(&reader.state, Read::Receiving(call) if call.bytes.len() as u64 > credit);
        if revoke {
            #[expect(
                clippy::unreachable,
                reason = "revoke matched Read::Receiving just above"
            )]
            let Read::Receiving(call) = std::mem::replace(&mut reader.state, Read::Done) else {
                unreachable!()
            };
            self.calls.remove(&call.token);
            reader.state = call.received(true);
        }
        if credit == 0 {
            self.readable.retain(|&key| key != name);
        } else if (old == 0 || revoke)
            && matches!(
                reader.state,
                Read::Readable | Read::Holding(..) | Read::Ended | Read::Failed(_)
            )
        {
            self.readable.push_back(name);
        }
    }

    fn forget(&mut self, call: Option<Box<Call>>) {
        if let Some(call) = call {
            self.calls.remove(&call.token);
            call.withdraw();
        }
    }
}

fn ok(outcome: Outcome) -> bool {
    outcome.error == IoError::OK && outcome.status == 0
}

/// A served stream socket's half of direction `direction`, with its port.
pub(super) unsafe fn half(
    context: *mut Context,
    files: *mut host_file::Files,
    half: u64,
    direction: u64,
) -> Option<Provider> {
    // SAFETY: the task pins its run's files.
    unsafe {
        let provider = served_socket(context, half)?;
        (half & 3 == direction
            && !crate::port::exec_port(&provider)
            && !(*files).datagrams.contains_key(&half))
        .then_some(provider)
    }
}

/// Drop a served half the set held, as its own drop would.
pub(super) unsafe fn release(files: *mut host_file::Files, provider: &Provider, key: u64) {
    // SAFETY: the set owned this half; the run pins its files.
    unsafe {
        let gone = crate::port::release_socket(provider, key);
        if key & 3 == 2 {
            (*files).tls_writes.remove(&(key & !3));
        }
        if gone {
            (*files).unix_served.remove(&(key & !3));
            (*files).tcp_routes.remove(&(key & !3));
        }
    }
}

impl Set {
    /// A served read half joins as `name`, asking its server when a receive
    /// would not wait.
    pub(super) unsafe fn add_served(
        &mut self,
        provider: Provider,
        half: u64,
        name: u64,
    ) -> Result<Reader, Outcome> {
        // SAFETY: the run pins its files.
        let call = unsafe {
            self.served.issue(
                self.files,
                provider,
                RECV_READY,
                half,
                Vec::new(),
                (false, name),
            )
        }?;
        Ok(Reader {
            provider,
            state: Read::Waiting(call),
        })
    }

    pub(super) fn lend_served(provider: Provider) -> Sender {
        Sender {
            provider,
            pending: None,
            failed: None,
        }
    }

    /// A served member leaves: its pending call ends, with its storage, and
    /// nothing queued under its name stays for a later member of that name.
    pub(super) unsafe fn remove_served_reader(&mut self, name: u64, carrier: u64, reader: Reader) {
        self.served.readable.retain(|&queued| queued != name);
        match reader.state {
            Read::Waiting(call) | Read::Receiving(call) => self.served.forget(Some(call)),
            _ => {}
        }
        // SAFETY: the set owned the half.
        unsafe { release(self.files, &reader.provider, carrier) };
    }

    pub(super) unsafe fn remove_served_writer(&mut self, name: u64, carrier: u64, sender: Sender) {
        self.served.woken.retain(|&(queued, _)| queued != name);
        self.served.forget(sender.pending);
        // SAFETY: the set owned the half.
        unsafe { release(self.files, &sender.provider, carrier) };
    }

    /// Hand each settled call's answer to its member. A token no member
    /// holds is a local wake's or a removed member's.
    pub(super) fn settle_served(&mut self) {
        let tokens = std::mem::take(
            &mut *self
                .served
                .done
                .done
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        for token in tokens {
            let Some((writer, name)) = self.served.calls.remove(&token) else {
                self.local.completed(token);
                continue;
            };
            if writer {
                let Some(sender) = self
                    .writers
                    .get_mut(&name)
                    .and_then(|writer| writer.served.as_mut())
                else {
                    continue;
                };
                let Some(call) = sender.pending.take() else {
                    continue;
                };
                let outcome = call.collect();
                let committed = if ok(outcome) {
                    outcome.value
                } else {
                    sender.failed = Some(outcome);
                    0
                };
                self.served.woken.push_back((name, committed));
                continue;
            }
            let Some(member) = self.members.get_mut(&name) else {
                continue;
            };
            let Some(reader) = member.served.as_mut() else {
                continue;
            };
            reader.state = match std::mem::replace(&mut reader.state, Read::Done) {
                Read::Waiting(call) => match call.collect() {
                    outcome if ok(outcome) => Read::Readable,
                    outcome => Read::Failed(outcome),
                },
                Read::Receiving(call) => call.received(false),
                state => state,
            };
            if member.credit != Some(0) {
                self.served.readable.push_back(name);
            }
        }
    }

    /// The next piece a served member has, if any.
    pub(super) unsafe fn take_served(&mut self, out: &mut [u8]) -> Option<SharedTaken> {
        self.settle_served();
        while let Some(name) = self.served.readable.pop_front() {
            let Some(member) = self.members.get_mut(&name) else {
                continue;
            };
            let room = out.len().min(member.credit.unwrap_or(u64::MAX) as usize);
            debug_assert!(room > 0);
            let carrier = member.carrier;
            let Some(reader) = member.served.as_mut() else {
                continue;
            };
            let provider = reader.provider;
            match std::mem::replace(&mut reader.state, Read::Done) {
                Read::Readable => {
                    let room = vec![0; room.min(ROOM)];
                    // SAFETY: the run pins its files.
                    let issued = unsafe {
                        self.served.issue(
                            self.files,
                            provider,
                            RECV_BOUNDED,
                            carrier,
                            room,
                            (false, name),
                        )
                    };
                    match issued {
                        Ok(call) => reader.state = Read::Receiving(call),
                        Err(outcome) => {
                            return Some(SharedTaken::Failed {
                                key: name,
                                errno: pack(outcome) as i32,
                            });
                        }
                    }
                }
                Read::Holding(call, at) => {
                    let len = (call.bytes.len() - at).min(room);
                    out[..len].copy_from_slice(&call.bytes[at..at + len]);
                    if at + len < call.bytes.len() {
                        reader.state = Read::Holding(call, at + len);
                        self.served.readable.push_front(name);
                    } else {
                        drop(call);
                        // SAFETY: the run pins its files.
                        let issued = unsafe {
                            self.served.issue(
                                self.files,
                                provider,
                                RECV_READY,
                                carrier,
                                Vec::new(),
                                (false, name),
                            )
                        };
                        match issued {
                            Ok(call) => reader.state = Read::Waiting(call),
                            Err(outcome) => {
                                reader.state = Read::Failed(outcome);
                                self.served.readable.push_back(name);
                            }
                        }
                    }
                    return Some(SharedTaken::Bytes { key: name, len });
                }
                Read::Ended => return Some(SharedTaken::Ended { key: name }),
                Read::Failed(outcome) => {
                    return Some(SharedTaken::Failed {
                        key: name,
                        errno: pack(outcome) as i32,
                    });
                }
                state => reader.state = state,
            }
        }
        None
    }

    /// A send on the served lent half `name`: its bytes go to the server on
    /// the set's own storage, and the reply is the half's wake.
    ///
    /// If a previous send is still unsettled with the server, withdraw it under
    /// the port lock before deciding this call: two empty buffers clear the
    /// blocked send (`Committed(0)`), and non-empty bytes replace it with a new
    /// `SEND_PAIR`. If the server already committed the previous send, preserve
    /// that wake for `shared_writable` without issuing a replacement.
    pub(super) unsafe fn send_served(
        &mut self,
        name: u64,
        whole: bool,
        prefix: &[u8],
        tail: &[u8],
    ) -> Answer {
        self.settle_served();
        let Some(writer) = self.writers.get_mut(&name) else {
            return Answer::Failed(crate::os_net::error(libc::ENOENT));
        };
        let carrier = writer.carrier;
        let Some(sender) = writer.served.as_mut() else {
            return Answer::Failed(crate::os_net::error(libc::ENOENT));
        };
        if whole {
            return Answer::Failed(crate::os_net::error(libc::EINVAL));
        }
        if let Some(outcome) = sender.failed {
            return Answer::Failed(outcome);
        }
        if writer.blocked {
            let Some(call) = sender.pending.take() else {
                return Answer::Blocked;
            };
            self.served.calls.remove(&call.token);
            // SAFETY: the call pins its request through collection.
            if let Some(outcome) = unsafe {
                crate::port::detached_collect(&call.provider, &call.request, call.token, true)
            } {
                let committed = if ok(outcome) {
                    outcome.value
                } else {
                    sender.failed = Some(outcome);
                    0
                };
                self.served.woken.push_back((name, committed));
                return if let Some(failed) = sender.failed {
                    Answer::Failed(failed)
                } else {
                    Answer::Blocked
                };
            }
            writer.blocked = false;
        }
        if prefix.is_empty() && tail.is_empty() {
            return Answer::Committed(0);
        }
        let mut bytes = Vec::with_capacity((prefix.len() + tail.len()).min(ROOM));
        bytes.extend_from_slice(&prefix[..prefix.len().min(ROOM)]);
        bytes.extend_from_slice(&tail[..tail.len().min(ROOM - bytes.len())]);
        let provider = sender.provider;
        // SAFETY: the run pins its files.
        let issued = unsafe {
            self.served.issue(
                self.files,
                provider,
                SEND_PAIR,
                carrier,
                bytes,
                (true, name),
            )
        };
        match issued {
            Ok(call) => {
                sender.pending = Some(call);
                Answer::Blocked
            }
            Err(outcome) => Answer::Failed(outcome),
        }
    }

    /// The next owed wake of a served lent half, with what its send committed.
    pub(super) fn woke_served(&mut self) -> Option<(u64, u64)> {
        self.settle_served();
        let (name, committed) = self.served.woken.pop_front()?;
        if let Some(writer) = self.writers.get_mut(&name) {
            writer.blocked = false;
        }
        Some((name, committed))
    }
}

impl Call {
    /// Collect or withdraw under the port lock before reading its buffer.
    fn received(mut self: Box<Self>, withdraw: bool) -> Read {
        // SAFETY: the call pins its request through collection.
        let outcome = unsafe {
            crate::port::detached_collect(&self.provider, &self.request, self.token, withdraw)
        };
        match outcome {
            None if withdraw => Read::Readable,
            None => Read::Failed(RESET),
            Some(outcome) if !ok(outcome) => Read::Failed(outcome),
            Some(_) if self.request.buffer.len == 0 => Read::Ended,
            Some(_) => {
                self.bytes.truncate(self.request.buffer.len);
                Read::Holding(self, 0)
            }
        }
    }
}
