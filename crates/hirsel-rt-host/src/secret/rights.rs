//! The receiver of the launcher's secret rights (docs/spec/launch.md "Secret rights"):
//! the runtime reads the whole descriptor before any worker or guest code runs and holds
//! each right as a granted `Secret`. The program reaches one only as a `Secret` holder.
use super::{Made, Origin, Secret, Secrets};
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_net::{
    CredGrant, GrantRule, SecretPolicy,
    secret_aead::SecretBytes,
    secret_rights::{
        self, ENTRY_CRED, ENTRY_SECRET, MAX_LEN, SECRET_RIGHTS_ENV, SecretRight, decode,
        designation,
    },
};
use hirsel_rt_kernel::Context;
use std::{
    io::{self, Read},
    os::fd::{AsRawFd, OwnedFd},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

/// Grant ordinals of secret rights start above every entry grant's.
const FIRST_ORDINAL: u64 = 1 << 32;

static RIGHTS: Mutex<Vec<(u64, Secret)>> = Mutex::new(Vec::new());
static ENTRIES: Mutex<Vec<(u64, Secret)>> = Mutex::new(Vec::new());

pub(crate) type Receive =
    unsafe fn(bool) -> io::Result<Option<hirsel_rt_kernel::installed::Installed<Box<SeatRights>>>>;

/// One of the three connected Unix streams of a streamed Fleet seat's journal slot right.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JournalStream {
    Data,
    Control,
    Object,
}

/// Runner-private launch rights pinned by one Execution's OS provider.
pub struct SeatRights {
    open: Vec<u8>,
    seat: Option<BucketRights>,
    archive: [Option<BucketRights>; 4],
    inspection_scope: Vec<u8>,
    text: [String; 5],
    journal_data: Mutex<Option<OwnedFd>>,
    journal_control: Mutex<Option<OwnedFd>>,
    journal_object: Mutex<Option<OwnedFd>>,
}

struct BucketRights {
    net: crate::net::RulesStorage,
    cred: crate::cred::Granted,
}

fn verify_journal_stream(fd: OwnedFd) -> io::Result<OwnedFd> {
    // SAFETY: getsockopt and getsockname query kernel state for an owned descriptor.
    unsafe {
        let mut kind: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&kind) as libc::socklen_t;
        if libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &mut len,
        ) < 0
            || kind != libc::SOCK_STREAM
        {
            return Err(refusal());
        }
        let mut listening: libc::c_int = 0;
        let mut listening_len = std::mem::size_of_val(&listening) as libc::socklen_t;
        if libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_ACCEPTCONN,
            (&raw mut listening).cast(),
            &mut listening_len,
        ) < 0
            || listening != 0
        {
            return Err(refusal());
        }
        let mut addr: libc::sockaddr_storage = std::mem::zeroed();
        let mut addr_len = std::mem::size_of_val(&addr) as libc::socklen_t;
        if libc::getsockname(fd.as_raw_fd(), (&raw mut addr).cast(), &mut addr_len) < 0
            || addr.ss_family != libc::AF_UNIX as libc::sa_family_t
        {
            return Err(refusal());
        }
    }
    let stream = UnixStream::from(fd.try_clone()?);
    if !stream.local_addr()?.is_unnamed() || !stream.peer_addr()?.is_unnamed() {
        return Err(refusal());
    }
    stream.set_nonblocking(true)?;
    Ok(fd)
}

fn parse_journal_fd(record: SecretRight, secret_fd: i32) -> io::Result<i32> {
    if record.policy != "fd" {
        return Err(refusal());
    }
    let fd: i32 = std::str::from_utf8(&record.material)
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|&fd| fd > libc::STDERR_FILENO && fd != secret_fd && !(4..=7).contains(&fd))
        .ok_or_else(refusal)?;
    Ok(fd)
}

impl SeatRights {
    pub(crate) fn has_endpoint(&self) -> bool {
        !self.text[0].is_empty()
    }

