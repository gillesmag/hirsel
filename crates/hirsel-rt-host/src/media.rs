//! Owned media state is pinned independently of the one-word resource carrier.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::host_file;
pub mod agreement;
use hirsel_rt_kernel::{Context, funding::Payer};
#[cfg(feature = "record")]
use hirsel_tape_format::media::Operand;

#[cfg(feature = "record")]
use crate::secret::capture;
pub mod import;
pub mod packet;
pub mod schedule;
pub mod sframe;
#[cfg(feature = "record")]
pub mod snapshot;
#[cfg(feature = "record")]
pub use snapshot::{restore, snapshot};
pub mod transitions;
// The tape laws drive SFrame imports and seals through the host ops (TLS-8 PC9).
use hirsel_rt_kernel::funding::charge::{Charge, ChargeCell, HandedCharge, HandedOver};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
#[cfg(all(feature = "unit-check", feature = "record"))]
pub use {
    import::hirsel_core_schedule_import_sframe, packet::hirsel_core_packet_seal_into,
    sframe::hirsel_core_schedule_sframe_sealer,
};

/// A run's media state, built by its first media resource.
#[derive(Default)]
pub struct RunState {
    pub(crate) charges: Arc<Charges>,
    pub agreements: Arc<hirsel_core_net::agreement_registry::AgreementRegistry<Payment>>,
    pub(crate) send_keys: hirsel_core_net::packet_sframe::SendKeys<Payment>,
}

impl host_file::RunPart for RunState {
    fn hand_over(&self, payer: Payer) -> HandedOver {
        let (handed, refunds) = self.charges.hand_over(payer);
        drop(refunds);
        handed
    }
}

pub fn run_state(grants: &host_file::RunGrants) -> &RunState {
    host_file::run_part(&grants.media)
}

/// The charge a replaying unit paid for a key object born as `birth`, when
/// its snapshot arrives back in that unit: the recording's object held it
/// throughout, so its release there refunds it as the recording's did
/// (recording.md, "Snapshots"). None when no departed object holds it.
#[cfg(feature = "record")]
pub fn returned(grants: &host_file::RunGrants, birth: Birth) -> Option<Payment> {
    run_state(grants).charges.returned(birth)
}

/// Tracks the charges that still belong to live media resources when a unit
/// ends. Each also keeps the birth a key object's snapshot writes for it, so
/// a replaying unit gives a key object that comes back to it its charge again
/// (`returned`).
#[derive(Default)]
pub struct Charges(Mutex<BTreeMap<usize, Tracking>>);

struct Tracking {
    cell: Weak<ChargeCell>,
    #[cfg(feature = "record")]
    birth: Option<Birth>,
}

/// A key object's birth as its snapshot writes it: its stream, its delivery,
/// and, for a virtual one (delivery 0), its charge's admission number.
#[cfg(feature = "record")]
pub type Birth = (u32, u64, u64);

pub struct Payment {
    tracked: Option<(Arc<Charges>, Arc<ChargeCell>)>,
}

impl Payment {
    /// The sender paid for an arriving object and its ledger entries.
    #[cfg(feature = "record")]
    fn arrived() -> Self {
        Self { tracked: None }
    }
}

/// What a tracked charge is as a helper-end survivor: a key object, or an
/// agreement or send-key registry entry.
#[derive(Clone, Copy)]
pub enum Tracked {
    KeyObject,
    RegistryEntry,
    /// An agreement registry entry: a counted charge (recording.md,
    /// "Charges released by a run-wide count").
    AgreementEntry,
}
pub const KEY_OBJECT: Tracked = Tracked::KeyObject;
pub(crate) const REGISTRY_ENTRY: Tracked = Tracked::RegistryEntry;
pub(crate) const AGREEMENT_ENTRY: Tracked = Tracked::AgreementEntry;

