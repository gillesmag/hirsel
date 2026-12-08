use super::*;

/// The modelled provider (CAP-5), deterministic so runs can be derived by hand:
/// - `Args` is the run's argument table: each argument a run-owned `String`
///   carrier of capacity 0; the handle's value is not read.
/// - `stdout` and `stderr` writes are captured whole: `written` is the length.
/// - A clock read returns the number of clock reads so far, itself included,
///   both clocks alike: the host clock has started before the run (a law that
///   adds to a read relies on it), and a sleep jumps it to the deadline.
/// - Directory keys pair a pinned directory identity with a single basename.
///   Handles keep their file and independent cursor across namespace changes.
///   Listings snapshot direct entries in the model's deterministic order.
///   File mtime is the model clock at creation or last write. Directory
///   metadata is kind Directory, size and mtime zero. Each node has a stable inode.
///   No model operation introduces symbolic links.
/// - A host `Random` draws SplitMix64 seeded by [`random_seed`] of the
///   entry, so each entry's draws are fixed and differ from another entry's.
///
/// - Nothing is ever cancelled.
#[derive(Default)]
pub(super) struct World {
    pub(super) startup: serving::Startup,
    pub(super) serving: serving::Bindings,
    pub(super) compiler: Option<CompilerGrant>,
    pub(super) launch_target: (u64, u64),
    pub(super) launch: Option<hirsel_core_ids::launch::Metadata>,
    pub(super) args: Vec<u64>,
    pub(super) stdin: std::collections::VecDeque<u8>,
    pub(super) terminals: [bool; 3],
    pub(super) env_patterns: Vec<hirsel_core_net::EnvPatterns>,
    pub(super) env_entries: Vec<(String, u64, Option<u64>)>,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
    pub(super) clock: u64,
    pub(super) nodes: BTreeMap<DirKey, Node>,
    pub(super) directories: u64,
    pub(super) listings: Vec<Option<VecDeque<Vec<u8>>>>,
    pub(super) files: Vec<Option<OpenFile>>,
    pub(super) temporaries: u64,
    pub(super) random: RandomStream,
    pub(super) network: Network,
    pub(super) grant_charges: Vec<(Limit, u64)>,
    /// Each Clock, Random or Process cell's charge by cell, freed when its
    /// limit ends (MEM-24); and the cells so withdrawn.
    pub(super) cell_charges: BTreeMap<usize, (Limit, u64)>,
    pub(super) withdrawn: BTreeSet<usize>,
    /// Secret designations by key; a released one is `None` (TLS-5).
    pub(super) secrets: Vec<Option<EvalSlot>>,
    pub(super) media: Vec<Option<media::Media>>,
    pub(super) agreements:
        Arc<hirsel_core_net::agreement_registry::AgreementRegistry<media::RegistryCharge>>,
    pub(super) agreement_refunds: Arc<Mutex<Vec<Limit>>>,
    pub(super) send_keys: hirsel_core_net::packet_sframe::SendKeys<Limit>,
    /// Each sealed secret's charge, refunded once no designation holds its token.
    pub(super) seals: Vec<(std::sync::Weak<()>, Limit, u64)>,
    /// Each TLS write half: its verified name (none on a server half, TLS-9),
    /// whether a secret send split it, and its channel binding.
    pub(super) tls_writes: BTreeMap<u64, (Option<Name>, bool, hirsel_core_net::scram::Binding)>,
    /// Each live `Hello`'s normalised server name and ALPN offers, by its
    /// socket's key.
    pub(super) tls_hellos: BTreeMap<u64, net::HelloRecord>,
    /// A served `Hello` call's staged name and offers, by its caller task,
    /// from the commit until the caller reads them.
    pub(super) hello_names: BTreeMap<usize, net::HelloRecord>,
    /// A served `Verify` call's client check by its caller task, from issue
    /// until the reply; then the name the server staged, until the caller
    /// reads it (TLS-9).
    pub(super) client_checks: BTreeMap<usize, net::ClientCheck>,
    pub(super) verified_names: BTreeMap<usize, hirsel_core_net::Name>,
    pub(super) next_scram: u64,
    pub(super) scrams: BTreeMap<u64, (Zeroizing<[u8; 32]>, Limit)>,
    pub(super) redactors: BTreeMap<u64, secret_redact::EvalRedactor>,
    pub(super) hse1: BTreeMap<u64, secret_hse1::EvalHse1>,
    /// `provide` cells: cell `i`'s capability and its hand or trigger are both
    /// `CELL_BASE + i` (native hirsel-core-rt `provide`).
    pub(super) cells: Vec<VirtualCell>,
    /// A served Dir's derived handles: handle `PORT_HANDLE + i` is the port
    /// and server id at `i`.
    pub(super) port_handles: BTreeMap<u64, (usize, u64)>,
    pub(super) free_ports: [Vec<usize>; 4],
    pub(super) next_port_word: u64,
    /// Each live port root and narrowed grant names one physical cell slot.
    pub(super) port_grants: BTreeMap<u64, usize>,
    /// NET-18's `not_public` refusals per provider: a served Net's port, or
    /// `None` for the run's own provider. Every Net from one provider shares it.
    pub(super) not_public: BTreeMap<Option<usize>, u64>,
    pub(super) missing_rule: BTreeMap<Option<usize>, (u64, [u64; 5])>,
    /// `net.narrow`'s list in progress, by builder: the parent Net, the rules
    /// read so far, and whether one was invalid (NET-6).
    pub(super) narrowing: BTreeMap<u64, (u64, Vec<hirsel_core_net::GrantRule>, bool)>,
    /// NET-18's `own_address` refusals per served Net's port.
    pub(super) own_address: BTreeMap<Option<usize>, u64>,
    pub(super) exec_grants: BTreeMap<u64, (usize, hirsel_core_net::exec::ExecRules)>,
    pub(super) exec_handles: BTreeMap<u64, Limit>,
    /// A served Net caller's socket and listener keys (direction bits clear):
    /// port, server id and the peer's port, which a handshake's rule checks
    /// (native `provide::Port::keys`, `Files::connected`).
    pub(super) port_keys: BTreeMap<u64, (usize, u64, u16)>,
    /// A datagram retains the rule list of the grant that created it.
    pub(super) datagrams: BTreeMap<u64, DatagramState>,
    pub(super) udp: udp::UdpPorts,
    pub(super) shared: shared::Sets,
    pub(super) next_port_key: u64,
}
pub(super) const CELL_BASE: u64 = 0x80_0000;
pub(super) const SCRAM_BASE: u64 = 1 << 60;
pub(super) const PORT_HANDLE: u64 = 1 << 61;
pub(super) const PORT_GRANT: u64 = 1 << 57;
/// A Served word uses its root grant sequence. A Call packs the slot index
/// and the call ID, which keeps increasing across generations of that slot.
pub(super) const SERVED_BASE: u64 = 1 << 58;
pub(super) const CALL_BASE: u64 = 1 << 62;
/// A served Net caller's keys (native `provide::PORT_KEYS`): clear of the
/// host registry keys.
pub(super) const PORT_KEYS: u64 = 1 << 33;
/// One call on a served port (native `provide::PortCall`). The caller's bytes
/// are copied at issue: they cannot change while it waits, and `payload`
/// answers them only while the call is unsettled, as natively.
pub(super) struct PortCall {
    pub(super) caller: usize,
    pub(super) words: [u64; 11],
    /// The `Op`'s data fields by field number.
    pub(super) fields: Vec<Vec<u8>>,
    /// The caller's carrier that receives the staged reply bytes.
    pub(super) out: Option<u64>,
    pub(super) staged: Vec<u8>,
    pub(super) taken: bool,
    pub(super) held: bool,
    pub(super) answer: Option<Vec<u64>>,
    pub(super) finished: bool,
    /// A SendSecret's Secrets, narrowed to the stream's name at issue.
    pub(super) secret: Option<Vec<EvalSecret>>,
    pub(super) udp: Option<udp::Call>,
    pub(super) requeued_at: Option<u64>,
    pub(super) detached: Option<shared::DetachedOwner>,
}

