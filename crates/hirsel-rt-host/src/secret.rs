//! TLS-5. Secret storage is never a language carrier. Each `Secret` value is one
//! holder of a designation slot; the last holder's drop releases the slot and its
//! charge, and the last designation of sealed bytes refunds the seal.
use crate::{
    entry::{SecretOperations, hirsel_core_capability_handle},
    host_file::{self, DYNAMIC_GRANT},
};
use hirsel_rt_kernel::{
    Context,
    funding::{
        Payer,
        charge::{Charge, ChargeCell, HandedCharge, HandedOver},
    },
    provider::{Buffer, IoError, Outcome, Provider, Request, STEP_DONE, Step},
};
#[doc(hidden)]
pub mod agreement;
#[cfg(feature = "record")]
pub mod capture;
pub mod hse1;
pub mod import;
mod import_state;
pub mod kdf;
pub mod key;
pub mod key_share;
mod mac;
mod mlkem;
pub use mlkem::{hirsel_core_mlkem_draw, hirsel_core_mlkem_shared};
pub mod sink;
pub use mac::*;
pub mod redact;
pub mod rights;
pub mod sign_generation;
pub mod ticket;
use hirsel_core_net::{
    Name, Pattern, SecretGrant, SecretGrantError, SecretPolicy, SecretSource, SecretUse,
    secret_aead::SecretBytes,
};
pub use kdf::hirsel_core_secret_derive_hmac_sha256;
use std::{
    io::Read,
    os::fd::BorrowedFd,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

static NEXT_DESIGNATION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_designation() -> u64 {
    NEXT_DESIGNATION.fetch_add(1, Ordering::Relaxed)
}
use zeroize::{Zeroize, Zeroizing};

/// A designation (recording.md, "Designations across units"): what made it,
/// numbered in the order of the unit that made it, and that unit's stream.
#[derive(Clone, Copy)]
pub struct Origin {
    pub made: Made,
    pub stream: u32,
}

#[derive(Clone, Copy)]
pub enum Made {
    /// The run's grant: the root's.
    Granted(u64),
    /// The `ordinal`th seal of its unit.
    Sealed(u64),
    /// Designated by its `SECRET_KDF` delivery position under a tape (0
    /// otherwise); opaque when its parent was.
    Derived {
        ordinal: u64,
        opaque: bool,
    },
    /// The `ordinal`th `secret.unwrap` of its unit; opaque when both the KEK and wrapped payload were.
    Unwrapped {
        ordinal: u64,
        opaque: bool,
    },
    /// A credential fetch (TLS-7), whose bytes the host sealed, designated
    /// by its delivery position under a tape (0 otherwise).
    Fetched(u64),
    GeneratedSigningKey(u64),
    /// A line read from the terminal by `stdin.read_secret`, designated by
    /// its `STDIN_SECRET` delivery position under a tape (0 otherwise).
    Prompted(u64),
    /// The agreed value of a share the program could not compute (`secret.agree`),
    /// designated by its `MEDIA_AGREEMENT` delivery position under a tape (0 otherwise).
    Agreed(u64),
    /// A KDF-only ML-KEM result in the unit's seal ordinal sequence.
    KemShared(u64),
}

impl Origin {
    /// A designation of the root's stream: a grant, or one made outside a
    /// unit's recording.
    pub fn root(made: Made) -> Self {
        Self { made, stream: 0 }
    }

    /// A designation the running unit makes: its stream, or the root's
    /// outside a recording.
    pub(crate) fn here(made: Made) -> Self {
        #[cfg(feature = "record")]
        let stream = crate::recording::current_stream();
        #[cfg(not(feature = "record"))]
        let stream = 0;
        Self { made, stream }
    }

    /// Whether the program never held these bytes: a grant, or a secret
    /// derived or unwrapped from one (TLS-5).
    pub fn opaque(self) -> bool {
        match self.made {
            Made::Granted(_)
            | Made::Fetched(_)
            | Made::GeneratedSigningKey(_)
            | Made::Prompted(_)
            | Made::Agreed(_)
            | Made::KemShared(_) => true,
            Made::Sealed(_) => false,
            Made::Derived { opaque, .. } | Made::Unwrapped { opaque, .. } => opaque,
        }
    }

    /// The tape's origin kind and ordinal (recording.md, Credentials).
    #[cfg(feature = "record")]
    pub(crate) fn wire(self) -> (u8, u64) {
        match self.made {
            Made::Granted(ordinal) => (0, ordinal),
            Made::Sealed(ordinal) => (1, ordinal),
            Made::Derived { ordinal, .. } => (2, ordinal),
            Made::Unwrapped { ordinal, .. } => (3, ordinal),
            Made::Fetched(ordinal) => (4, ordinal),
            Made::GeneratedSigningKey(ordinal) => (5, ordinal),
            Made::Prompted(ordinal) => (6, ordinal),
            Made::Agreed(ordinal) => (7, ordinal),
            Made::KemShared(ordinal) => (8, ordinal),
        }
    }

    /// The designation as every tape field writes it: origin kind `u8`,
    /// stream `u32`, ordinal `varint`.
    #[cfg(feature = "record")]
    pub fn put(self, out: &mut Vec<u8>) {
        let (kind, ordinal) = self.wire();
        out.push(kind);
        out.extend_from_slice(&self.stream.to_le_bytes());
        hirsel_tape_format::put_varint(out, ordinal);
    }
}

/// The running unit's stream and its next seal (or unwrap) ordinal, in
/// that unit's own order. Taken before the Secrets table is locked: a
/// unit's recording cell is never locked under it.
fn next_in_unit(unwrap: bool) -> (u32, u64) {
    #[cfg(feature = "record")]
    return crate::recording::next_designation(unwrap);
    #[cfg(not(feature = "record"))]
    {
        let _ = unwrap;
        (0, 0)
    }
}

#[derive(Clone)]
pub struct Secret {
    pub origin: Origin,
    pub policy: SecretPolicy,
    /// Whether the original host grant authorized only wrapping, before any narrowing.
    pub granted_wrap_only: bool,
    pub bytes: Option<Arc<SecretBytes>>,
    /// A sealed secret's charge, shared by every designation of its bytes.
    pub seal: Option<Arc<ChargeCell>>,
    pub import: Option<Arc<crate::secret::import::ImportMark>>,
}

pub struct Granted {
    pub record: SecretGrant,
    pub secret: Secret,
    pub designation: u64,
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_secret_ops: SecretOperations = SecretOperations {
    receive_rights: rights::bootstrap,
    bind: |bindings, views, index, (entries, workdir)| {
        // The linker writes an empty record for a parameter the run's
        // configuration does not grant: it is absent, not a source to name.
        if views[1].is_empty() {
            return Err(None);
        }
        let granted = read_scoped_grant(views, index, entries, workdir)
            .map_err(|detail| Some(detail.into_boxed_str()))?;
        bindings.add(Some(granted));
        Ok(())
    },
};

/// Reads one Secret grant record, or says why it has no usable bytes: the
/// refusal names the environment variable or file that would satisfy it and
/// whether that source is missing, unreadable or empty.
pub fn read_grant(views: [&[u8]; 3], index: u64) -> Result<Granted, String> {
    read_scoped_grant(views, index, None, None)
}

fn read_scoped_grant(
    [name, source, patterns]: [&[u8]; 3],
    index: u64,
    entries: Option<&mut rights::EntryRights>,
    workdir: Option<BorrowedFd<'_>>,
) -> Result<Granted, String> {
    let text = |view| std::str::from_utf8(view).ok();
    let invalid =
        || SecretGrantError::Source(String::from_utf8_lossy(source).into_owned()).to_string();
    let record = SecretGrant::new(
        text(name).ok_or_else(invalid)?,
        text(source).ok_or_else(invalid)?,
        text(patterns).ok_or_else(invalid)?,
    )
    .ok_or_else(invalid)?;
    Granted::read_scoped(record, index, entries, workdir)
}

/// Reads the material a Secret grant source designates, with the normal source diagnostics.
pub fn source_material(source: &SecretSource) -> Result<Zeroizing<Vec<u8>>, String> {
    scoped_material(source, None)
}

fn scoped_material(
    source: &SecretSource,
    workdir: Option<BorrowedFd<'_>>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let bytes = match source {
        SecretSource::Sealed(_) => return Err(SecretGrantError::Source(source.text()).to_string()),
        SecretSource::Env(name) => {
            use std::os::unix::ffi::OsStringExt;
            let value = std::env::var_os(name).ok_or_else(|| {
                format!("[secret] source environment variable `{name}` is not set")
            })?;
            let value = Zeroizing::new(value.into_vec());
            if value.is_empty() {
                return Err(format!(
                    "[secret] source environment variable `{name}` is empty"
                ));
            }
            value
        }
        SecretSource::File(path) => {
            let bytes = read_file("[secret] source file", path, workdir)?;
            if bytes.is_empty() {
                return Err(file_refusal("[secret] source file", path, "is empty"));
            }
            bytes
        }
        SecretSource::Dotenv { path, field } => {
            let file = read_file("[secret] source dotenv file", path, workdir)?;
            let name = field.as_str();
            let refusal = |reason: &str| {
                file_refusal(
                    "[secret] source dotenv file",
                    path,
                    &format!("field `{name}` {reason}"),
                )
            };
            let value = field.select(&file).ok_or_else(|| refusal("is missing"))?;
            if value.is_empty() {
                return Err(refusal("is empty"));
            }
            Zeroizing::new(value.to_vec())
        }
    };
    Ok(bytes)
}

impl Granted {
    pub fn read(record: SecretGrant, index: u64) -> Result<Self, String> {
        Self::read_scoped(record, index, None, None)
    }

    fn read_scoped(
        record: SecretGrant,
        index: u64,
        entries: Option<&mut rights::EntryRights>,
        workdir: Option<BorrowedFd<'_>>,
    ) -> Result<Self, String> {
        let policy = record.policy().clone();
        let bytes = match record.source() {
            source
                if matches!(source, SecretSource::Sealed(_))
                    || (entries.is_some() && matches!(source, SecretSource::Env(_))) =>
            {
                rights::EntryRights::material(
                    entries,
                    hirsel_core_net::secret_rights::ENTRY_SECRET,
                    index,
                    &policy.text(),
                )
                .ok_or_else(|| format!("SealedRightMissing({})", record.source()))?
            }
            source => Arc::new(SecretBytes::new(scoped_material(source, workdir)?)),
        };
        if let Some(max) = policy.redact().filter(|max| bytes.len() as u64 > *max) {
            return Err(format!(
                "[secret] source `{}` holds more than the {max} bytes of its policy's redact({max})",
                record.source()
            ));
        }
        if let Some(exact) = policy.exact_len().filter(|n| *n != bytes.len() as u64) {
            return Err(format!(
                "[secret] source `{}` must hold the {exact} bytes of its policy `{policy}`",
                record.source()
            ));
        }
        Ok(Self {
            secret: Secret::new(
                Origin::root(Made::Granted(index)),
                policy,
                Some(bytes),
                None,
            ),
            record,
            designation: next_designation(),
        })
    }
}

fn file_refusal(what: &str, path: &str, reason: &str) -> String {
    use std::path::Path;
    hirsel_core_ids::launch::path_grant_refusal(what, Path::new(path), Path::new(""), reason)
}

fn read_file(
    what: &str,
    path: &str,
    workdir: Option<BorrowedFd<'_>>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    let unreadable = |error: std::io::Error| {
        let reason = if error.kind() == std::io::ErrorKind::NotFound {
            "is missing".to_owned()
        } else {
            format!("is unreadable: {error}")
        };
        file_refusal(what, path, &reason)
    };
    let mut file = std::fs::File::from(
        crate::os::directory_grant::open_directory_at(
            workdir,
            std::path::Path::new(path),
            libc::O_RDONLY,
        )
        .map_err(unreadable)?,
    );
    let mut bytes = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0; 8192]);
    loop {
        let n = match file.read(&mut *chunk) {
            Ok(0) => return Ok(bytes),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(unreadable(e)),
        };
        let too_large = || unreadable(std::io::ErrorKind::OutOfMemory.into());
        let need = bytes.len().checked_add(n).ok_or_else(too_large)?;
        if need > bytes.capacity() {
            // Keep ownership of the old allocation until it has been wiped.
            let mut grown = Zeroizing::new(Vec::new());
            grown
                .try_reserve_exact(need.max(bytes.capacity().saturating_mul(2)))
                .map_err(|_| too_large())?;
            grown.extend_from_slice(&bytes);
            bytes = grown;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
}

pub(crate) struct TlsWrite {
    /// The name `tls.connect` verified, or the client name
    /// `tls.accept_verified` verified. A half from `tls.accept` has none
    /// (TLS-9), so no secret is ever sent or proved on it.
    pub(crate) name: Option<Name>,
    pub(crate) spent: bool,
    pub(crate) binding: hirsel_core_net::scram::Binding,
    /// The name as TLS-3 prints it, which `tls.verified_name` views; empty
    /// for none. Boxed, so the view stays put as records come and go.
    printed: Box<[u8]>,
    view: Box<Buffer>,
}

impl TlsWrite {
    pub(crate) fn new(name: Option<Name>, binding: hirsel_core_net::scram::Binding) -> Self {
        let mut printed: Box<[u8]> = name
            .as_ref()
            .map_or_else(Box::default, |name| name.text().into_bytes().into());
        let view = Box::new(Buffer {
            data: printed.as_mut_ptr(),
            len: printed.len(),
            capacity: 0,
        });
        Self {
            name,
            spent: false,
            binding,
            printed,
            view,
        }
    }

    /// The carrier viewing the printed name.
    pub(crate) fn printed(&self) -> &Buffer {
        debug_assert_eq!(self.view.len, self.printed.len());
        &self.view
    }
}

pub struct Entry {
    pub secret: Secret,
    /// Unique monotonic id for this designation, used for KEK invalidation.
    pub designation: u64,
    /// Host identity cache key: equals `designation` for direct designations,
    /// or the backing unwrap-cache entry's stable id for cached unwraps.
    pub identity_id: u64,
    /// Whether `identity_id` is backed by an active `secret.unwrap` LRU entry.
    pub unwrap_cached: bool,
    /// `None` for a grant registered by the launcher, which is never released.
    holders: Option<u64>,
    /// What `narrow` or `provide.secret` admitted for this designation.
    charge: Option<Arc<ChargeCell>>,
}

#[derive(Default)]
pub struct Secrets {
    entries: Vec<Option<Entry>>,
    free: Vec<usize>,
}

impl host_file::RunPart for Mutex<Secrets> {
    fn hand_over(&self, payer: Payer) -> HandedOver {
        let (charges, refunds) = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hand_over(payer);
        drop(refunds);
        charges
    }
}

impl Secrets {
    pub fn register(&mut self, secret: Secret) -> u64 {
        let designation = next_designation();
        self.insert(Entry {
            secret,
            designation,
            identity_id: designation,
            unwrap_cached: false,
            holders: None,
            charge: None,
        })
    }

    /// A `Secret` that arrives in a replaying unit (docs/recording.md, "Replay
    /// of a run with helpers"): its designation and policy, no bytes behind
    /// it, one holder and no charge, since its charges stay with the unit
    /// that paid them.
    #[cfg(feature = "record")]
    pub fn arrived(&mut self, origin: Origin, policy: SecretPolicy) -> u64 {
        let secret = Secret {
            origin,
            policy,
            bytes: None,
            seal: None,
            import: None,
            granted_wrap_only: false,
        };
        self.push(secret, None)
    }

    pub fn push(&mut self, secret: Secret, charge: Option<Charge>) -> u64 {
        let designation = next_designation();
        self.insert(Entry {
            secret,
            designation,
            identity_id: designation,
            unwrap_cached: false,
            holders: Some(1),
            charge: charge.map(ChargeCell::counted),
        })
    }

    pub(crate) fn push_unwrapped(
        &mut self,
        secret: Secret,
        charge: Option<Charge>,
        identity_id: u64,
    ) -> u64 {
        self.insert(Entry {
            secret,
            designation: next_designation(),
            identity_id,
            unwrap_cached: true,
            holders: Some(1),
            charge: charge.map(ChargeCell::counted),
        })
    }

    fn insert(&mut self, entry: Entry) -> u64 {
        // A slot is never recorded, only its designation's origin, so reuse is
        // invisible to replay (recording.md, Credentials).
        let index = match self.free.pop() {
            Some(index) => {
                self.entries[index] = Some(entry);
                index
            }
            None => {
                self.entries.push(Some(entry));
                self.entries.len() - 1
            }
        };
        DYNAMIC_GRANT | index as u64
    }

    fn try_entry(&mut self, handle: u64) -> Result<&mut Entry, hirsel_rt_kernel::run_stop::Stop> {
        self.entries[(handle & !DYNAMIC_GRANT) as usize]
            .as_mut()
            .ok_or_else(|| hirsel_rt_kernel::run_stop::Stop::from_static(b"SecretSlot"))
    }

    #[cfg(feature = "unit-check")]
    #[expect(
        clippy::expect_used,
        reason = "unit checks name only slots they granted"
    )]
    pub fn entry(&mut self, handle: u64) -> &mut Entry {
        self.try_entry(handle).expect("test secret slot")
    }

    /// Remove one holder; the last one's entry comes back to be dropped
    /// outside the table's lock.
    fn try_release(
        &mut self,
        handle: u64,
    ) -> Result<Option<Entry>, hirsel_rt_kernel::run_stop::Stop> {
        let entry = self.try_entry(handle)?;
        let Some(holders) = entry.holders.as_mut() else {
            return Ok(None);
        };
        *holders -= 1;
        if *holders != 0 {
            return Ok(None);
        }
        let index = (handle & !DYNAMIC_GRANT) as usize;
        self.free.push(index);
        Ok(self.entries[index].take())
    }

    /// At a helper's end: each charge that `payer`'s domain paid for a
    /// designation still held. Its old charge comes back to be dropped,
    /// refunding this domain, outside the table's lock.
    pub(crate) fn hand_over(&mut self, payer: Payer) -> (HandedOver, Vec<Charge>) {
        let mut handed = Vec::new();
        let mut refunds = Vec::new();
        for entry in self.entries.iter().flatten() {
            for (sealed, cell) in [(false, &entry.charge), (true, &entry.secret.seal)] {
                let Some(cell) = cell else { continue };
                if let Some(c) = cell.take_charge(payer) {
                    // Every designation of sealed bytes shares their origin,
                    // so the seal's name is the same from any of them.
                    #[cfg(feature = "record")]
                    let charge = {
                        use hirsel_tape_format::{SurvivorKind, SurvivorName};
                        let (origin, ordinal) = entry.secret.origin.wire();
                        let kind = if sealed {
                            SurvivorKind::Sealed { origin }
                        } else {
                            SurvivorKind::Designation { origin }
                        };
                        let stream = entry.secret.origin.stream;
                        HandedCharge::named(
                            cell,
                            c.bytes(),
                            SurvivorName {
                                kind,
                                stream,
                                ordinal,
                            },
                        )
                    };
                    #[cfg(not(feature = "record"))]
                    let charge = {
                        let _ = sealed;
                        HandedCharge::new(cell, c.bytes())
                    };
                    handed.push(charge);
                    refunds.push(c);
                }
            }
        }
        (handed, refunds)
    }
}