impl Charges {
    /// Track `charge`, naming it as a survivor of `kind`.
    pub fn track(self: &Arc<Self>, charge: Charge, kind: Tracked) -> Payment {
        #[cfg(not(feature = "record"))]
        let cell = match kind {
            Tracked::AgreementEntry => ChargeCell::counted(charge),
            Tracked::KeyObject | Tracked::RegistryEntry => ChargeCell::new(charge),
        };
        #[cfg(feature = "record")]
        let cell = {
            let made = crate::recording::next_made().map(|(stream, ordinal)| {
                hirsel_tape_format::SurvivorName {
                    kind: match kind {
                        Tracked::KeyObject => hirsel_tape_format::SurvivorKind::KeyObject,
                        Tracked::RegistryEntry | Tracked::AgreementEntry => {
                            hirsel_tape_format::SurvivorKind::Agreement
                        }
                    },
                    stream,
                    ordinal,
                }
            });
            match kind {
                Tracked::AgreementEntry => ChargeCell::named_counted(charge, made),
                Tracked::KeyObject | Tracked::RegistryEntry => ChargeCell::named(charge, made),
            }
        };
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                Arc::as_ptr(&cell) as usize,
                Tracking {
                    cell: Arc::downgrade(&cell),
                    #[cfg(feature = "record")]
                    birth: None,
                },
            );
        Payment {
            tracked: Some((self.clone(), cell)),
        }
    }

    #[cfg(feature = "record")]
    fn born(&self, cell: &Arc<ChargeCell>, birth: Birth) {
        if let Some(tracking) = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&(Arc::as_ptr(cell) as usize))
        {
            tracking.birth = Some(birth);
        }
    }

    /// The charge of the key object born as `birth`, moved to a cell of its
    /// own for the object's snapshot arriving back in the replaying unit that
    /// paid it. The object that left still holds the charge: a replayed send
    /// or spawn delivers nothing, so it never drops there.
    #[cfg(feature = "record")]
    fn returned(self: &Arc<Self>, birth: Birth) -> Option<Payment> {
        let mut cells = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (&key, tracking) = cells
            .iter()
            .find(|(_, tracking)| tracking.birth == Some(birth))?;
        let left = tracking.cell.upgrade()?;
        let charge = left.take()?;
        cells.remove(&key);
        let cell = ChargeCell::named(charge, left.made);
        cells.insert(
            Arc::as_ptr(&cell) as usize,
            Tracking {
                cell: Arc::downgrade(&cell),
                birth: Some(birth),
            },
        );
        Some(Payment {
            tracked: Some((self.clone(), cell)),
        })
    }

    fn hand_over(&self, payer: Payer) -> (HandedOver, Vec<Charge>) {
        let mut handed = Vec::new();
        let mut refunds = Vec::new();
        for tracking in self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
        {
            if let Some(cell) = tracking.cell.upgrade()
                && let Some(charge) = cell.take_charge(payer)
            {
                handed.push(HandedCharge::new(&cell, charge.bytes()));
                refunds.push(charge);
            }
        }
        (handed, refunds)
    }
}

impl Payment {
    /// Refund the charge now: a counted charge that never became the
    /// holder's, so no count releases it.
    pub fn refund(self) {
        if let Some((_, cell)) = &self.tracked {
            drop(cell.take());
        }
    }

    /// A counted release of a tracked charge: `ChargeCell::release_paid`.
    #[cfg(feature = "record")]
    pub fn release_paid(self, local: Payer) -> Option<hirsel_tape_format::Credit> {
        self.tracked.as_ref()?.1.release_paid(local)
    }
}

impl Drop for Payment {
    fn drop(&mut self) {
        if let Some((charges, cell)) = &self.tracked {
            charges
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&(Arc::as_ptr(cell) as usize));
        }
    }
}

pub trait Resource: Send {
    #[cfg(feature = "record")]
    const TAG: u8;
    #[cfg(feature = "record")]
    fn origin(&mut self) -> &mut Origin;
    #[cfg(feature = "record")]
    fn write_snapshot(&self, body: &mut Vec<u8>);
}

#[cfg(not(feature = "record"))]
impl<T: Send> Resource for T {}

#[repr(C)]
struct Head {
    drop: unsafe fn(*mut u8),
    #[cfg(feature = "record")]
    tag: u8,
    #[cfg(feature = "record")]
    snapshot: unsafe fn(u64, Option<u64>) -> snapshot::Part,
}

