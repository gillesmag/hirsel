//! Provider-aware ownership of mechanical files and listings. The carrier is a u64
//! run-local key; provider metadata is private and never read inline by emitters.
use crate::provider::*;
use hirsel_rt_kernel::{Context, installed::Installed, provider::*};
use std::{
    collections::BTreeMap,
    ptr,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
};

mod served;
mod slots;
pub use slots::LazyMap;
use slots::Slots;

#[derive(Clone, Copy)]
struct File {
    provider: Provider,
    handle: u64,
    mode: u8,
    read_only_dir: bool,
    close_op: u8,
}
// SAFETY: transferring the opaque callback descriptor does not access its
// state. The runtime invokes it under the run's provider calling contract.
unsafe impl Send for File {}
// SAFETY: sharing this immutable descriptor grants no access to its state.
unsafe impl Sync for File {}

pub const DYNAMIC_GRANT: u64 = 1 << 63;
/// A tape's Args vector, pinned for the lifetime of the run.
#[cfg(feature = "record")]
struct Vector {
    _bytes: Vec<Vec<u8>>,
    views: Vec<Buffer>,
}

// SAFETY: the views point into the vector's own heap allocations. Moving
// the owning entry between workers leaves the bytes and views in place.
#[cfg(feature = "record")]
unsafe impl Send for Vector {}

/// A stream grant's terminal: none, the descriptor behind its provider, or a
/// virtual port's fixed word (bit 32 over `cols | rows << 16`, never zero).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Terminal {
    No,
    Live,
    Fixed(u64),
}

impl Terminal {
    /// A virtual stream's terminal from its word (`provide.size_word`): zero is
    /// not a terminal; otherwise bit 32 is set over `cols | rows << 16`.
    pub fn fixed(size: u64) -> Self {
        if size == 0 {
            Self::No
        } else {
            Self::Fixed(size)
        }
    }
    pub fn of(live: bool) -> Self {
        if live { Self::Live } else { Self::No }
    }
}

struct DynamicGrant {
    provider: Provider,
    handle: u64,
    terminal: Terminal,
}

#[derive(Clone, Copy)]
pub struct ResolvedGrant {
    pub provider: *const Provider,
    pub handle: u64,
    pub(crate) terminal: Option<Terminal>,
}

const RETIRED_GRANT: ResolvedGrant = ResolvedGrant {
    provider: &RETIRED.0,
    handle: crate::provider::PORT_ROOT,
    terminal: None,
};

type GrantLookup = unsafe fn(*const Context, u64) -> ResolvedGrant;
static GRANT_LOOKUP: OnceLock<GrantLookup> = OnceLock::new();

/// Only grant publishers install the resolver. Direct entry grants need no
/// dependency on virtual providers or the helper's descriptor registry.
fn install_grant_lookup() {
    GRANT_LOOKUP.get_or_init(|| {
        |context, handle| {
            // SAFETY: a live context owns its file registry or its Unit's slot.
            unsafe { (*files(context)).registry.resolve_grant(handle) }
        }
    });
}

/// # Safety
/// The context is live and owns the dynamic grant's registry.
pub(crate) unsafe fn resolve_grant(context: *const Context, handle: u64) -> ResolvedGrant {
    GRANT_LOOKUP.get().map_or(RETIRED_GRANT, |lookup| {
        // SAFETY: the caller supplies the live context.
        unsafe { lookup(context, handle) }
    })
}

// SAFETY: the provider descriptor is immutable and its state is only accessed
// under the run's provider calling contract.
unsafe impl Send for DynamicGrant {}
unsafe impl Sync for DynamicGrant {}

#[derive(Default)]
struct Entries {
    live: Option<Resources>,
}

#[derive(Default)]
struct Designations {
    next: u64,
    grants: BTreeMap<u64, Arc<DynamicGrant>>,
    #[cfg(feature = "record")]
    vectors: BTreeMap<u64, Vector>,
}

/// Install cleanup together with the first owned resource. A run that never
/// publishes this kind carries neither its close path nor its slot destructor.
struct Resources {
    files: Installed<Slots>,
    close: unsafe fn(&mut Slots, *mut Context),
}

impl Resources {
    fn new() -> Self {
        Self {
            files: Installed::new(Slots::default()),
            close: close_files,
        }
    }