/// Release one holder of a Secret (TLS-5). Not a provider operation: no
/// replay point, no step, no frame. The drop is a take point (recording.md,
/// "Charges released by a run-wide count"): the paying unit's own last
/// release writes a `refund` take there for the designation's charge, then
/// one for the sealed bytes', and a replay takes them there, never from the
/// holder count.
/// # Safety
/// Context is running and the handle is a live Secret holder of this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_drop(context: *mut Context, handle: u64) {
    if handle & DYNAMIC_GRANT == 0 {
        return;
    }
    // SAFETY: the run's grants outlive its units.
    let run = unsafe { (*host_file::files(context)).registry.run_grants() };
    #[cfg(feature = "record")]
    let group = hirsel_rt_kernel::tasks::running::current_group();
    #[cfg(feature = "record")]
    hirsel_rt_kernel::recording::group::Group::reach(group);
    // SAFETY: the running task pins its context and its limit.
    #[cfg(feature = "record")]
    let local = unsafe { (*context).current.payer() };
    // A replay releases what this drop refunds only at its `refund` takes,
    // from the charges the unit keeps counted.
    #[cfg(feature = "record")]
    if let Some(group) = group.filter(|group| group.replaying()) {
        group.replay_counted();
    }
    let result = run
        .secrets()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .try_release(handle);
    match result {
        Ok(Some(entry)) => {
            if let Some(cache) = crate::os_tls::Cache::existing(run) {
                cache.on_secret_released(entry.designation, entry.identity_id, entry.unwrap_cached);
            }
            #[cfg(feature = "record")]
            if let Some(group) = group.filter(|group| !group.replaying()) {
                record_release(group, local, entry);
                return;
            }
            drop(entry);
        }
        Ok(None) => {}
        Err(stop) => hirsel_rt_kernel::run_stop::raise(stop),
    }
}

