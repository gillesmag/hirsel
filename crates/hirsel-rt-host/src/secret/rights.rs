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

/// One of a Bucket fork worker's fork links (`FORK_PLACE_LINK`, `FORK_CODE_LINK`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ForkLink {
    Place,
    Code,
}

/// Runner-private launch rights pinned by one Execution's OS provider.
pub struct SeatRights {
    seat: Option<BucketRights>,
    text: [String; 9],
    checkpoint_key: Option<Secret>,
    journal_data: Mutex<Option<OwnedFd>>,
    journal_control: Mutex<Option<OwnedFd>>,
    journal_object: Mutex<Option<OwnedFd>>,
    fork_place: Mutex<Option<OwnedFd>>,
    fork_code: Mutex<Option<OwnedFd>>,
    workspace: Option<Box<dyn Workspace>>,
    /// The launch's credential rights by label (sets `EDGE_DNS_CRED` and `BUCKET_TOOL_CRED`),
    /// each a sealed `Cred`.
    cred_rights: Box<[(u64, crate::cred::Granted)]>,
}

/// The host side of a streamed seat's workspace (packing.md "Packed Places"): the host
/// that funds the Unit's root limit from outside it lends that root phase room and takes
/// it back. The kernel widens the root only after `lend` admits the bytes.
pub trait Workspace: Send + Sync {
    /// Admit `bytes` more for the Unit root: the ceiling the root's limit may not pass,
    /// the class line's `memory_bytes`, or the bytes still available when refused.
    fn lend(&self, bytes: u64) -> Result<u64, u64>;
    /// Take back `bytes` the root gave back or the kernel refused.
    fn repay(&self, bytes: u64);
}

/// A dedicated streamed seat's workspace: its own process funds the Unit root, so every
/// lend up to the ceiling is admitted and nothing goes back to a pool.
struct DedicatedWorkspace {
    ceiling: u64,
}

impl Workspace for DedicatedWorkspace {
    fn lend(&self, _bytes: u64) -> Result<u64, u64> {
        Ok(self.ceiling)
    }

