//! MEM-24: slots are pinned for the run. A withdrawal retires the cell's
//! designations before its slot can serve another generation. A port slot
//! keeps its vocabulary so parked callers can retire their typed deadlines.
use super::*;
use hirsel_rt_kernel::funding::Payer;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// A cell, the generation its live designations carry (0 once withdrawn),
/// and its provider, which a grant resolves to so no wait points at the grant.
pub(crate) struct Slot {
    generation: AtomicU64,
    pub(super) cell: Cell,
    pub(super) provider: Provider,
    kind: usize,
}

/// The run's slots, each charged cell's payer and charge, and the withdrawn
/// slots of each kind.
#[derive(Default)]
pub(crate) struct Table {
    slots: Vec<Box<Slot>>,
    charged: HashMap<usize, (Payer, u64)>,
    words: HashMap<usize, hirsel_rt_host::host_file::CellWords>,
    free: [Vec<usize>; 7],
    next: u64,
    next_clock_id: u64,
}

/// The run's cell slots, each charged cell's payer and amount (`cells`).
/// Boxed so each provider's state pointer stays put.
#[derive(Default)]
pub(crate) struct Cells(pub(super) Mutex<Table>);
// SAFETY: a payer designates a limit record the run pins until teardown,
// which refunds it under the run's ownership.
unsafe impl Send for Cells {}
// SAFETY: as Send; every access goes through the mutex.
unsafe impl Sync for Cells {}

impl hirsel_rt_kernel::cell::CellState for Cells {
    fn forget(&mut self) {
        forget_cells(self);
    }
}

/// A run whose last owner is not its closing `Files` never forgets its
/// cells; its limits may still end after it is freed.
impl Drop for Cells {
    fn drop(&mut self) {
        purge(self);
    }
}

pub(super) unsafe fn cell<'a>(state: *mut u8) -> &'a Cell {
    // SAFETY: the run pins every slot until teardown.
    unsafe { &slot(state).cell }
}

/// The cells of every run by the address of the limit record
/// they are charged to, with their run's table.
static BY_LIMIT: Mutex<BTreeMap<usize, Vec<(usize, usize)>>> = Mutex::new(BTreeMap::new());
/// How many entries `BY_LIMIT` holds: a limit end looks it up only when some
/// cell is withdrawable.
static WITHDRAWABLE: AtomicUsize = AtomicUsize::new(0);

/// A reusable cell's kind: the free list its withdrawn slot joins.
fn kind(cell: &Cell) -> usize {
    match cell {
        Cell::Clock(_) => 0,
        Cell::Random(_) => 1,
        Cell::Process(_) => 2,
        Cell::Port(port) => 3 + lock(port).vocab as usize,
    }
}

/// The slot a cell provider's state designates.
/// # Safety
/// `state` is a cell provider's: the run pins every slot until teardown.
pub(super) unsafe fn slot<'a>(state: *mut u8) -> &'a Slot {
    // SAFETY: by the contract.
    unsafe { &*state.cast::<Slot>() }
}

/// Whether a designation with `handle` still designates the slot's cell. Read
/// under the cell's own lock, which every withdrawal and reuse holds.
pub(super) fn live(state: *mut u8, handle: u64) -> bool {
    // SAFETY: the caller holds a cell provider's state.
    unsafe { slot(state) }.generation.load(Ordering::Relaxed) == handle
}

/// Validate the exact cell generation before a Clock crosses Units.
#[cfg(feature = "record")]
pub(crate) fn live_clock(provider: &Provider, generation: u64) -> bool {
    if !hirsel_rt_kernel::cell::owns(provider) || generation == 0 {
        return false;
    }
    // SAFETY: the cell provider's slot is pinned for the run.
    let Cell::Clock(clock) = (unsafe { cell(provider.state) }) else {
        return false;
    };
    let _locked = lock(clock);
    live(provider.state, generation)
}

#[cfg(feature = "record")]
fn with_dir_mount<R>(
    provider: &Provider,
    generation: u64,
    read: impl FnOnce(&Port, crate::tape::dir_grants::Mount) -> R,
) -> Option<R> {
    if !owns(provider) || generation == 0 {
        return None;
    }
    // SAFETY: the cell provider's slot is pinned for the run.
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        return None;
    };
    let port = lock(port);
    if port.vocab != Vocab::Dir || port.root != generation || !live(provider.state, generation) {
        return None;
    }
    Some(read(&port, port.mount?))
}