#[repr(C)]
struct Slot<T> {
    head: Head,
    value: T,
}

pub fn hold<T: Resource>(value: T) -> u64 {
    unsafe fn drop_slot<T>(slot: *mut u8) {
        // SAFETY: the owned word came from hold::<T> and is consumed once.
        drop(unsafe { Box::from_raw(slot.cast::<Slot<T>>()) });
    }
    Box::into_raw(Box::new(Slot {
        head: Head {
            drop: drop_slot::<T>,
            #[cfg(feature = "record")]
            tag: T::TAG,
            #[cfg(feature = "record")]
            snapshot: snapshot::write::<T>,
        },
        value,
    })) as u64
}

#[derive(Clone, Copy)]
pub struct Origin {
    #[cfg(feature = "record")]
    birth: Option<(u32, u64, u64)>,
    #[cfg(feature = "record")]
    operand: Operand,
}

#[derive(Clone, Copy)]
enum PairMember {
    First,
    Second,
}

impl Origin {
    pub(crate) fn new(delivery: u64, opaque: bool, payment: &Payment) -> Self {
        #[cfg(feature = "record")]
        {
            let birth = payment
                .tracked
                .as_ref()
                .and_then(|(_, cell)| cell.made)
                .map(|name| (name.stream, delivery, name.ordinal));
            if let (Some((stream, delivery, admitted)), Some((charges, cell))) =
                (birth, &payment.tracked)
            {
                let admitted = if delivery == 0 { admitted } else { 0 };
                charges.born(cell, (stream, delivery, admitted));
            }
            Self {
                birth,
                operand: Operand::Delivery(if opaque { delivery } else { 0 }),
            }
        }
        #[cfg(not(feature = "record"))]
        {
            let _ = (delivery, opaque, payment);
            Self {}
        }
    }

    /// A key object that arrived in a replaying unit as its snapshot: its
    /// birth as written, and its new ordinal there as its operand.
    #[cfg(feature = "record")]
    pub fn arrived(birth: (u32, u64, u64), ordinal: u64) -> Self {
        Self {
            birth: Some(birth),
            operand: Operand::Arrival(ordinal),
        }
    }

    #[cfg(feature = "record")]
    fn captured(&self) -> bool {
        !matches!(self.operand, Operand::Delivery(0))
    }

    /// Its charge's number among the key object and registry entry charges
    /// its unit admitted: a name within that unit, counted in record and
    /// replay alike. 0 when no recording numbers it.
    pub(crate) fn admitted(&self) -> u64 {
        #[cfg(feature = "record")]
        {
            self.birth.map_or(0, |(_, _, admitted)| admitted)
        }
        #[cfg(not(feature = "record"))]
        0
    }

    #[cfg(feature = "record")]
    pub(crate) fn arrival(&self) -> Option<u64> {
        match self.operand {
            Operand::Arrival(ordinal) => Some(ordinal),
            _ => None,
        }
    }

    fn member(self, member: PairMember) -> Self {
        #[cfg(feature = "record")]
        {
            let mut origin = self;
            if let Operand::Delivery(ordinal @ 1..) = origin.operand {
                origin.operand = match member {
                    PairMember::First => Operand::First(ordinal),
                    PairMember::Second => Operand::Second(ordinal),
                };
            }
            origin
        }
        #[cfg(not(feature = "record"))]
        {
            let _ = member;
            self
        }
    }
}

/// # Safety
/// The live media handle stays borrowed through the call.
unsafe fn loan<'a, T: Resource>(handle: u64) -> &'a T {
    #[cfg(feature = "record")]
    unsafe {
        check_snapshot_type::<T>(handle)
    };
    unsafe { &(*(handle as *const Slot<T>)).value }
}

/// # Safety
/// The caller lends the live media handle exclusively.
unsafe fn loan_mut<'a, T: Resource>(handle: u64) -> &'a mut T {
    #[cfg(feature = "record")]
    unsafe {
        check_snapshot_type::<T>(handle)
    };
    unsafe { &mut (*(handle as *mut Slot<T>)).value }
}