/// The last holder's release while recording: the designation's charge,
/// then the sealed bytes' once no other designation holds them, each with
/// its `refund` take when this unit pays it.
#[cfg(feature = "record")]
fn record_release(group: hirsel_rt_kernel::recording::group::Group, local: Payer, entry: Entry) {
    let Entry {
        secret: Secret { seal, .. },
        charge,
        ..
    } = entry;
    let last_seal = seal.and_then(Arc::into_inner);
    for cell in [charge.as_deref(), last_seal.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(credit) = cell.release_paid(local) {
            group.take_refund(credit);
        }
    }
}

/// `secret.share`: one more holder of the same designation.
/// # Safety
/// Context is running and the handle is a live Secret holder of this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_share(context: *mut Context, handle: u64) -> u64 {
    if handle & DYNAMIC_GRANT != 0 {
        // SAFETY: the run's grants outlive its units.
        let mut secrets = unsafe {
            (*host_file::files(context))
                .registry
                .run_grants()
                .secrets()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        match secrets.try_entry(handle) {
            Ok(entry) => {
                if let Some(holders) = &mut entry.holders {
                    *holders += 1;
                }
            }
            Err(stop) => {
                drop(secrets);
                hirsel_rt_kernel::run_stop::raise(stop);
            }
        }
    }
    handle
}