    unsafe fn close(&mut self, context: *mut Context) {
        // SAFETY: the run owns the registry and pins the context through cleanup.
        unsafe { (self.close)(&mut self.files, context) }
    }
}

fn next_id(next: &mut u64) -> Result<u64, hirsel_rt_kernel::run_stop::Stop> {
    *next += 1;
    if *next == hirsel_core_ids::host_op::DIR_READ_ONLY {
        return Err(hirsel_rt_kernel::run_stop::Stop::from_static(
            b"HostHandles",
        ));
    }
    Ok(*next)
}

/// Cells hold weak references to these registries. The first published
/// designation owns the table and its destructor through run teardown.
#[derive(Default)]
struct SharedTable<T>(OnceLock<Installed<Arc<Mutex<T>>>>);

impl<T: Default> SharedTable<T> {
    fn publish(&self) -> std::sync::MutexGuard<'_, T> {
        self.0
            .get_or_init(|| Installed::new(Arc::default()))
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn existing(&self) -> Option<std::sync::MutexGuard<'_, T>> {
        Some(self.0.get()?.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn weak(&self) -> Weak<Mutex<T>> {
        self.0
            .get()
            .map_or_else(Weak::new, |table| Arc::downgrade(table))
    }
}

#[derive(Default)]
pub struct Registry {
    owned: SharedTable<Entries>,
    run: Arc<RunGrants>,
    /// A recorded helper's own designation of each capability its entry
    /// holds: the word, then its cell's provider and handle there, so its
    /// operations reach its own stream (docs/recording.md, "Unit recordings").
    /// The provider is a tape cell's, pinned for the process, by address.
    #[cfg(feature = "record")]
    unit_grants: BTreeMap<u64, (usize, u64)>,
}

/// A generation's published words. Registry keys are monotonic within each
/// registry. A returned or moved held word may already have left its owner.
pub struct CellWords {
    grants: Weak<Mutex<Designations>>,
    owned: Weak<Mutex<Entries>>,
    grant: u64,
    held: u64,
}

impl CellWords {
    pub fn retire(self) {
        if let Some(grants) = self.grants.upgrade() {
            grants
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .grants
                .remove(&self.grant);
        }
        if self.held != 0
            && let Some(owned) = self.owned.upgrade()
            && let Some(live) = owned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .live
                .as_mut()
        {
            live.files.take(self.held);
        }
    }
}

/// What a retired hand or trigger key designates (MEM-24).
const RETIRED_FILE: File = File {
    provider: RETIRED.0,
    handle: 0,
    mode: 0,
    read_only_dir: false,
    close_op: CLOSE,
};

/// Capability storage pinned from the first narrowing through run close.
pub(crate) struct Narrowed<T>(Mutex<Option<Installed<Vec<T>>>>);

impl<T> Default for Narrowed<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T> Narrowed<T> {
    pub(crate) fn push(&self, value: T) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| Installed::new(Vec::new()))
            .push(value);
    }

    fn clear(&mut self) {
        self.0
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }
}

/// Run-wide designations and their backing storage. Secret slots are released by
/// their last holder (TLS-5); the rest live through the run.
#[derive(Default)]
pub struct RunGrants {
    designations: SharedTable<Designations>,
    pub(crate) net_grants: Narrowed<crate::net::Grant>,
    /// The UDP rules cache, socket ledger and waiters, built by the run's first UDP
    /// socket, so a run without UDP carries none of their code.
    pub(crate) udp: OnceLock<Box<dyn RunPart>>,
    pub(crate) tls: OnceLock<Box<dyn RunPart>>,
    pub(crate) exec_grants: Narrowed<crate::exec::NarrowedGrant>,
    pub(crate) env_grants: Narrowed<crate::env::Grant>,
    pub(crate) places_grants: Narrowed<crate::places::Grant>,
    secrets: OnceLock<Box<dyn RunPart>>,
    /// Live media charges and key-share agreements, built by the run's first
    /// media resource (`media::run_state`).
    pub(crate) media: OnceLock<Box<dyn RunPart>>,
    pub cells: OnceLock<Box<dyn hirsel_rt_kernel::cell::CellState>>,
    pub next_port_key: std::sync::atomic::AtomicU64,
    pub(crate) denials: crate::net::Denials,
    /// The kind of each `Env` and `Cred` word, whose registry handle is the
    /// run's own grant (an `Env` or a `cred::Granted`), not a tape handle.
    #[cfg(feature = "record")]
    pub host_grants: Mutex<BTreeMap<u64, u8>>,
    /// Each `Cred` grant a receiving unit bound to its own ordinal when the
    /// capability crossed into it, pinned for the run.
    #[cfg(feature = "record")]
    pub unit_creds: Mutex<Vec<Box<crate::cred::Granted>>>,
    /// The rules of each `Net` that arrived in a value on replay, pinned for
    /// the run: its operations read them as a recorded Net reads its source's.
    #[cfg(feature = "record")]
    pub unit_net_rules: Mutex<Vec<crate::net::RulesStorage>>,
    /// Per-run `SimWorld` reference pinned across all Units under `--sim` (P1 §2.2).
    #[cfg(feature = "sim-world")]
    pub sim_world: OnceLock<Arc<dyn std::any::Any + Send + Sync>>,
}