    fn load(
        mut records: Vec<SecretRight>,
        allow_fd: Option<i32>,
        packed_journal: bool,
    ) -> io::Result<Self> {
        use secret_rights::*;
        let present = |set| records.iter().any(|r| r.label >> 32 == u64::from(set));
        let has_seat = present(FLEET_SEAT);
        // The launcher sends no right for an empty prefix.
        let has_prefix = records
            .iter()
            .any(|r| r.label == label(FLEET_SEAT, SEAT_PREFIX));
        let has_archive = ArchiveRole::ALL.map(|role| present(role.set()));
        let mut get = |set, number| {
            let at = records.iter().position(|r| r.label == label(set, number))?;
            Some(records.swap_remove(at))
        };
        let open = match (has_archive, get(FLEET_ARCHIVE_OPEN, 0)) {
            ([true, true, false, false], Some(record)) if record.policy == "codec" => {
                record.material.to_vec()
            }
            ([false, false, _, false] | [false, false, false, true], None) => Vec::new(),
            _ => return Err(refusal()),
        };
        let inspection_scope = if has_archive[3] {
            if has_seat || allow_fd.is_none() {
                return Err(refusal());
            }
            get(ArchiveRole::Inspect.set(), ARCHIVE_INSPECTION_SCOPE)
                .filter(|record| record.policy == "codec")
                .ok_or_else(refusal)?
                .material
                .to_vec()
        } else {
            Vec::new()
        };
        let mut text = |number| {
            let record = get(FLEET_SEAT, number)?;
            if record.policy != "text" {
                return None;
            }
            String::from_utf8(record.material.to_vec()).ok()
        };
        let mut text = if has_seat {
            [
                text(SEAT_ENDPOINT).ok_or_else(refusal)?,
                text(SEAT_REGION).ok_or_else(refusal)?,
                text(SEAT_BUCKET).ok_or_else(refusal)?,
                if has_prefix {
                    text(SEAT_PREFIX).ok_or_else(refusal)?
                } else {
                    String::new()
                },
                String::new(),
            ]
        } else {
            Default::default()
        };
        let (journal_data, journal_control, journal_object) = match (
            get(FLEET_SEAT, SEAT_JOURNAL_DATA),
            get(FLEET_SEAT, SEAT_JOURNAL_CONTROL),
            get(FLEET_SEAT, SEAT_JOURNAL_OBJECT),
        ) {
            (None, None, None) => (None, None, None),
            (Some(data), Some(control), Some(object)) => {
                let secret_fd = allow_fd.ok_or_else(refusal)?;
                if packed_journal {
                    return Err(refusal());
                }
                let data_fd = parse_journal_fd(data, secret_fd)?;
                let control_fd = parse_journal_fd(control, secret_fd)?;
                let object_fd = parse_journal_fd(object, secret_fd)?;
                if data_fd == control_fd || data_fd == object_fd || control_fd == object_fd {
                    return Err(refusal());
                }
                let data = verify_journal_stream(crate::entry::take_inherited(data_fd)?)?;
                let control = verify_journal_stream(crate::entry::take_inherited(control_fd)?)?;
                let object = verify_journal_stream(crate::entry::take_inherited(object_fd)?)?;
                (Some(data), Some(control), Some(object))
            }
            _ => return Err(refusal()),
        };
        let streamed = journal_data.is_some() || packed_journal;
        if streamed && !has_seat {
            return Err(refusal());
        }
        let mut load = |set, role: Option<ArchiveRole>| -> io::Result<BucketRights> {
            let net = get(set, SEAT_NET).ok_or_else(refusal)?;
            if net.policy != "net" {
                return Err(refusal());
            }
            let rules = std::str::from_utf8(&net.material)
                .map_err(|_| refusal())?
                .split(';')
                .map(GrantRule::parse)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| refusal())?;
            let source = get(set, SEAT_CRED).ok_or_else(refusal)?;
            let name = std::str::from_utf8(&source.material).map_err(|_| refusal())?;
            if source.policy != "kdf"
                || !matches!(
                    hirsel_core_net::CredSource::parse(name),
                    Ok(hirsel_core_net::CredSource::Sealed(_))
                )
            {
                return Err(refusal());
            }
            if let Some(role) = role
                && name.strip_prefix("sealed:") != Some(role.name())
            {
                return Err(refusal());
            }
            let record = CredGrant::new(
                role.map_or("fleet_seat", ArchiveRole::name),
                name,
                &source.policy,
            )
            .map_err(|_| refusal())?;
            let mut cred = crate::cred::Granted::bound(record, 0, hirsel_core_net::imds_ttl_s()?)
                .ok_or_else(refusal)?;
            let material = get(set, SEAT_CRED_MATERIAL)
                .filter(|r| r.policy == source.policy)
                .ok_or_else(refusal)?;
            cred.sealed = Some(Arc::new(SecretBytes::new(material.material)));
            Ok(BucketRights {
                net: crate::net::RulesStorage::new(rules),
                cred,
            })
        };
        // A streamed Fleet seat carries no bucket credential or Net in set 3; an old right
        // that still includes them is left unconsumed and refused below.
        let seat = (has_seat && !streamed)
            .then(|| load(FLEET_SEAT, None))
            .transpose()?;
        let mut archive = [None, None, None, None];
        for (index, role) in ArchiveRole::ALL.into_iter().enumerate() {
            if has_archive[index] {
                archive[index] = Some(load(role.set(), Some(role))?);
            }
        }
        if let Some(job) = get(FLEET_SEAT, SEAT_ERASE_JOB) {
            if allow_fd.is_none()
                || has_archive.into_iter().any(|present| present)
                || streamed
                || job.policy != "text"
                || job.material.is_empty()
                || job.material.len() > 2 * MAX_ERASE_JOB_BYTES
            {
                return Err(refusal());
            }
            text[4] = String::from_utf8(job.material.to_vec()).map_err(|_| refusal())?;
        }
        if !records.is_empty() {
            return Err(refusal());
        }
        Ok(Self {
            seat,
            archive,
            inspection_scope,
            text,
            open,
            journal_data: Mutex::new(journal_data),
            journal_control: Mutex::new(journal_control),
            journal_object: Mutex::new(journal_object),
        })
    }

    /// The rights descriptor on a Start order to the pack host.
    pub fn receive(pipe: OwnedFd, streamed: bool) -> io::Result<Self> {
        Self::load(read_descriptor(pipe)?, None, streamed)
    }

    /// Attach the connected journal slot streams (data, control, object link) received over the
    /// pack host order stream.
    pub fn attach_journal(
        &mut self,
        data: OwnedFd,
        control: OwnedFd,
        object: OwnedFd,
    ) -> io::Result<()> {
        if self.seat.is_some() || !self.has_endpoint() {
            return Err(refusal());
        }
        let mut data_slot = self
            .journal_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut control_slot = self
            .journal_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut object_slot = self
            .journal_object
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if data_slot.is_some() || control_slot.is_some() || object_slot.is_some() {
            return Err(refusal());
        }
        *data_slot = Some(verify_journal_stream(data)?);
        *control_slot = Some(verify_journal_stream(control)?);
        *object_slot = Some(verify_journal_stream(object)?);
        Ok(())
    }

    /// Whether this seat carries a streamed Fleet journal slot right.
    fn has_journal(&self) -> bool {
        self.journal_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
            || self
                .journal_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            || self
                .journal_object
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
    }
}