pub unsafe fn resolve_designation(context: *const Context, handle: u64) -> (u64, Secret) {
    unsafe {
        if handle & DYNAMIC_GRANT != 0 {
            let mut secrets = (*host_file::files(context))
                .registry
                .run_grants()
                .secrets()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match secrets.try_entry(handle) {
                Ok(entry) => (entry.designation, entry.secret.clone()),
                Err(stop) => {
                    drop(secrets);
                    hirsel_rt_kernel::run_stop::raise(stop);
                }
            }
        } else {
            let grant = hirsel_core_capability_handle(context, handle) as *const Granted;
            ((*grant).designation, (*grant).secret.clone())
        }
    }
}

pub unsafe fn resolve_identity(context: *const Context, handle: u64) -> (u64, Secret) {
    unsafe {
        if handle & DYNAMIC_GRANT != 0 {
            let mut secrets = (*host_file::files(context))
                .registry
                .run_grants()
                .secrets()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match secrets.try_entry(handle) {
                Ok(entry) => (entry.identity_id, entry.secret.clone()),
                Err(stop) => {
                    drop(secrets);
                    hirsel_rt_kernel::run_stop::raise(stop);
                }
            }
        } else {
            let grant = hirsel_core_capability_handle(context, handle) as *const Granted;
            ((*grant).designation, (*grant).secret.clone())
        }
    }
}