impl RunGrants {
    pub fn secrets(&self) -> &Mutex<crate::secret::Secrets> {
        run_part(&self.secrets)
    }

    pub(crate) fn hand_over(
        &self,
        payer: hirsel_rt_kernel::funding::Payer,
    ) -> hirsel_rt_kernel::funding::charge::HandedOver {
        let mut charges = self
            .secrets
            .get()
            .map_or_else(Vec::new, |part| part.hand_over(payer));
        for part in [&self.udp, &self.media] {
            if let Some(part) = part.get() {
                charges.extend(part.hand_over(payer));
            }
        }
        charges
    }
}

/// Run state a feature builds on first use. Hand-over reaches it through its
/// vtable, which only the code that builds it names.
pub(crate) trait RunPart: std::any::Any + Send + Sync {
    /// Hand the payer's outstanding charges over (TLS-5) and refund them.
    fn hand_over(
        &self,
        payer: hirsel_rt_kernel::funding::Payer,
    ) -> hirsel_rt_kernel::funding::charge::HandedOver;
}

/// The run part in `slot`, built on first use.
pub(crate) fn run_part<T: RunPart + Default>(slot: &OnceLock<Box<dyn RunPart>>) -> &T {
    let part: &dyn std::any::Any = &**slot.get_or_init(|| Box::new(T::default()));
    #[expect(clippy::unwrap_used, reason = "a slot holds one part type")]
    let part = part.downcast_ref().unwrap();
    part
}

// SAFETY: the tables use mutexes and pin the storage behind each designation.
// Outstanding charges pin their payer slots. Refunds can settle from any unit.
unsafe impl Send for RunGrants {}
// SAFETY: table mutation is synchronized. The run retains the storage until
// every unit has stopped using its designations.
unsafe impl Sync for RunGrants {}

pub(crate) type TlsSessions = LazyMap<Box<dyn crate::net::SecureStream>>;

#[repr(C)]
pub struct Files {
    pub sockets: hirsel_rt_reactor::Sockets,
    pub(crate) compiler_inputs: LazyMap<Box<crate::host::compiler::StagedCall>>,
    pub(crate) udp_sockets: LazyMap<crate::udp_net::Resource>,
    pub(crate) datagrams: LazyMap<crate::unix_net::Datagram>,
    pub(crate) exec_pipes: LazyMap<crate::exec_runtime::HandleCharge>,
    pub(crate) unix_served: LazyMap<Provider>,
    pub tcp_routes: LazyMap<crate::net::TcpRoute>,
    pub tls_sessions: TlsSessions,
    #[cfg(feature = "record")]
    pub net_tape: Option<crate::net::SocketTape>,
    #[cfg(feature = "record")]
    pub secret_mac_tape: Option<crate::secret::sink::MacTape>,
    #[cfg(feature = "record")]
    pub managed_startup: bool,
    #[cfg(feature = "record")]
    pub managed_control: (u64, u64),
    #[cfg(feature = "record")]
    pub managed_front: Option<(
        std::sync::Arc<dyn std::any::Any + Send + Sync>,
        Option<std::os::fd::OwnedFd>,
    )>,
    pub(crate) tls_writes: LazyMap<crate::secret::TlsWrite>,
    /// TLS-9: each live `Hello`, keyed by its socket's key.
    pub tls_hellos: LazyMap<Box<crate::tls_server::Hello>>,
    /// Unit-local `WorldSimNet` socket/listener keys -> world-unique `SimObjectId`.
    #[cfg(feature = "sim-world")]
    pub sim_sockets: crate::sim_world::SimSocketTable,
    #[cfg(feature = "sim-world")]
    pub(crate) next_sim_socket: u64,
    pub registry: Registry,
}
impl Registry {
    pub(crate) fn owned_count(&self) -> usize {
        self.owned.existing().map_or(0, |owned| {
            owned.live.as_ref().map_or(0, |live| live.files.len())
        })
    }