/// # Safety
/// The uniquely owned media handle moves to this call.
unsafe fn take<T: Resource>(handle: u64) -> T {
    #[cfg(feature = "record")]
    unsafe {
        check_snapshot_type::<T>(handle)
    };
    unsafe { Box::from_raw(handle as *mut Slot<T>) }.value
}

/// The crossing layout gives each media type the same owner row. Check its
/// recorded tag before a typed use of the slot.
///
/// # Safety
/// The word names a live media slot.
#[cfg(feature = "record")]
unsafe fn check_snapshot_type<T: Resource>(handle: u64) {
    if unsafe { (*(handle as *const Head)).tag } != T::TAG {
        corrupt(b"MediaType");
    }
}

/// A replay that the tape contradicts: the replay faults Corrupt and the run stops.
pub(crate) fn corrupt(name: &'static [u8]) -> ! {
    #[cfg(feature = "record")]
    if let Some(group) = hirsel_rt_kernel::tasks::running::current_group() {
        group.abort_corrupt();
    }
    hirsel_rt_kernel::run_stop::stop_static(name)
}

/// # Safety
/// The live media handle moves to this call and is never used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_media_drop(_: *mut Context, handle: u64) {
    let handle = handle as *mut u8;
    // SAFETY: the first field of the pinned repr(C) slot is its own destructor.
    let drop = unsafe { (*handle.cast::<Head>()).drop };
    // A key object's drop is a take point, as a share's ticket drop is: a
    // charge its owner adopted is released by a counted `refund` take there
    // (recording.md, "Charges released by a run-wide count").
    #[cfg(feature = "record")]
    // SAFETY: as above; the head is read before the slot drops.
    if unsafe { (*handle.cast::<Head>()).tag } != <crate::secret::key_share::Share as Resource>::TAG
    {
        use hirsel_rt_kernel::recording::group::Group;
        let group = hirsel_rt_kernel::tasks::running::current_group();
        Group::reach(group);
        unsafe { drop(handle) };
        if let Some(group) = group.filter(|group| group.replaying()) {
            group.replay_counted();
        }
        return;
    }
    unsafe { drop(handle) };
}

/// Release ledger charges a schedule transition retired: a take point, as a
/// key object's drop is, so any adopted charge is released by a counted
/// `refund` take there and replay releases it at that take (recording.md,
/// "Charges released by a run-wide count").
pub(super) fn release_retired<T>(retired: T) {
    #[cfg(feature = "record")]
    {
        use hirsel_rt_kernel::recording::group::Group;
        let group = hirsel_rt_kernel::tasks::running::current_group();
        Group::reach(group);
        drop(retired);
        if let Some(group) = group.filter(|group| group.replaying()) {
            group.replay_counted();
        }
    }
    #[cfg(not(feature = "record"))]
    drop(retired);
}

/// # Safety
/// A recorded parent belongs to this running context and its synchronous tape.
unsafe fn issue_child(
    context: *mut Context,
    parent: Origin,
    operation: u8,
    fields: &[[u8; 8]],
    site: u64,
) -> Result<u64, hirsel_rt_kernel::provider::Outcome> {
    #[cfg(feature = "record")]
    {
        if !parent.captured() {
            return Ok(0);
        }
        use hirsel_rt_kernel::provider::{Buffer, IoError, Outcome};
        let mut wire = [0; 9];
        let mut args: Vec<&[u8]> = vec![parent.operand.wire(&mut wire)];
        args.extend(fields.iter().map(|field| field.as_slice()));
        let mut empty = Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        };
        // SAFETY: the running context and all operands outlive this synchronous issue.
        let out = unsafe {
            capture::issue(
                context,
                operation,
                capture::arguments(operation, 0, &args),
                capture::Delivery::Child { refusals: &[] },
                &mut empty,
                |_| Outcome::default(),
                site,
            )
        };
        if out.status != 0 || out.error != IoError::OK {
            Err(out)
        } else {
            Ok(out.value)
        }
    }
    #[cfg(not(feature = "record"))]
    {
        let _ = (context, parent, operation, fields, site);
        Ok(0)
    }
}