pub unsafe fn resolve(context: *const Context, handle: u64) -> Secret {
    unsafe { resolve_designation(context, handle).1 }
}

/// A new designation of `secret`, charged as `narrow` charges, to the
/// current limit; a refusal answers error tag 2 (`provide.secret`).
pub unsafe fn designate(context: *mut Context, secret: Secret) -> Outcome {
    unsafe {
        let charge = match admit((*context).current.payer(), secret.policy.pattern_bytes(), 0) {
            Ok(charge) => charge,
            Err(error) => return error,
        };
        let value = (*host_file::files(context))
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(secret, Some(charge));
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

pub(crate) unsafe fn policy(to: *const Buffer) -> Option<SecretPolicy> {
    let bytes = unsafe { crate::tls::bytes(&*to) };
    SecretPolicy::parse(std::str::from_utf8(bytes).ok()?)
}

pub(crate) const INVALID: Outcome = Outcome {
    error: IoError { tag: 1, code: 0 },
    value: 0,
    written: 0,
    status: 0,
    kind: 0,
};

pub(crate) fn admit(payer: Payer, pattern_bytes: u64, len: u64) -> Result<Charge, Outcome> {
    admit_size(payer, SecretGrant::logical_size(pattern_bytes, len))
}

fn admit_size(payer: Payer, size: Option<u64>) -> Result<Charge, Outcome> {
    match payer.admit(size) {
        #[expect(clippy::unwrap_used, reason = "a limit admits only a sized request")]
        Ok(()) => Ok(Charge::new(payer, size.unwrap())),
        Err(c) => Err(Outcome {
            error: IoError { tag: 2, code: 0 },
            value: c.requested,
            written: c.available,
            status: 0,
            kind: 0,
        }),
    }
}

pub unsafe fn store_sealed(
    context: *mut Context,
    policy: SecretPolicy,
    bytes: Option<Arc<SecretBytes>>,
    charge: Charge,
    origin: Option<Origin>,
) -> Outcome {
    let origin = origin.unwrap_or_else(|| {
        let (stream, ordinal) = next_in_unit(false);
        Origin {
            made: Made::Sealed(ordinal),
            stream,
        }
    });
    let mut secrets = unsafe {
        (*host_file::files(context))
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let value = secrets.push(
        Secret::new(origin, policy, bytes, Some(ChargeCell::counted(charge))),
        None,
    );
    Outcome {
        value,
        ..Outcome::default()
    }
}

/// On success, copies the bytes into a run-owned secret and wipes owned
/// source storage. On refusal, leaves the source and its charge untouched.
/// The caller owns the carrier and is responsible for moving or dropping it.
///
/// # Safety
/// The source is exclusively owned and both initialized carriers are pinned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_seal(
    context: *mut Context,
    source: *const Buffer,
    to: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        let Some(policy) = policy(to) else {
            return INVALID;
        };
        let bytes = crate::tls::bytes(&*source);
        // The sealer knows the length, so an over-class seal is refused here.
        if policy.uses().permits(SecretUse::TLS_TICKET) || !policy.fits(bytes.len() as u64) {
            return INVALID;
        }
        let charge = match admit(
            (*context).current.payer(),
            policy.pattern_bytes(),
            bytes.len() as u64,
        ) {
            Ok(charge) => charge,
            Err(error) => return error,
        };
        let owned = Arc::new(SecretBytes::new(Zeroizing::new(bytes.to_vec())));
        if (*source).capacity != 0 && (*source).len != 0 {
            std::slice::from_raw_parts_mut((*source).data, (*source).len).zeroize();
        }
        store_sealed(context, policy, Some(owned), charge, None)
    }
}

/// # Safety
/// A live Secret from this run and a pinned initialized String carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_narrow(
    context: *mut Context,
    s: u64,
    to: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let Some(requested) = policy(to) else {
            return INVALID;
        };
        let mut secret = resolve(context, s);
        let Some(policy) = secret.policy.intersect(&requested) else {
            return INVALID;
        };
        let charge = match admit((*context).current.payer(), policy.pattern_bytes(), 0) {
            Ok(charge) => charge,
            Err(error) => return error,
        };
        secret.policy = policy;
        let value = (*host_file::files(context))
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(secret, Some(charge));
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

#[repr(C)]
pub struct SendRequest {
    pub(crate) network: crate::net::NetworkRequest,
    /// SEND_SECRET: the whole message, built from the request's `wire`
    /// buffer and the marks in `send_tail`. SCRAM: the proof, sent between
    /// the request's buffer and its tail.
    pub secret: Buffer,
    /// Each secret's origin and `tls_send` patterns, in `secrets` order.
    pub designations: Vec<(Origin, Arc<[Pattern]>)>,
    pub(crate) committed: usize,
    /// On a served stream: the Secrets its server receives, narrowed to the
    /// stream's name (`provide.secret`), and `secret` is empty.
    pub narrowed: Option<Vec<Secret>>,
}