    pub fn run_grants(&self) -> &RunGrants {
        &self.run
    }

    #[cfg(feature = "record")]
    pub fn designate_in_unit(&mut self, word: u64, provider: *const Provider, handle: u64) {
        install_grant_lookup();
        self.unit_grants.insert(word, (provider as usize, handle));
    }

    /// Pin a substitute Args vector and return its handle.
    #[cfg(feature = "record")]
    pub fn vector(&self, bytes: Vec<Vec<u8>>) -> u64 {
        let views = bytes
            .iter()
            .map(|b| Buffer {
                data: b.as_ptr().cast_mut(),
                len: b.len(),
                capacity: 0,
            })
            .collect();
        if let Err(stop) =
            hirsel_rt_kernel::worker_fault::room(hirsel_rt_kernel::worker_fault::RUNTIME_ROOM)
        {
            hirsel_rt_kernel::run_stop::raise(stop);
        }
        let mut registry = self.run.designations.publish();
        let id = match next_id(&mut registry.next) {
            Ok(id) => DYNAMIC_GRANT | id,
            Err(stop) => {
                drop(registry);
                hirsel_rt_kernel::run_stop::raise(stop);
            }
        };
        registry.vectors.insert(
            id,
            Vector {
                _bytes: bytes,
                views,
            },
        );
        id
    }
    #[cfg(feature = "record")]
    #[expect(clippy::unwrap_used, reason = "a taped run designates views")]
    fn views(&self, key: u64) -> &[Buffer] {
        let views = &raw const self.run.designations.existing().unwrap().vectors[&key].views[..];
        // SAFETY: the slice points into a pinned Vec allocation never mutated
        // or removed while Files is shared.
        unsafe { &*views }
    }
    fn insert(&self, file: File) -> u64 {
        if let Err(stop) =
            hirsel_rt_kernel::worker_fault::room(hirsel_rt_kernel::worker_fault::RUNTIME_ROOM)
        {
            hirsel_rt_kernel::run_stop::raise(stop);
        }
        let mut registry = self.owned.publish();
        let key = registry
            .live
            .get_or_insert_with(Resources::new)
            .files
            .insert(file);
        match key {
            Ok(key) => key,
            Err(stop) => {
                drop(registry);
                hirsel_rt_kernel::run_stop::raise(stop);
            }
        }
    }
    /// The live file `key` designates, or the retired file once it is gone.
    fn file(&self, key: u64) -> File {
        let Some(owned) = self.owned.existing() else {
            return RETIRED_FILE;
        };
        owned
            .live
            .as_ref()
            .and_then(|live| live.files.get(key))
            .unwrap_or(RETIRED_FILE)
    }
    fn take_file(&self, key: u64) -> File {
        let Some(mut owned) = self.owned.existing() else {
            return RETIRED_FILE;
        };
        owned
            .live
            .as_mut()
            .and_then(|live| live.files.take(key))
            .unwrap_or(RETIRED_FILE)
    }
    pub fn cell_words(&self, grant: u64, held: u64) -> CellWords {
        CellWords {
            grants: self.run.designations.weak(),
            owned: self.owned.weak(),
            grant,
            held,
        }
    }
    pub fn grant(&self, provider: Provider, handle: u64) -> u64 {
        let word = self.grant_with_terminal(provider, handle, Terminal::No);
        crate::port::track_derived_word(&provider, handle, &mut || self.cell_words(word, 0));
        word
    }
    /// Grant an `Env` or `Cred` word whose handle is the run's own grant,
    /// noting its kind so a value that carries it can snapshot it.
    pub fn host_grant(&self, provider: Provider, handle: u64, _kind: u8) -> u64 {
        let word = self.grant(provider, handle);
        #[cfg(feature = "record")]
        self.run
            .host_grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(word, _kind);
        word
    }
    pub fn grant_with_terminal(&self, provider: Provider, handle: u64, terminal: Terminal) -> u64 {
        if let Err(stop) =
            hirsel_rt_kernel::worker_fault::room(hirsel_rt_kernel::worker_fault::RUNTIME_ROOM)
        {
            hirsel_rt_kernel::run_stop::raise(stop);
        }
        install_grant_lookup();
        let mut registry = self.run.designations.publish();
        let id = match next_id(&mut registry.next) {
            Ok(id) => DYNAMIC_GRANT | id,
            Err(stop) => {
                drop(registry);
                hirsel_rt_kernel::run_stop::raise(stop);
            }
        };
        registry.grants.insert(
            id,
            Arc::new(DynamicGrant {
                provider,
                handle,
                terminal,
            }),
        );
        id
    }
    pub fn resolve_grant(&self, handle: u64) -> ResolvedGrant {
        let designations = self.run.designations.existing();
        let grant = designations.as_ref().and_then(|d| d.grants.get(&handle));
        #[cfg(feature = "record")]
        if let Some(&(provider, handle)) = self.unit_grants.get(&handle) {
            return ResolvedGrant {
                provider: provider as *const Provider,
                handle,
                terminal: grant.map(|grant| grant.terminal),
            };
        }
        let Some(grant) = grant else {
            return RETIRED_GRANT;
        };
        // A cell's grant resolves to its slot's provider, so a withdrawal can
        // forget the grant while a wait still holds the provider. Other
        // grants stay pinned until teardown.
        ResolvedGrant {
            provider: crate::port::pinned(&grant.provider).unwrap_or(&raw const grant.provider),
            handle: grant.handle,
            terminal: Some(grant.terminal),
        }
    }
    /// A virtual provider's live resource: a ClockHand or StopTrigger
    /// (CLOSE_CELL, which closes nothing but itself), a `Served` end
    /// (CLOSE_SERVED) or a `Call` (CLOSE_CALL, `handle` its call id).
    pub fn held(&self, provider: Provider, handle: u64, close_op: u8) -> u64 {
        self.insert(File {
            provider,
            handle,
            mode: 0,
            read_only_dir: false,
            close_op,
        })
    }
    /// A live hand, trigger, `Served` end or `Call`: its provider and handle,
    /// or the retired provider once it is gone.
    pub fn resolve(&self, key: u64) -> (Provider, u64) {
        let file = self.file(key);
        (file.provider, file.handle)
    }
    /// Consume a live StopTrigger or Call without closing it: its provider
    /// and handle.
    pub fn take_held(&self, key: u64) -> (Provider, u64) {
        let file = self.take_file(key);
        (file.provider, file.handle)
    }
}
const _: () = assert!(std::mem::offset_of!(Files, sockets) == 0);