fn refusal() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "secret rights are not this launcher's",
    )
}

/// Every right of the descriptor behind `pipe`, read to its end.
fn read_descriptor(pipe: OwnedFd) -> io::Result<Vec<SecretRight>> {
    // SAFETY: fstat fills the zeroed record for an owned descriptor.
    let fifo = unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        libc::fstat(pipe.as_raw_fd(), &mut stat) == 0
            && stat.st_mode & libc::S_IFMT == libc::S_IFIFO
    };
    if !fifo {
        return Err(refusal());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_LEN + 1));
    std::fs::File::from(pipe)
        .take(MAX_LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_LEN {
        return Err(refusal());
    }
    decode(&bytes).ok_or_else(refusal)
}

fn secret(right: SecretRight, ordinal: u64) -> io::Result<Secret> {
    let policy = SecretPolicy::parse(&right.policy).ok_or_else(refusal)?;
    if !policy.fits(right.material.len() as u64) {
        return Err(refusal());
    }
    Ok(Secret::new(
        Origin::root(Made::Granted(ordinal)),
        policy,
        Some(Arc::new(SecretBytes::new(right.material))),
        None,
    ))
}

fn public_rights(rights: Vec<SecretRight>) -> io::Result<Vec<(u64, Secret)>> {
    if rights
        .iter()
        .any(|r| secret_rights::private_bucket_set((r.label >> 32) as u32))
    {
        return Err(refusal());
    }
    rights
        .into_iter()
        .zip(FIRST_ORDINAL..)
        .map(|(right, ordinal)| Ok((right.label, secret(right, ordinal)?)))
        .collect()
}