#[cfg(feature = "record")]
pub(crate) fn parked_dir_nexts(
    provider: &Provider,
    generation: u64,
    mount: crate::tape::dir_grants::Mount,
) -> Option<Vec<u64>> {
    with_dir_mount(provider, generation, |port, found| {
        (found == mount).then(|| port.servers.iter().map(|&(token, _)| token).collect())
    })?
}

/// Any live Dir handle of a served Dir port: its mount and its name there,
/// the root or a Dir the server answered, by the server's handle id.
#[cfg(feature = "record")]
pub(crate) fn served_dir(
    provider: &Provider,
    handle: u64,
) -> Option<(crate::tape::dir_grants::Mount, Option<std::num::NonZeroU64>)> {
    with_dir_handle(provider, handle, |_, mount, id| (mount, id))
}

/// A served Dir handle's port, locked while `read` looks at it.
#[cfg(feature = "record")]
fn with_dir_handle<R>(
    provider: &Provider,
    handle: u64,
    read: impl FnOnce(&Port, crate::tape::dir_grants::Mount, Option<std::num::NonZeroU64>) -> R,
) -> Option<R> {
    if !owns(provider) || handle == 0 {
        return None;
    }
    // SAFETY: the cell provider's slot is pinned for the run.
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        return None;
    };
    let port = lock(port);
    if port.vocab != Vocab::Dir || !live(provider.state, port.root) {
        return None;
    }
    let id = if handle == port.root {
        None
    } else {
        let id = *port.keys.get(&handle)?;
        if !port.live(id, Kind::Dir) {
            return None;
        }
        Some(std::num::NonZeroU64::new(id)?)
    };
    Some(read(&port, port.mount?, id))
}

/// Whether a served Dir handle can cross now: no call is outstanding and
/// every live object of its port can move to the mount's home tape.
#[cfg(feature = "record")]
pub(crate) fn dir_crossable(provider: &Provider, handle: u64) -> bool {
    with_dir_handle(provider, handle, |port, _, _| {
        port.calls.iter().next().is_none() && dir_objects(port).is_some()
    })
    .unwrap_or(false)
}

/// A live object of a served Dir port that moves to the home tape when the
/// mount crosses: its source key, and for a Dir its server handle id.
#[cfg(feature = "record")]
#[derive(Clone, Copy)]
pub(crate) struct DirObject {
    pub key: u64,
    pub dir: Option<std::num::NonZeroU64>,
}

/// The port's live Files, listings and derived Dirs, sorted by the port's
/// logical handle ids. Numeric registry keys belong to this execution and
/// never enter the tape.
#[cfg(feature = "record")]
fn dir_objects(port: &Port) -> Option<Vec<DirObject>> {
    let mut objects: Vec<_> = port
        .keys
        .iter()
        .map(|(&key, &id)| {
            let handle = port.handles.get(&id)?;
            if handle.state != State::Live {
                return None;
            }
            let dir = match handle.kind {
                Kind::File | Kind::Entries => None,
                Kind::Dir => Some(std::num::NonZeroU64::new(id)?),
                _ => return None,
            };
            Some((id, DirObject { key, dir }))
        })
        .collect::<Option<_>>()?;
    objects.sort_unstable_by_key(|&(id, _)| id);
    Some(objects.into_iter().map(|(_, object)| object).collect())
}

#[cfg(feature = "record")]
pub(crate) fn dir_objects_of(provider: &Provider, root: u64) -> Option<Vec<DirObject>> {
    with_dir_mount(provider, root, |port, _| dir_objects(port))?
}