impl Default for Files {
    fn default() -> Self {
        Self::with_registry(Registry::default())
    }
}

/// The task borrows this unit's pinned registry and typed provider maps.
/// # Safety
/// The task is live and has an installed file registry.
pub unsafe fn files(context: *const Context) -> *mut Files {
    Files::from_handle(unsafe { (*context).host_files.open() })
}

/// # Safety
/// `context` is the spawning Unit's live context.
#[unsafe(export_name = "hirsel_rt_unit_files_grants")]
unsafe fn unit_grants(context: *const Context) -> Option<hirsel_rt_kernel::unit::files::Grants> {
    use hirsel_rt_kernel::unit::files::{Grants, HostFiles};
    // SAFETY: the spawning Unit owns its file slot.
    let source = unsafe { (*context).host_files };
    if let HostFiles::Helper(slot) = source
        && let Some(grants) = unsafe { (*slot).launch() }.and_then(|launch| launch.grants.as_ref())
    {
        return Some(grants.clone());
    }
    // A helper born without grants opens its own run registry when its first
    // child inherits it. Siblings of that helper keep independent registries.
    let files = unsafe { Files::from_handle(source.open()).as_ref() }?;
    Some(Grants(files.registry.run.clone()))
}

#[unsafe(export_name = "hirsel_rt_unit_files_open")]
fn unit_open(
    grants: Option<&hirsel_rt_kernel::unit::files::Grants>,
) -> *mut hirsel_rt_reactor::Sockets {
    #[expect(clippy::expect_used, reason = "file grants are RunGrants")]
    let run = grants.map_or_else(Arc::default, |grants| {
        grants
            .0
            .clone()
            .downcast::<RunGrants>()
            .expect("host file grants")
    });
    let registry = Registry {
        run,
        owned: Default::default(),
        #[cfg(feature = "record")]
        unit_grants: BTreeMap::new(),
    };
    Box::into_raw(Box::new(Files::with_registry(registry))).cast()
}