impl PortCall {
    pub(super) fn new<const N: usize>(caller: usize, words: [u64; N]) -> Self {
        let mut row = [0; 11];
        row[..N].copy_from_slice(&words);
        Self {
            caller,
            words: row,
            fields: Vec::new(),
            out: None,
            staged: Vec::new(),
            taken: false,
            held: false,
            answer: None,
            finished: false,
            secret: None,
            udp: None,
            requeued_at: None,
            detached: None,
        }
    }
}
/// A served object's state (native `provide::State`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PortState {
    Live,
    Closing,
    Released(u64),
    Gone,
}
/// A served object (native `provide::Handle`): kind 0 Dir, 1 File, 2
/// Entries, 3 Socket, 4 Listener; a split socket's read half is `state`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct PortHandle {
    pub(super) kind: u8,
    pub(super) state: PortState,
    pub(super) write: Option<PortState>,
    pub(super) read_only_file: bool,
    pub(super) client_socket: bool,
    /// Made by `Accept`, with its listener's port: a socket `tls.hello` may
    /// read, and whose local port `accept_verified`'s rules hold (TLS-9).
    pub(super) accepted: Option<u16>,
    pub(super) file_mode: u8,
    pub(super) termination: Option<u64>,
}
impl PortHandle {
    pub(super) fn new(kind: u8) -> Self {
        Self {
            kind,
            state: PortState::Live,
            write: None,
            read_only_file: false,
            client_socket: false,
            accepted: None,
            file_mode: 0,
            termination: None,
        }
    }
    pub(super) fn done(&self) -> bool {
        self.state == PortState::Gone && self.write.is_none_or(|w| w == PortState::Gone)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Vocab {
    Stream,
    Dir,
    Net,
    Exec,
}
pub(super) enum Queued {
    Call(u64),
    Released(u64, bool),
}
pub(super) const NET_RELEASED: u64 = 8;
pub(super) const NET_UNIX_CONNECT: u64 = 9;
pub(super) const NET_UNIX_LISTEN: u64 = 10;
pub(super) const NET_UNIX_ACCEPT: u64 = 11;
pub(super) const NET_DATAGRAM_OPEN: u64 = 12;
pub(super) const NET_DATAGRAM_BIND: u64 = 13;
pub(super) const NET_DATAGRAM_CONNECT: u64 = 14;
pub(super) const NET_DATAGRAM_SEND: u64 = 15;
pub(super) const NET_DATAGRAM_SEND_TO: u64 = 16;
pub(super) const NET_DATAGRAM_RECV: u64 = 17;
pub(super) const NET_READY: u64 = 18;
pub(super) const NET_LOCAL_ADDR: u64 = 19;
pub(super) const NET_PEER_ADDR: u64 = 20;
/// After the UDP variants (21 to 25): TLS-9's server handshake.
pub(super) const NET_HELLO: u64 = 26;
pub(super) const NET_SERVE: u64 = 27;
pub(super) const NET_VERIFY: u64 = 28;
pub(super) const NET_PRESENT: u64 = 30;
pub(super) const PORT_SOCKET: u8 = 3;
pub(super) const PORT_UNIX_SOCKET: u8 = 5;
pub(super) const PORT_UNIX_LISTENER: u8 = 6;
pub(super) const PORT_DATAGRAM: u8 = 7;
pub(super) const PORT_PROC: u8 = 8;
pub(super) const PORT_PIPE_READ: u8 = 9;
pub(super) const PORT_PIPE_WRITE: u8 = 10;

#[derive(Clone, Copy)]
pub(super) struct DatagramState {
    pub(super) grant: u64,
    pub(super) bound: bool,
    pub(super) connected: bool,
}
pub(super) fn is_notice(vocab: Vocab, op: u64) -> bool {
    match vocab {
        Vocab::Stream => false,
        Vocab::Dir => op == DirOp::Released.word(),
        Vocab::Net => op == NET_RELEASED,
        Vocab::Exec => op == exec::RELEASED,
    }
}
pub(super) const HANDLE_ROOM: u64 = 32;
pub(super) enum VirtualCell {
    Clock {
        mono: u64,
        boot: u64,
        wall: u64,
        /// Tasks waiting on a deadline of this clock, in registration order.
        timers: Vec<(u64, usize)>,
        /// Tasks waiting on this clock's wall time, as `timers`.
        wall_timers: Vec<(u64, usize)>,
        /// Tasks in `clock.idle`, whether quiescence has woken each, and
        /// whether it is an `idle_armed` wait, woken only while a deadline is waited on.
        idle: Vec<(usize, bool, bool)>,
    },
    Random(RandomStream),
    Process {
        stopped: bool,
        waiters: Vec<usize>,
    },
    Port {
        first_call: u64,
        vocab: Vocab,
        /// A stream port's terminal size word (`cols | rows << 16`); zero is no terminal.
        size: u64,
        sealed: bool,
        /// The order of calls and Released notices.
        next: u64,
        calls: BTreeMap<u64, PortCall>,
        /// Tasks in `next`, and whether quiescence answered each None.
        servers: Vec<(usize, bool)>,
        handles: BTreeMap<u64, PortHandle>,
        room: u64,
        used: u64,
    },
}
/// A deadline on the host model's clock or on a virtual clock's own timers.
#[derive(Clone, Copy)]
pub(super) enum Due {
    Host(u64),
    Cell(usize, u64),
}
#[derive(Clone)]
pub(super) struct EvalSecret {
    pub(super) opaque: bool,
    pub(super) policy: SecretPolicy,
    pub(super) bytes: Arc<SecretBytes>,
    pub(super) import: Option<Arc<hirsel_core_net::ImportSpend>>,
    /// The seal's token, shared by every designation of the bytes.
    pub(super) seal: Arc<()>,
}

pub(super) struct EvalSlot {
    pub(super) secret: EvalSecret,
    pub(super) holders: u64,
    pub(super) charge: (Limit, u64),
}

pub(super) type DirKey = (u64, Vec<u8>);

pub(super) enum Node {
    File(Arc<Mutex<ModelFile>>),
    Dir(u64),
}
/// The model host's largest block: an admitted allocation above it stops the run.
pub(super) const HOST_BYTES: u64 = 1 << 32;
pub(super) const FILE_BASE: u64 = 0x50_0000;
pub(super) const DIR_BASE: u64 = 0x60_0000;
pub(super) const LISTING_HANDLE: u64 = 1 << 63;

pub(super) const NOT_FOUND: u64 = 1;
pub(super) const DENIED: u64 = 2;
pub(super) const EXISTS: u64 = 3;
pub(super) const CLOSED: u64 = 4;
pub(super) const OTHER: u64 = 5;

/// The seed of an entry's host `Random`: the first eight bytes, little-endian,
/// of H("hirsel.eval-random.v1", the entry's definition path).
pub(super) fn random_seed(m: &Module, f: FuncId) -> u64 {
    let function = &m.functions[f.index()];
    let definition = m.instances[function.instance.index()]
        .definition
        .to_string();
    let hash =
        hirsel_core_ids::ContentHash::of_parts("hirsel.eval-random.v1", [definition.as_bytes()]);
    u64::from_le_bytes(hash.0[..8].try_into().expect("eight bytes"))
}

impl World {
    pub(super) fn new_file(&mut self, key: DirKey) -> Arc<Mutex<ModelFile>> {
        let file = Arc::new(Mutex::new(ModelFile {
            // File and directory inodes have separate ranges.
            inode: self.files.len() as u64 | (1 << 63),
            modified_ns: self.clock.min(i64::MAX as u64),
            ..ModelFile::default()
        }));
        self.nodes.insert(key, Node::File(Arc::clone(&file)));
        file
    }

    pub(super) fn new_dir(&mut self, key: DirKey) -> u64 {
        let dir = DIR_BASE + self.directories;
        self.directories += 1;
        self.nodes.insert(key, Node::Dir(dir));
        dir
    }

    pub(super) fn dir_key(&self, mut dir: u64, path: &[u8]) -> Result<DirKey, (u64, u64)> {
        dir &= !DIR_READ_ONLY;
        let parts = path.split(|&b| b == b'/');
        for part in parts.clone() {
            if part.is_empty() || matches!(part, b"." | b"..") || part.contains(&0) {
                return Err((DENIED, 0));
            }
            if part.len() > hirsel_core_ids::dir_port::ENTRY_NAME_MAX {
                return Err((OTHER, 36)); // ENAMETOOLONG
            }
        }
        let mut parts = parts.peekable();
        while let Some(part) = parts.next() {
            let key = (dir, part.to_vec());
            if parts.peek().is_none() {
                return Ok(key);
            }
            dir = match self.nodes.get(&key) {
                Some(Node::Dir(dir)) => *dir,
                Some(Node::File(_)) => return Err((OTHER, 20)), // ENOTDIR
                None => return Err((NOT_FOUND, 0)),
            };
        }
        unreachable!("split always supplies a final component")
    }

    pub(super) fn find_dir(&self, dir: u64, path: &[u8]) -> Result<u64, (u64, u64)> {
        let key = self.dir_key(dir, path).map_err(|error| {
            if error == (OTHER, 20) {
                (DENIED, 0)
            } else {
                error
            }
        })?;
        match self.nodes.get(&key) {
            Some(Node::Dir(dir)) => Ok(*dir),
            Some(Node::File(_)) => Err((DENIED, 0)),
            None => Err((NOT_FOUND, 0)),
        }
    }

    pub(super) fn children(&self, dir: u64) -> impl Iterator<Item = (&DirKey, &Node)> {
        let dir = dir & !DIR_READ_ONLY;
        self.nodes
            .range((dir, Vec::new())..)
            .take_while(move |((id, _), _)| *id == dir)
    }

    pub(super) fn remove_children(&mut self, dir: u64) {
        let mut directories = vec![dir];
        while let Some(dir) = directories.pop() {
            let names: Vec<_> = self.children(dir).map(|(key, _)| key.clone()).collect();
            for key in names {
                if let Some(Node::Dir(child)) = self.nodes.remove(&key) {
                    directories.push(child);
                }
            }
        }
    }
}