impl Cells {
    #[expect(
        clippy::expect_used,
        reason = "the cell table is installed by its owner"
    )]
    pub(super) fn for_run(run: &hirsel_rt_host::host_file::RunGrants) -> &Self {
        let state: &dyn std::any::Any = &**run.cells.get_or_init(|| Box::<Self>::default());
        state
            .downcast_ref()
            .expect("cell table installed by its owner")
    }

    /// Place a run-lifetime entry cell without charging the root limit (host
    /// entry grants are free, and entry cells outlive every inner limit until
    /// run teardown).
    pub(super) fn add_entry(
        run: &hirsel_rt_host::host_file::RunGrants,
        make: impl FnOnce() -> Cell,
    ) -> (&Self, (Provider, u64)) {
        install_hooks();
        let cells = Self::for_run(run);
        let cell = make();
        let kind = kind(&cell);
        let mut table = lock(&cells.0);
        if table.next == PORT_ROOT - 1 {
            drop(table);
            drop(cell);
            hirsel_rt_kernel::run_stop::stop_static(b"HostHandles");
        }
        table.next += 1;
        let generation = table.next;
        if let Cell::Clock(clock) = &cell {
            let mut c = lock(clock);
            if hirsel_rt_kernel::sim_hooks::is_active() {
                c.id = hirsel_rt_kernel::sim_hooks::clock_create(c.mono, c.wall, c.auto_advance);
            } else {
                c.id = hirsel_rt_kernel::sim_hooks::SimClockId(table.next_clock_id);
                table.next_clock_id += 1;
            }
        }
        let address = match table.free[kind].pop() {
            Some(address) => {
                // SAFETY: the table owns the slot; its kind matches.
                let slot = unsafe { slot(address as *mut u8) };
                refill(slot, cell, generation);
                address
            }
            None => {
                let mut slot = Box::new(Slot {
                    generation: AtomicU64::new(generation),
                    cell,
                    kind,
                    provider: PROVIDER,
                });
                let address = &raw const *slot as usize;
                slot.provider.state = address as *mut u8;
                table.slots.push(slot);
                address
            }
        };
        drop(table);
        (
            cells,
            (
                Provider {
                    state: address as *mut u8,
                    ..PROVIDER
                },
                generation,
            ),
        )
    }

    /// Admit a cell's charge to the current limit and place the cell, reusing
    /// a withdrawn slot of its kind; answers its provider and the generation
    /// its designations carry. A refusal answers value 0 and the available
    /// bytes in `written`, from which the caller raises Capacity.
    pub(super) unsafe fn add(
        run: &hirsel_rt_host::host_file::RunGrants,
        context: *mut Context,
        make: impl FnOnce() -> Cell,
        charge: u64,
    ) -> Result<(&Self, (Provider, u64)), Outcome> {
        // SAFETY: a running context has a current payer.
        let payer = unsafe { (*context).current.payer() };
        if let Err(capacity) = payer.admit_run_owned(Some(charge)) {
            return Err(Outcome {
                written: capacity.available,
                ..Outcome::default()
            });
        }
        install_hooks();
        let cells = Self::for_run(run);
        let cell = make();
        let kind = kind(&cell);
        let mut table = lock(&cells.0);
        if table.next == PORT_ROOT - 1 {
            drop(table);
            drop(cell);
            payer.refund_run_owned(charge);
            hirsel_rt_kernel::run_stop::stop_static(b"HostHandles");
        }
        table.next += 1;
        let generation = if let Cell::Port(p) = &cell {
            let root = PORT_ROOT | table.next;
            lock(p).root = root;
            root
        } else {
            if let Cell::Clock(clock) = &cell {
                let mut c = lock(clock);
                if hirsel_rt_kernel::sim_hooks::is_active() {
                    c.id =
                        hirsel_rt_kernel::sim_hooks::clock_create(c.mono, c.wall, c.auto_advance);
                } else {
                    c.id = hirsel_rt_kernel::sim_hooks::SimClockId(table.next_clock_id);
                    table.next_clock_id += 1;
                }
            }
            table.next
        };
        let reused = table.free[kind].pop();
        let address = match reused {
            Some(address) => {
                // SAFETY: the table owns the slot; its kind matches.
                let slot = unsafe { slot(address as *mut u8) };
                refill(slot, cell, generation);
                address
            }
            None => {
                let mut slot = Box::new(Slot {
                    generation: AtomicU64::new(generation),
                    cell,
                    kind,
                    provider: PROVIDER,
                });
                let address = &raw const *slot as usize;
                slot.provider.state = address as *mut u8;
                table.slots.push(slot);
                address
            }
        };
        table.charged.insert(address, (payer, charge));
        drop(table);
        lock(&BY_LIMIT)
            .entry(payer.address())
            .or_default()
            .push((address, std::ptr::from_ref(cells) as usize));
        payer.mark_has_cells();
        WITHDRAWABLE.fetch_add(1, Ordering::Relaxed);
        Ok((
            cells,
            (
                Provider {
                    state: address as *mut u8,
                    ..PROVIDER
                },
                generation,
            ),
        ))
    }

    /// Grant a new cell's designations: its word, and a held hand or trigger
    /// closed by `close_op` when there is one. A withdrawal retires both.
    pub(super) fn designate(
        &self,
        files: &hirsel_rt_host::host_file::Files,
        (provider, generation): (Provider, u64),
        close_op: Option<u8>,
    ) -> Outcome {
        self.designate_with_terminal(
            files,
            (provider, generation),
            close_op,
            hirsel_rt_host::host_file::Terminal::No,
        )
    }

    pub(super) fn designate_with_terminal(
        &self,
        files: &hirsel_rt_host::host_file::Files,
        (provider, generation): (Provider, u64),
        close_op: Option<u8>,
        terminal: hirsel_rt_host::host_file::Terminal,
    ) -> Outcome {
        let value = files
            .registry
            .grant_with_terminal(provider, generation, terminal);
        let held = close_op.map_or(0, |op| files.registry.held(provider, generation, op));
        lock(&self.0).words.insert(
            provider.state as usize,
            files.registry.cell_words(value, held),
        );
        Outcome {
            value,
            written: held,
            ..Outcome::default()
        }
    }

    /// Withdraw one cell: its designations stop designating it, its waits
    /// are readied (and fail at issue), its state is freed and its charge
    /// refunded to its limit, and its slot waits for the next cell of its
    /// kind. A port's calls settle and its `next` waits are readied, each
    /// failing with Bounds.
    fn withdraw(&self, address: usize) {
        // SAFETY: the table owns the slot until teardown.
        let slot = unsafe { slot(address as *mut u8) };
        let mut tokens = Vec::new();
        let mut withdrawn_sim_clock = None;
        match &slot.cell {
            Cell::Clock(clock) => {
                let mut clock = lock(clock);
                slot.generation.store(0, Ordering::Relaxed);
                if hirsel_rt_kernel::sim_hooks::is_active() {
                    withdrawn_sim_clock = Some(clock.id);
                }
                tokens.extend(clock.timers.iter().map(|&(_, _, t)| t));
                tokens.extend(clock.wall_timers.iter().map(|&(_, t)| t));
                tokens.extend(clock.idle.iter().map(|&(t, _, _)| t));
                while clock.channel_timers.first().is_some() {
                    clock.channel_timers.fire_first();
                }
                *clock = ClockCell::default();
            }
            Cell::Random(random) => {
                let mut random = lock(random);
                slot.generation.store(0, Ordering::Relaxed);
                *random = RandomStream::tape(Vec::new());
            }
            Cell::Process(process) => {
                let mut process = lock(process);
                slot.generation.store(0, Ordering::Relaxed);
                tokens = std::mem::take(&mut process.waiters);
                *process = ProcessCell::default();
            }
            Cell::Port(port) => {
                let retired;
                {
                    let mut p = lock(port);
                    slot.generation.store(0, Ordering::Relaxed);
                    (tokens, retired) = p.withdraw();
                }
                drop(retired);
            }
        }
        if let Some(clock_id) = withdrawn_sim_clock {
            hirsel_rt_kernel::sim_hooks::clock_withdraw(clock_id);
        }
        lock(&IDLE).retain(|_, (cell, _)| *cell != address);
        lock(&SERVERS).retain(|_, (cell, _)| *cell != address);
        lock(&quiet::AUTO_TIMERS).retain(|_, (cell, _)| *cell != address);
        if !hirsel_rt_kernel::sim_hooks::is_active() {
            let _ = clock::SIM_TELEMETRY_CLOCK.compare_exchange(
                address,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        let charged = {
            let mut table = lock(&self.0);
            if let Some(words) = table.words.remove(&address) {
                words.retire();
            }
            table.free[slot.kind].push(address);
            table.charged.remove(&address)
        };
        ready_all(tokens);
        if let Some((payer, charge)) = charged {
            payer.refund_run_owned(charge);
        }
        WITHDRAWABLE.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Port {
    /// Withdraw the port (MEM-24): seal it, settle every unsettled call with
    /// Bounds and free what the room held. A `Call` the server holds stays
    /// until it is closed or replied to, as a settled call's does. Answers
    /// the callers and `next` waits to ready, and the UDP retirements to drop
    /// once the port is unlocked.
    pub(super) fn withdraw(
        &mut self,
    ) -> (
        Vec<u64>,
        BTreeMap<u64, hirsel_rt_host::udp_net::served::Retirement>,
    ) {
        self.sealed = true;
        self.withdrawn = Some(BTreeSet::new());
        let ids: Vec<u64> = self.calls.keys().copied().collect();
        let mut tokens: Vec<u64> = ids
            .iter()
            .filter_map(|&id| self.settle(id, WITHDRAWN))
            .collect();
        for id in ids {
            self.free_staged(id);
            self.prune(id);
        }
        tokens.extend(
            std::mem::take(&mut self.servers)
                .into_iter()
                .map(|(token, _)| token),
        );
        for words in std::mem::take(&mut self.derived_words) {
            words.retire();
        }
        self.grants.clear();
        let handles = std::mem::take(&mut self.handles);
        self.withdrawn = Some(
            std::mem::take(&mut self.keys)
                .into_iter()
                .filter(|(_, id)| {
                    handles
                        .get(id)
                        .is_some_and(|h| h.state == State::Live && h.write == Some(State::Live))
                })
                .map(|(key, _)| key)
                .collect(),
        );
        self.used = 0;
        (tokens, std::mem::take(&mut self.udp_retired))
    }
}

/// A live slot holding `cell` with generation 0, as a request with handle 0
/// designates it.
#[cfg(test)]
pub(super) fn test_slot(cell: Cell) -> Box<Slot> {
    Box::new(Slot {
        generation: AtomicU64::new(0),
        kind: kind(&cell),
        cell,
        provider: PROVIDER,
    })
}

/// The slot-pinned provider a provide cell's grant resolves to.
#[unsafe(export_name = "hirsel_rt_port_pinned")]
fn pinned(provider: &Provider) -> Option<*const Provider> {
    // SAFETY: an owned provider's state is a slot the run pins.
    owns(provider).then(|| unsafe { &raw const slot(provider.state).provider })
}

#[cfg(feature = "record")]
pub(crate) fn retire_dir_next(provider: Provider, root: u64, token: u64) {
    // SAFETY: this is the parked wait's run-pinned port provider.
    let Cell::Port(port) = (unsafe { cell(provider.state) }) else {
        return;
    };
    let mut port = lock(port);
    if port.root == root {
        port.servers.retain(|&(registered, _)| registered != token);
        lock(&SERVERS).remove(&token);
    }
}

/// Reinitialize a withdrawn slot with a new cell of its kind.
#[expect(clippy::unreachable, reason = "a free slot is reused by its own kind")]
fn refill(slot: &Slot, cell: Cell, generation: u64) {
    match (&slot.cell, cell) {
        (Cell::Clock(old), Cell::Clock(new)) => {
            let mut old = lock(old);
            *old = new.into_inner().unwrap_or_else(|e| e.into_inner());
            slot.generation.store(generation, Ordering::Relaxed);
        }
        (Cell::Random(old), Cell::Random(new)) => {
            let mut old = lock(old);
            *old = new.into_inner().unwrap_or_else(|e| e.into_inner());
            slot.generation.store(generation, Ordering::Relaxed);
        }
        (Cell::Process(old), Cell::Process(new)) => {
            let mut old = lock(old);
            *old = new.into_inner().unwrap_or_else(|e| e.into_inner());
            slot.generation.store(generation, Ordering::Relaxed);
        }
        (Cell::Port(old), Cell::Port(new)) => {
            let mut old = lock(old);
            let mut new = new.into_inner().unwrap_or_else(|e| e.into_inner());
            new.next_id = old.next_id;
            new.first_call = old.next_id;
            new.calls = std::mem::take(&mut old.calls);
            *old = new;
            slot.generation.store(generation, Ordering::Relaxed);
        }
        _ => unreachable!("a free slot is reused by its own kind"),
    }
}

/// The limit whose record is `payer` ends (MEM-20): withdraw the cells
/// charged to it before its unused bytes are counted. Returns whether it
/// refunded any.
pub(crate) fn withdraw_limit(payer_address: usize) -> bool {
    if WITHDRAWABLE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let Some(cells) = lock(&BY_LIMIT).remove(&payer_address) else {
        return false;
    };
    for (address, table) in cells {
        // SAFETY: a table removes its entries before it is freed.
        unsafe { (*(table as *const Cells)).withdraw(address) };
    }
    true
}

/// A union made the record at `winner` the record of the limit whose record
/// was at `loser`: its cells are withdrawn under the winner when it ends.
fn rekey_limit(loser: usize, winner: usize) {
    if WITHDRAWABLE.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut by_limit = lock(&BY_LIMIT);
    if let Some(mut cells) = by_limit.remove(&loser) {
        by_limit.entry(winner).or_default().append(&mut cells);
    }
}

/// Run teardown: forget the run's waits, refund every charge still held and
/// drop its withdrawable entries.
fn forget_cells(cells: &mut Cells) {
    purge(cells);
    let table = cells.0.get_mut().unwrap_or_else(|e| e.into_inner());
    for (_, (payer, charge)) in table.charged.drain() {
        payer.refund(charge);
    }
}

/// Drop every global entry that designates the table or one of its slots.
fn purge(cells: &mut Cells) {
    let own = std::ptr::from_ref(&*cells) as usize;
    let table = cells.0.get_mut().unwrap_or_else(|e| e.into_inner());
    let states: Vec<usize> = table
        .slots
        .iter()
        .map(|s| &raw const **s as usize)
        .collect();
    lock(&IDLE).retain(|_, (cell, _)| !states.contains(cell));
    lock(&SERVERS).retain(|_, (cell, _)| !states.contains(cell));
    lock(&quiet::AUTO_TIMERS).retain(|_, (cell, _)| !states.contains(cell));
    if !hirsel_rt_kernel::sim_hooks::is_active() {
        let sim_clock = clock::SIM_TELEMETRY_CLOCK.load(Ordering::Relaxed);
        if states.contains(&sim_clock) {
            let _ = clock::SIM_TELEMETRY_CLOCK.compare_exchange(
                sim_clock,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }
    let mut dropped = 0;
    lock(&BY_LIMIT).retain(|_, entries| {
        let before = entries.len();
        entries.retain(|&(_, table)| table != own);
        dropped += before - entries.len();
        !entries.is_empty()
    });
    WITHDRAWABLE.fetch_sub(dropped, Ordering::Relaxed);
}

#[cfg(test)]
#[path = "port_slot_tests.rs"]
mod port_slot_tests;

/// `provide.stdout/stderr/dir(bytes n)`: a port with room `n`, admitted with
/// its cell's charge from the current limit until that limit ends. `value`
/// is the capability's grant (id 0, a Dir port's root) and `written` the
/// `Served` key; a refusal answers as `Cells::add`.
/// # Safety
/// Context is running.
#[cfg_attr(
    feature = "record",
    expect(clippy::unreachable, reason = "provide_port allocated a port")
)]
pub(super) unsafe fn provide_port(
    context: *mut Context,
    n: u64,
    vocab: Vocab,
    terminal: hirsel_rt_host::host_file::Terminal,
) -> Outcome {
    // SAFETY: forwarded.
    let files = unsafe { files(context) };
    // A sealed port answers Closed (IoError tag 4), or for a Net Reset
    // (NetError tag 5).
    let closed = if matches!(vocab, Vocab::Net | Vocab::Exec) {
        5
    } else {
        4
    };
    let mut port = Port {
        vocab,
        closed: Outcome {
            error: IoError {
                tag: closed,
                code: 0,
            },
            ..Outcome::default()
        },
        room: n,
        ..Port::default()
    };
    if vocab == Vocab::Dir {
        port.handles.insert(0, Handle::new(Kind::Dir));
    }
    let charge = PROVIDE_CELL.saturating_add(n);
    // SAFETY: forwarded.
    let (cells, provider) = match unsafe {
        Cells::add(
            files.registry.run_grants(),
            context,
            || Cell::Port(Box::new(Mutex::new(port))),
            charge,
        )
    } {
        Ok(provider) => provider,
        Err(refused) => return refused,
    };
    let outcome = cells.designate_with_terminal(files, provider, Some(CLOSE_SERVED), terminal);
    #[cfg(feature = "record")]
    if vocab == Vocab::Dir {
        let mount = crate::tape::dir_grants::created(
            provider.0,
            provider.1,
            outcome.value,
            outcome.written,
        );
        // SAFETY: the newly admitted port belongs to this task's limit.
        let Cell::Port(port) = (unsafe { cell(provider.0.state) }) else {
            unreachable!("provide_port allocated a port");
        };
        lock(port).mount = mount;
    }
    outcome
}

fn install_hooks() {
    // SAFETY: the cell owner installs these callbacks before publishing the first slot.
    unsafe {
        hirsel_rt_kernel::cell::install(hirsel_rt_kernel::cell::SchedulerHooks {
            wait: PROVIDER.wait,
            quiesce: quiet::wake_quiescent,
            withdraw_limit,
            rekey_limit,
        })
    };
}