/// # Safety
/// `files` came from `unit_open` and is not closed.
#[unsafe(export_name = "hirsel_rt_unit_files_hand_over")]
unsafe fn unit_hand_over(
    slot: &hirsel_rt_kernel::unit::files::UnitFiles,
    payer: hirsel_rt_kernel::funding::Payer,
) -> hirsel_rt_kernel::funding::charge::HandedOver {
    if let Some(grants) = slot.launch().and_then(|launch| launch.grants.as_ref()) {
        #[expect(clippy::expect_used, reason = "file grants are RunGrants")]
        return grants
            .0
            .downcast_ref::<RunGrants>()
            .expect("host file grants")
            .hand_over(payer);
    }
    // SAFETY: handover runs before the helper closes its file registry.
    unsafe { Files::from_handle(slot.opened()).as_ref() }
        .map_or_else(Vec::new, |files| files.registry.run.hand_over(payer))
}

/// # Safety
/// `files` came from `unit_open`; `context` is its Unit's, and neither is used again.
#[unsafe(export_name = "hirsel_rt_unit_files_close")]
unsafe fn unit_close(files: *mut hirsel_rt_reactor::Sockets, context: *mut Context) {
    // SAFETY: by the contract.
    unsafe {
        let mut files = Box::from_raw(Files::from_handle(files));
        files.close_all(context);
    }
}

/// # Safety
/// `files` is the running Unit's, which exclusively owns each socket.
#[unsafe(export_name = "hirsel_rt_unit_files_detach")]
unsafe fn unit_detach(
    files: *mut hirsel_rt_reactor::Sockets,
    keys: &[u64],
) -> Option<hirsel_rt_kernel::unit::sockets::CrossingSockets> {
    use crate::net::CrossedSocket;
    // A context without host files holds no socket.
    if keys.is_empty() {
        return None;
    }
    // SAFETY: by the contract.
    let files = unsafe { &mut *Files::from_handle(files) };
    keys.iter()
        .for_each(|&key| CrossedSocket::check(files, key));
    Some(CrossedSocket::transfer(
        keys.iter()
            .map(|&key| CrossedSocket::detach(files, key))
            .collect(),
    ))
}

impl Files {
    /// Verified metadata for either half of an installed OS TLS stream.
    pub fn tls_peer_evidence(&self, key: u64) -> Option<&hirsel_tls::PeerEvidence> {
        self.tls_sessions.get(&(key & !3))?.peer_evidence()
    }

    pub fn handle(&mut self) -> *mut hirsel_rt_reactor::Sockets {
        std::ptr::from_mut(self).cast()
    }

    pub fn from_handle(handle: *mut hirsel_rt_reactor::Sockets) -> *mut Self {
        handle.cast()
    }

    pub(crate) fn with_registry(registry: Registry) -> Self {
        Self {
            sockets: Default::default(),
            compiler_inputs: LazyMap::default(),
            udp_sockets: LazyMap::default(),
            datagrams: LazyMap::default(),
            exec_pipes: LazyMap::default(),
            unix_served: LazyMap::default(),
            tcp_routes: Default::default(),
            tls_sessions: Default::default(),
            tls_writes: Default::default(),
            tls_hellos: Default::default(),
            #[cfg(feature = "sim-world")]
            sim_sockets: Default::default(),
            #[cfg(feature = "sim-world")]
            next_sim_socket: 0,
            #[cfg(feature = "record")]
            net_tape: None,
            #[cfg(feature = "record")]
            secret_mac_tape: None,
            #[cfg(feature = "record")]
            managed_startup: false,
            #[cfg(feature = "record")]
            managed_control: (0, 0),
            #[cfg(feature = "record")]
            managed_front: None,
            registry,
        }
    }