/// Receives the public Secret grants of the descriptor.
pub fn receive(pipe: OwnedFd) -> io::Result<Vec<(u64, Secret)>> {
    public_rights(read_descriptor(pipe)?)
}

/// Runs once before any worker or guest code. Without the launcher's designation this
/// process holds no secret right. Only a serving wake can take journal streams.
/// # Safety
/// No other thread exists, and the launcher transferred the designated descriptor.
pub(crate) unsafe fn bootstrap(
    wake: bool,
) -> io::Result<Option<hirsel_rt_kernel::installed::Installed<Box<SeatRights>>>> {
    let Some(value) = std::env::var_os(SECRET_RIGHTS_ENV) else {
        return Ok(None);
    };
    // SAFETY: the environment is read before any other thread starts.
    unsafe { std::env::remove_var(SECRET_RIGHTS_ENV) };
    let value = value.to_str().ok_or_else(refusal)?;
    let fd: i32 = value
        .split_once(':')
        .and_then(|(_, fd)| fd.parse().ok())
        .filter(|fd| *fd > libc::STDERR_FILENO)
        .ok_or_else(refusal)?;
    // SAFETY: getppid has no failure.
    if value != designation(unsafe { libc::getppid() }, fd) {
        return Err(refusal());
    }
    let (seat, public): (Vec<_>, Vec<_>) = read_descriptor(crate::entry::take_inherited(fd)?)?
        .into_iter()
        .partition(|right| secret_rights::private_bucket_set((right.label >> 32) as u32));
    let seat = (!seat.is_empty())
        .then(|| SeatRights::load(seat, Some(fd), false))
        .transpose()?;
    let mut rights = public_rights(public)?;
    // Only the corresponding typed entry can receive its binding. In particular,
    // a credential document cannot be enumerated through runner.secret_rights.
    *ENTRIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = rights
        .extract_if(.., |(label, _)| {
            matches!((*label >> 32) as u32, ENTRY_SECRET | ENTRY_CRED)
        })
        .collect();
    *RIGHTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = rights;
    if seat.as_ref().is_some_and(|seat| {
        (wake && !seat.inspection_scope.is_empty()) || (!wake && seat.has_journal())
    }) {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(seat.map(|seat| hirsel_rt_kernel::installed::Installed::new(Box::new(seat))))
}

/// `what` 1 is the label of right `index`, 0 for none; `what` 0 is a new holder of its
/// `Secret` in `secrets`, 0 for none.
pub fn take(rights: &[(u64, Secret)], secrets: &mut Secrets, index: u64, what: u64) -> u64 {
    let Some((label, secret)) = usize::try_from(index).ok().and_then(|at| rights.get(at)) else {
        return 0;
    };
    match what {
        0 => secrets.push(secret.clone(), None),
        1 => *label,
        _ => 0,
    }
}

/// Read one secret right of this process.
/// # Safety
/// The guest entry pins the context and its host files on this worker.
pub unsafe fn right(context: *mut Context, index: u64, what: u64) -> u64 {
    let rights = RIGHTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: the run's grants outlive its units.
    let mut secrets = unsafe {
        (*crate::host_file::files(context))
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    take(&rights, &mut secrets, index, what)
}

/// Read one Runner-private right. The opened Execution owns the underlying designations.
///
/// # Safety
/// The guest entry pins the context and its host files on this worker.
pub unsafe fn seat(context: *mut Context, index: u64, role: u64) -> u64 {
    // SAFETY: the live context pins its configuration. Only the OS provider owns seats.
    let provider = unsafe { &*(*(*context).run).provider };
    if !crate::os::owns(provider) {
        return 0;
    }
    // SAFETY: the checked provider callbacks identify this as an OS provider.
    let os = unsafe { &*provider.state.cast::<crate::os::OsProvider>() };
    let Some(seat) = os.seat.as_ref().map(|seat| &***seat) else {
        return 0;
    };
    let bucket = match role {
        0 | 1 => seat.seat.as_ref(),
        6..=11 => seat.archive[((role - 6) / 2) as usize].as_ref(),
        15 | 16 => seat.archive[3].as_ref(),
        _ => None,
    };
    match role {
        0 | 6 | 8 | 10 | 15 => unsafe {
            let Some(bucket) = bucket else { return 0 };
            (*crate::host_file::files(context))
                .registry
                .grant(*provider, bucket.net.handle())
        },
        1 | 7 | 9 | 11 | 16 => unsafe {
            let Some(bucket) = bucket else { return 0 };
            (*crate::host_file::files(context)).registry.host_grant(
                *provider,
                std::ptr::from_ref(&bucket.cred) as u64,
                GrantKind::Cred as u8,
            )
        },
        12 => seat.open.len() as u64,
        17 => seat.inspection_scope.len() as u64,
        18 => usize::try_from(index)
            .ok()
            .and_then(|at| seat.inspection_scope.get(at))
            .copied()
            .unwrap_or(0)
            .into(),
        13 => usize::try_from(index)
            .ok()
            .and_then(|at| seat.open.get(at))
            .copied()
            .unwrap_or(0)
            .into(),
        3 => seat
            .text
            .get(index as usize)
            .map_or(0, |text| text.len() as u64),
        4 => seat.text.get((index >> 32) as usize).map_or(0, |text| {
            text.as_bytes()
                .get(index as u32 as usize)
                .copied()
                .unwrap_or(0)
                .into()
        }),
        _ => 0,
    }
}

/// Take one streamed journal slot descriptor from this Execution's Fleet seat.
///
/// # Safety
/// The guest entry pins the context and its host files on this worker.
pub unsafe fn take_seat_journal(context: *mut Context, which: JournalStream) -> Option<OwnedFd> {
    // SAFETY: the live context pins its configuration. Only the OS provider owns seats.
    let provider = unsafe { &*(*(*context).run).provider };
    if !crate::os::owns(provider) {
        return None;
    }
    // SAFETY: the checked provider callbacks identify this as an OS provider.
    let os = unsafe { &*provider.state.cast::<crate::os::OsProvider>() };
    let seat = os.seat.as_ref().map(|seat| &***seat)?;
    let slot = match which {
        JournalStream::Data => &seat.journal_data,
        JournalStream::Control => &seat.journal_control,
        JournalStream::Object => &seat.journal_object,
    };
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

pub(crate) fn entry(set: u32, index: u64, policy: &str) -> Option<Arc<SecretBytes>> {
    let label = hirsel_core_net::secret_rights::label(set, u32::try_from(index).ok()?);
    let mut rights = ENTRIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut matches = rights
        .iter()
        .enumerate()
        .filter(|(_, (key, _))| *key == label);
    let (at, (_, secret)) = matches.next()?;
    if secret.policy.text() != policy || matches.next().is_some() {
        return None;
    }
    rights.swap_remove(at).1.bytes
}

/// The isolated runtime fixture checks streamed seat bootstrap and legacy refusals.
///
/// # Safety
/// Only the fixture's startup thread may read the parent-designated descriptors.
#[cfg(feature = "unit-check")]
pub unsafe fn inspect_streamed_bootstrap_for_test(wake: bool) -> io::Result<()> {
    // SAFETY: the fixture supplies the startup pipe and journal sockets in its child process.
    let installed = unsafe { bootstrap(wake) }?.ok_or_else(refusal)?;
    let rights = &**installed;
    assert!(rights.seat.is_none());
    assert!(rights.has_endpoint());
    assert!(
        rights
            .journal_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    );
    assert!(
        rights
            .journal_control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    );
    assert!(
        rights
            .journal_object
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    );
    Ok(())
}

/// The isolated runtime fixture reads the imported scope and checks role separation.
///
/// # Safety
/// Only the fixture's startup thread may read the parent-designated descriptor.
#[cfg(feature = "unit-check")]
pub unsafe fn inspect_archive_bootstrap_for_test(wake: bool) -> io::Result<Vec<u8>> {
    // SAFETY: the fixture supplies the sole startup descriptor in its child process.
    let installed = unsafe { bootstrap(wake) }?.ok_or_else(refusal)?;
    let rights = &**installed;
    assert!(rights.archive[3].is_some());
    assert!(rights.archive[..3].iter().all(Option::is_none));
    assert!(rights.seat.is_none());
    assert!(rights.open.is_empty());
    assert!(
        RIGHTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    );
    Ok(rights.inspection_scope.clone())
}