    fn repay(&self, _bytes: u64) {}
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
        // A credential right is a dedicated process's own: a packed seat takes none.
        let mut cred_rights: Vec<(u64, crate::cred::Granted)> = Vec::new();
        for right in records.extract_if(.., |r| cred_set((r.label >> 32) as u32)) {
            let dns = right.label >> 32 == u64::from(EDGE_DNS_CRED);
            if allow_fd.is_none()
                || right.policy != "kdf"
                || (!dns && !matches!(right.label as u32, BUCKET_READER | BUCKET_WRITER))
                || cred_rights.iter().any(|(label, _)| *label == right.label)
                || !crate::cred::valid_private_document(&right.material, dns)
            {
                return Err(refusal());
            }
            let (name, source) = if dns {
                ("edge_dns", "sealed:edge_dns")
            } else {
                ("bucket_tool", "sealed:bucket_tool")
            };
            let record = CredGrant::new(name, source, &right.policy).map_err(|_| refusal())?;
            let mut cred = crate::cred::Granted::bound(record, 0, hirsel_rt_reactor::imds_ttl_s()?);
            cred.sealed = Some(Arc::new(SecretBytes::new(right.material)));
            cred_rights.push((right.label, cred));
        }
        let present = |set| records.iter().any(|r| r.label >> 32 == u64::from(set));
        let has_seat = present(FLEET_SEAT);
        // The launcher sends no right for an empty prefix.
        let has_prefix = records
            .iter()
            .any(|r| r.label == label(FLEET_SEAT, SEAT_PREFIX));
        let mut get = |set, number| {
            let at = records.iter().position(|r| r.label == label(set, number))?;
            Some(records.swap_remove(at))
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
                String::new(),
                String::new(),
                String::new(),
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
        // A fork worker's set-3 right carries its coordinates and fork links only: no
        // journal slot, credential, Net or checkpoint key. A code link needs a
        // place link beside it.
        let (fork_place, fork_code) = match (
            get(FLEET_SEAT, FORK_PLACE_LINK),
            get(FLEET_SEAT, FORK_CODE_LINK),
        ) {
            (None, None) => (None, None),
            (Some(place), code) => {
                let secret_fd = allow_fd.ok_or_else(refusal)?;
                if packed_journal || journal_data.is_some() || !cred_rights.is_empty() {
                    return Err(refusal());
                }
                let place_fd = parse_journal_fd(place, secret_fd)?;
                let code_fd = code
                    .map(|code| parse_journal_fd(code, secret_fd))
                    .transpose()?;
                if code_fd == Some(place_fd) {
                    return Err(refusal());
                }
                let place = verify_journal_stream(crate::entry::take_inherited(place_fd)?)?;
                let code = code_fd
                    .map(|fd| verify_journal_stream(crate::entry::take_inherited(fd)?))
                    .transpose()?;
                (Some(place), code)
            }
            (None, Some(_)) => return Err(refusal()),
        };
        // A dedicated streamed seat states its workspace ceiling; no other seat may.
        let workspace = match get(FLEET_SEAT, SEAT_WORKSPACE_CEILING) {
            None if journal_data.is_none() => None,
            Some(ceiling) if journal_data.is_some() && ceiling.policy == "text" => {
                let ceiling = std::str::from_utf8(&ceiling.material)
                    .ok()
                    .and_then(|text| text.parse::<u64>().ok())
                    .ok_or_else(refusal)?;
                Some(Box::new(DedicatedWorkspace { ceiling }) as Box<dyn Workspace>)
            }
            _ => return Err(refusal()),
        };
        let streamed = journal_data.is_some() || packed_journal || fork_place.is_some();
        if streamed && !has_seat {
            return Err(refusal());
        }
        let mut load = |set| -> io::Result<BucketRights> {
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
            let record =
                CredGrant::new("fleet_seat", name, &source.policy).map_err(|_| refusal())?;
            if source.policy != "kdf"
                || !matches!(record.source(), hirsel_core_net::CredSource::Sealed(_))
            {
                return Err(refusal());
            }
            let mut cred = crate::cred::Granted::bound(record, 0, hirsel_rt_reactor::imds_ttl_s()?);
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
            .then(|| load(FLEET_SEAT))
            .transpose()?;
        // A streamed seat never holds the custody key: its journal helper signs its
        // base MANIFESTs for the Store the Catalog bound to its slot (STORE-SPEC §15.3).
        let checkpoint_key = match get(FLEET_SEAT, SEAT_CHECKPOINT_KEY) {
            Some(right) if has_seat && !streamed && right.policy == "sign(ed25519)" => {
                for (field, slot) in [
                    (SEAT_CHECKPOINT_DEPLOYMENT, 6),
                    (SEAT_CHECKPOINT_TENANT, 7),
                    (SEAT_CHECKPOINT_SIGNER, 8),
                ] {
                    let part = get(FLEET_SEAT, field)
                        .filter(|r| r.policy == "text")
                        .ok_or_else(refusal)?;
                    text[slot] =
                        String::from_utf8(part.material.to_vec()).map_err(|_| refusal())?;
                }
                let public = hirsel_core_net::key_wrap::ed25519_public(&right.material)
                    .map_err(|_| refusal())?;
                if text[6].is_empty()
                    || text[6].len() > 255
                    || text[7].is_empty()
                    || text[7].len() > 255
                    || hirsel_core_ids::hex::encode(&public) != text[8]
                {
                    return Err(refusal());
                }
                Some(secret(
                    right,
                    secret_rights::label(FLEET_SEAT, SEAT_CHECKPOINT_KEY),
                )?)
            }
            Some(_) => return Err(refusal()),
            None => None,
        };
        if let Some(protected) = get(FLEET_SEAT, SEAT_PROTECTED_OPENER) {
            if seat.is_none() || protected.policy != "text" || protected.material.as_slice() != b"1"
            {
                return Err(refusal());
            }
            text[5] = String::from("1");
        }
        if let Some(job) = get(FLEET_SEAT, SEAT_ERASE_JOB) {
            if allow_fd.is_none()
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
            text,
            journal_data: Mutex::new(journal_data),
            journal_control: Mutex::new(journal_control),
            journal_object: Mutex::new(journal_object),
            fork_place: Mutex::new(fork_place),
            fork_code: Mutex::new(fork_code),
            workspace,
            cred_rights: cred_rights.into_boxed_slice(),
            checkpoint_key,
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

    /// Give this streamed seat its host's workspace. A seat without a journal slot right
    /// keeps none, and its `workspace_widen` answers 0.
    pub fn attach_workspace(&mut self, workspace: Box<dyn Workspace>) -> io::Result<()> {
        if !self.has_journal() || self.workspace.is_some() {
            return Err(refusal());
        }
        self.workspace = Some(workspace);
        Ok(())
    }

    fn has_fork_link(&self) -> bool {
        self.fork_place
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
            || self
                .fork_code
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
    }

    pub(crate) fn has_journal(&self) -> bool {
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
        .any(|r| secret_rights::private_set((r.label >> 32) as u32))
    {
        return Err(refusal());
    }
    rights
        .into_iter()
        .zip(FIRST_ORDINAL..)
        .map(|(right, ordinal)| Ok((right.label, secret(right, ordinal)?)))
        .collect()
}

pub fn receive(pipe: OwnedFd) -> io::Result<Vec<(u64, Secret)>> {
    public_rights(read_descriptor(pipe)?)
}

/// Runs once before any worker or guest code. Without the launcher's designation this
/// process holds no secret right. Only a Store-opening launch can take journal streams.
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
        .partition(|right| secret_rights::private_set((right.label >> 32) as u32));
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
    // A journal slot belongs to a Store-opening (wake) start; a fork link belongs to a
    // launcher fork helper, never to a serving start.
    if seat
        .as_ref()
        .is_some_and(|seat| (!wake && seat.has_journal()) || (wake && seat.has_fork_link()))
    {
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
/// `runner.secret_rights()` sees none of them.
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
    let bucket = seat.seat.as_ref();
    match role {
        0 => unsafe {
            let Some(bucket) = bucket else { return 0 };
            (*crate::host_file::files(context))
                .registry
                .grant(*provider, bucket.net.handle())
        },
        1 => unsafe {
            let Some(bucket) = bucket else { return 0 };
            (*crate::host_file::files(context)).registry.host_grant(
                *provider,
                std::ptr::from_ref(&bucket.cred) as u64,
                GrantKind::Cred as u8,
            )
        },
        hirsel_core_ids::launch::CHECKPOINT_SIGNER_RIGHT => {
            let Some(key) = &seat.checkpoint_key else {
                return 0;
            };
            // SAFETY: this worker owns the registry for the execution that holds the seat.
            let grants = unsafe { (*crate::host_file::files(context)).registry.run_grants() };
            grants
                .secrets()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(key.clone(), None)
        }
        // `cred_right`: the credential right labelled `index`. The pinned seat outlives the
        // Execution's grants, as the bucket's credential does.
        9 => {
            let Some((_, cred)) = seat.cred_rights.iter().find(|(label, _)| *label == index) else {
                return 0;
            };
            // SAFETY: the guest entry pins the context and its host files.
            unsafe {
                (*crate::host_file::files(context)).registry.host_grant(
                    *provider,
                    std::ptr::from_ref(cred) as u64,
                    GrantKind::Cred as u8,
                )
            }
        }
        // `workspace_widen` and `workspace_release`: 0 without a workspace, 1 when done,
        // else 2 plus the bytes still available.
        7 | 8 => {
            let Some(workspace) = seat.workspace.as_deref() else {
                return 0;
            };
            if role == 7 {
                // SAFETY: the guest entry pins the context.
                unsafe { widen(context, workspace, index) }
            } else {
                // SAFETY: the guest entry pins the context.
                match unsafe { hirsel_rt_kernel::tasks::give_back_unit_root(context, index) } {
                    Ok(()) => {
                        workspace.repay(index);
                        1
                    }
                    Err(capacity) => capacity.available.saturating_add(2),
                }
            }
        }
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

/// Widen the Unit root by `bytes` the host lends, refused past its ceiling.
/// # Safety
/// The guest entry pins the context.
unsafe fn widen(context: *mut Context, workspace: &dyn Workspace, bytes: u64) -> u64 {
    let ceiling = match workspace.lend(bytes) {
        Ok(ceiling) => ceiling,
        Err(available) => return available.saturating_add(2),
    };
    // SAFETY: the caller pins the context.
    match unsafe { hirsel_rt_kernel::tasks::widen_unit_root(context, bytes, ceiling) } {
        Ok(()) => 1,
        Err(capacity) => {
            workspace.repay(bytes);
            capacity.available.saturating_add(2)
        }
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

/// Take one of this Execution's fork links once.
///
/// # Safety
/// The guest entry pins the context and its host files on this worker.
pub unsafe fn take_fork_link(context: *mut Context, which: ForkLink) -> Option<OwnedFd> {
    // SAFETY: the live context pins its configuration. Only the OS provider owns seats.
    let provider = unsafe { &*(*(*context).run).provider };
    if !crate::os::owns(provider) {
        return None;
    }
    // SAFETY: the checked provider callbacks identify this as an OS provider.
    let os = unsafe { &*provider.state.cast::<crate::os::OsProvider>() };
    let seat = os.seat.as_ref().map(|seat| &***seat)?;
    let slot = match which {
        ForkLink::Place => &seat.fork_place,
        ForkLink::Code => &seat.fork_code,
    };
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

/// Typed entry material owned by a single packed start. The launcher can supply
/// a streamed seat alongside it; seat credentials never enter either table.
#[derive(Default)]
pub struct EntryRights(Vec<(u64, Secret)>);

impl EntryRights {
    pub fn receive(pipe: OwnedFd, seated: bool) -> io::Result<(Self, Option<SeatRights>)> {
        let (entries, seat): (Vec<_>, Vec<_>) = read_descriptor(pipe)?
            .into_iter()
            .partition(|r| matches!((r.label >> 32) as u32, ENTRY_SECRET | ENTRY_CRED));
        if seated == seat.is_empty() {
            return Err(refusal());
        }
        let seat = seated
            .then(|| SeatRights::load(seat, None, true))
            .transpose()?;
        Ok((Self(public_rights(entries)?), seat))
    }

    pub(crate) fn material(
        scoped: Option<&mut Self>,
        set: u32,
        index: u64,
        policy: &str,
    ) -> Option<Arc<SecretBytes>> {
        match scoped {
            Some(entries) => take_entry(&mut entries.0, set, index, policy),
            None => entry(set, index, policy),
        }
    }
}

pub(crate) fn entry(set: u32, index: u64, policy: &str) -> Option<Arc<SecretBytes>> {
    let mut rights = ENTRIES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    take_entry(&mut rights, set, index, policy)
}

fn take_entry(
    rights: &mut Vec<(u64, Secret)>,
    set: u32,
    index: u64,
    policy: &str,
) -> Option<Arc<SecretBytes>> {
    let label = hirsel_core_net::secret_rights::label(set, u32::try_from(index).ok()?);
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

/// A credential right as the bootstrap holds it: its label, and the key id, secret key and
/// expiry a fetch of it answers.
#[cfg(feature = "unit-check")]
pub type HeldCred = (u64, Vec<u8>, Vec<u8>, u64);

/// The isolated runtime fixture checks a launch's credential rights: each one as a fetch
/// reads it, and the labels `runner.secret_rights()` can see.
///
/// # Safety
/// Only the fixture's startup thread may read the parent-designated descriptor.
#[cfg(feature = "unit-check")]
pub unsafe fn inspect_cred_rights_bootstrap_for_test() -> io::Result<(Vec<HeldCred>, Vec<u64>)> {
    // SAFETY: the fixture supplies the startup pipe in its child process.
    let installed = unsafe { bootstrap(false) }?;
    let held = installed
        .as_ref()
        .map_or(&[][..], |seat| &seat.cred_rights)
        .iter()
        .map(|(label, cred)| {
            let (key_id, secret, expires) = crate::cred::sealed_fields_for_test(cred)?;
            Some((*label, key_id, secret, expires))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(refusal)?;
    let public = RIGHTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|(label, _)| *label)
        .collect();
    Ok((held, public))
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
    assert!(
        RIGHTS.lock().is_ok_and(|rights| rights.is_empty()),
        "public rights must be empty after streamed seat bootstrap"
    );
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

/// Bootstrap a fork worker's set-3 right in a test child: coordinates and its fork links,
/// with no bucket credential, Net, journal slot or checkpoint key.
///
/// # Safety
/// Only the fixture's startup thread may read the parent-designated descriptors.
#[cfg(feature = "unit-check")]
pub unsafe fn inspect_fork_bootstrap_for_test(wake: bool, code: bool) -> io::Result<()> {
    // SAFETY: the fixture supplies the startup pipe and fork link sockets in its child process.
    let installed = unsafe { bootstrap(wake) }?.ok_or_else(refusal)?;
    let rights = &**installed;
    let held = |slot: &Mutex<Option<OwnedFd>>| {
        slot.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    };
    assert!(rights.seat.is_none() && rights.checkpoint_key.is_none());
    assert!(rights.cred_rights.is_empty() && !rights.has_journal());
    assert!(rights.has_endpoint() && held(&rights.fork_place));
    assert_eq!(held(&rights.fork_code), code);
    Ok(())
}