    /// Host resources still owned by the guest before forced run teardown.
    pub fn owned_handles(&self) -> usize {
        #[cfg(feature = "sim-world")]
        let sim_sockets = self.sim_sockets.len();
        #[cfg(not(feature = "sim-world"))]
        let sim_sockets = 0;
        self.registry.owned_count()
            + self.sockets.len()
            + sim_sockets
            + self.compiler_inputs.len()
            + self.udp_sockets.len()
            + self.datagrams.len()
            + self.exec_pipes.len()
            + self.unix_served.len()
            + self.tls_sessions.len()
            + self.tls_hellos.len()
    }

    /// # Safety
    /// `context` is the run's live context, and the provider of every open file stays pinned
    /// through the call.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub unsafe fn close_all(&mut self, context: *mut Context) {
        self.compiler_inputs.clear();
        self.sockets = hirsel_rt_reactor::Sockets::default();
        #[cfg(feature = "sim-world")]
        {
            for sim_id in self.sim_sockets.drain_values() {
                hirsel_rt_kernel::sim_hooks::net_release(sim_id, 0);
            }
        }
        self.udp_sockets.clear();
        self.tls_sessions.clear();
        self.tls_hellos.clear();
        self.tcp_routes.clear();
        self.datagrams.clear();
        self.unix_served.clear();
        self.exec_pipes.clear();
        let files = self
            .registry
            .owned
            .existing()
            .and_then(|mut owned| owned.live.take());
        if let Some(mut files) = files {
            // SAFETY: the run's Context and providers remain pinned.
            unsafe { files.close(context) };
        }
        if let Some(run) = Arc::get_mut(&mut self.registry.run) {
            run.net_grants.clear();
            run.env_grants.clear();
            run.places_grants.clear();
            run.exec_grants.clear();
            run.secrets.take();
            if let Some(cells) = run.cells.get_mut() {
                cells.forget();
            }
        }
    }
}

unsafe fn close_files(files: &mut Slots, context: *mut Context) {
    for file in files.drain_newest_first() {
        // SAFETY: removed sole ownership before calling the pinned provider.
        unsafe { close(context, file) };
    }
}

fn close_request(file: File, site: u64) -> Request {
    Request {
        operation: file.close_op,
        mode: 0,
        handle: file.handle,
        path: ptr::null(),
        path_len: 0,
        buffer: Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
        site,
    }
}
unsafe fn close(context: *mut Context, file: File) {
    // SAFETY: sole file owner; cleanup cannot observe cancellation, so the
    // driver's C check and W/I cancellation do not apply under the shield.
    unsafe {
        if file.close_op == crate::scram::CLOSE_SCRAM {
            crate::scram::drop_state(file.handle);
            return;
        }
        if file.close_op == crate::secret::redact::CLOSE_REDACTOR {
            crate::secret::redact::drop_state(file.handle);
            return;
        }
        if file.close_op == crate::secret::hse1::CLOSE_HSE1 {
            crate::secret::hse1::drop_state(file.handle);
            return;
        }
        (*context).cancel_shield += 1;
        let _ = drive(context, &file.provider, &mut close_request(file, 0), None);
        (*context).cancel_shield -= 1;
    }
}

/// Open a mechanical file or listing through the selected provider.
/// No logical admission; registry storage is provider bookkeeping (MEM-24).
/// # Safety
/// Live run context, provider and OPEN, MKSTEMP or ENTRIES request; callbacks obey CAP-8 and retain
/// their state until the run closes its grants. Success transfers sole ownership.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_file_open(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
) -> Outcome {
    // SAFETY: forwarded for a caller with no attenuated Dir operand.
    unsafe { open_file(context, provider, request, false) }
}

/// As in `hirsel_core_host_file_open`, with the originating Dir's read-only right.
pub(crate) unsafe fn open_file(
    context: *mut Context,
    provider: *const Provider,
    request: *mut Request,
    read_only_dir: bool,
) -> Outcome {
    // SAFETY: exclusive operation borrows; no registry borrow spans a callback.
    unsafe {
        let mut issued = None;
        let mode = (*request).mode;
        let close_op = served::close_op(&*provider, &*request);
        let mut result = drive(context, provider, request, Some(&mut issued));
        let Some(issued) = issued else {
            return result;
        };
        let provider = *provider;
        if result.status == 0 && result.error == IoError::OK {
            result.value = (*crate::host_file::files(context)).registry.insert(File {
                provider,
                handle: result.value,
                mode,
                read_only_dir,
                close_op,
            });
        } else if issued.status == 0 && issued.error == IoError::OK {
            // Delivery failed after issue opened a resource. Close the unpublished key.
            close(
                context,
                File {
                    provider,
                    handle: issued.value,
                    mode,
                    read_only_dir,
                    close_op,
                },
            );
        }
        result
    }
}

/// Read/write/lock/unlock or explicitly close a HostFile through its provider.
/// CLOSE consumes the carrier even when cancelled before issue or close fails:
/// when it ends before issue (in C or cancelled in W) the provider never had
/// it, so it is closed here under a shield, once. An issued close belongs to
/// its provider, which completes it in issue, resume or abort; it is never
/// closed again. Every other operation borrows the file, which stays live
/// for its owner's close, drop or run teardown.
/// # Safety
/// File is a live sole-owned run-local key; request and its buffers are borrowed
/// through delivery. Source typing supplies a file operation (not OPEN).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_file(
    context: *mut Context,
    file: u64,
    request: *mut Request,
) -> Outcome {
    // SAFETY: handles are compiler-owned; remove before callbacks can suspend.
    unsafe {
        let registry = crate::host_file::files(context);
        let owned = if (*request).operation == CLOSE {
            (*registry).registry.take_file(file)
        } else {
            (*registry).registry.file(file)
        };
        if (*request).operation != CLOSE && !crate::port::socket_live(&owned.provider, owned.handle)
        {
            return crate::provider::withdrawn(context, (*request).site);
        }
        if (owned.read_only_dir || owned.mode == MODE_READ_DEVICE)
            && matches!((*request).operation, WRITE | WRITE_AT | ZERO_AT)
        {
            return crate::host_ops::refused(context, (*request).site, libc::EACCES);
        }
        if matches!((*request).operation, READ | READ_AT)
            && (*request).buffer.capacity <= (*request).buffer.len
        {
            return crate::host_ops::refused(context, (*request).site, libc::EINVAL);
        }
        (*request).handle = owned.handle;
        #[cfg(feature = "record")]
        if (*request).operation == CLOSE
            && owned.close_op == RELEASE
            && !hirsel_rt_kernel::cell::owns(&owned.provider)
        {
            (*request).mode = hirsel_core_ids::host_op::SERVED_DIR_CLOSE;
        }
        if matches!((*request).operation, READ_AT | WRITE_AT | ZERO_AT)
            || ((*request).operation == READ && owned.mode == MODE_READ_DEVICE)
        {
            (*request).mode = owned.mode;
        }
        if (*request).operation != CLOSE {
            return drive(context, &owned.provider, request, None);
        }
        let mut issued = None;
        let result = drive(context, &owned.provider, request, Some(&mut issued));
        if issued.is_none() {
            close(context, owned);
        }
        result
    }
}

/// Drop a file or listing, bypassing cancellation and ignoring close errors.
/// Admits nothing, returns no failure status, and never retries an OS close.
/// # Safety
/// File is the sole live carrier in this run, consumed exactly once by this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_hostfile_drop(context: *mut Context, file: u64) {
    // SAFETY: removing the sole ownership prevents teardown from closing twice.
    unsafe {
        let owned = (*crate::host_file::files(context)).registry.take_file(file);
        close(context, owned);
    }
}

/// The argument vector for a live run or its recording provider.
/// # Safety
/// A live run context; `args` is a live Args operand of the run.
pub unsafe fn args<'a>(context: *const Context, args: u64) -> &'a [Buffer] {
    #[cfg(not(feature = "record"))]
    let _ = args;
    // SAFETY: the run pins its argument table and every substitute vector.
    unsafe {
        #[cfg(feature = "record")]
        if args & DYNAMIC_GRANT != 0 {
            return (*crate::host_file::files(context)).registry.views(args);
        }
        let run = &*(*context).run;
        if run.args_len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(run.args, run.args_len)
        }
    }
}

#[cfg(feature = "testing")]
#[expect(clippy::expect_used, reason = "a fixture runs in a task")]
#[unsafe(no_mangle)]
extern "C" fn hirsel_core_test_sweep_handles() -> u64 {
    // SAFETY: the fixture owns the active Unit's turn and registry slot.
    let files = unsafe {
        hirsel_rt_kernel::tasks::current_context()
            .as_ref()
            .expect("admission sweep requires a running task")
            .host_files
            .existing()
    };
    unsafe { Files::from_handle(files).as_ref() }
        .map_or(0, |files| files.registry.owned_count() as u64)
}
