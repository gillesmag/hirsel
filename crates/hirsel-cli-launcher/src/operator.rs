//! The operator wire on `STATE/operator.sock` (launch.md "The operator socket"), as the CLI
//! speaks it. The build derives the types and codecs from the declarations in
//! `core/programs/platform/operator.hirsel` and `core/programs/runner/edge-policy-schema.hirsel`.
//! One connection carries one exchange.
use crate::launcher::session::{
    Attempt, Grants, Group, Reader, Wire, Writer, get_object_key, malformed, put_object_key,
};
use crate::operator_cli::transport::ClientRelay;
use hirsel_core_driver::code_admission::ObjectKey;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;

mod wire;
pub use wire::{InlineBytes, StoreClaim};
include!(concat!(env!("OUT_DIR"), "/operator_wire.rs"));

pub fn process_allowance(
    cores: Option<&CoreAllowances>,
    net: Option<&NetAllowances>,
) -> Option<&'static str> {
    use hirsel_core_ids::launch::GrantKind;
    if cores.is_some_and(|c| GrantKind::Cores.process_parameter(c.dedicated)) {
        return Some("positive cores require room: Process");
    }
    if net.is_some_and(|n| GrantKind::Net.process_network(n.busy_poll_us, n.hw_timestamps)) {
        return Some(
            "net allowances requiring busy_poll_us or hw_timestamps require room: Process",
        );
    }
    None
}

pub enum ProcessReason<'a> {
    Grant(&'a CeilingBinding),
    Allowance(&'static str),
}

impl ClassLine {
    pub fn process_reason(&self) -> Option<ProcessReason<'_>> {
        self.ceiling
            .other
            .iter()
            .find(|grant| grant.owns_process())
            .map(ProcessReason::Grant)
            .or_else(|| {
                process_allowance(self.ceiling.cores.as_ref(), self.net_allowances.as_ref())
                    .map(ProcessReason::Allowance)
            })
    }

    pub(crate) fn check_room(&self) -> Result<(), String> {
        if matches!(
            self.room,
            Some(ClassRoom::Pool(_) | ClassRoom::ScopedPool(_))
        ) && let Some(reason) = self.process_reason()
        {
            let why = match reason {
                ProcessReason::Grant(grant) => format!("{} requires room: Process", grant.text()),
                ProcessReason::Allowance(message) => message.into(),
            };
            return Err(format!("Places `{}`: {why}", self.param));
        }
        Ok(())
    }
}

impl ClassCeiling {
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        self.other.iter().map(CeilingBinding::text).chain(
            self.cores
                .iter()
                .map(|cores| format!("Cores={}", cores.dedicated)),
        )
    }
}

impl CeilingBinding {
    fn owns_process(&self) -> bool {
        self.kind.process_parameter(0)
            || self
                .values
                .iter()
                .any(|rule| self.kind.process_socket(rule))
    }

    pub fn text(&self) -> String {
        use hirsel_core_ids::launch::GrantKind::*;
        let kind = hirsel_pkg::grant::GRANT_NAMES[self.kind as usize];
        match self.kind {
            Secret | Cred | Places | Hub | ChildCall => format!(
                "{kind}:{}={}",
                self.parameter.as_deref().unwrap_or_default(),
                self.values.join(" ")
            ),
            Dir => self
                .values
                .iter()
                .map(|slot| {
                    use hirsel_core_ids::launch::{dir_display, read_only_dir_path};
                    match read_only_dir_path(slot) {
                        Some(path) => format!("ReadOnlyDir={path}"),
                        None => format!("Dir={}", dir_display(slot)),
                    }
                })
                .collect::<Vec<_>>()
                .join(";"),
            Cores | Env | Exec | Foreign | Loader | Net => {
                format!("{kind}={}", self.values.join(";"))
            }
            _ => kind.to_owned(),
        }
    }
}

impl TryFrom<Input> for BeginInput {
    type Error = &'static str;
    fn try_from(input: Input) -> Result<Self, Self::Error> {
        Ok(match input {
            Input::Recovered(_) => return Err("a recovered input requires a fresh group"),
            Input::Attested(r) => Self::Attested(r),
            Input::Publication(r) => Self::Publication(r),
            Input::Source(manifest) => Self::Source {
                manifest,
                gate: false,
            },
        })
    }
}

/// The largest frame either side accepts.
pub const MAX_FRAME: usize = 16 << 20;

/// Refuse `object` when its frame body of `bytes` exceeds `MAX_FRAME`. No retry can send
/// it, so the error's kind is `FileTooLarge`, which the operator CLI reports as permanent.
pub fn fits_frame(object: &str, bytes: usize) -> io::Result<()> {
    if bytes <= MAX_FRAME {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("{object} is {bytes} bytes, over the {MAX_FRAME}-byte operator frame"),
    ))
}

/// The fate of a held run (RUNNER-SPEC §14.6, `runner.fate.HeldFate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldFate {
    Release,
    Cancel,
}

impl HeldFate {
    fn put(self, w: &mut Writer) {
        w.u32(match self {
            Self::Release => 0,
            Self::Cancel => 1,
        });
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        match r.u32()? {
            0 => Ok(Self::Release),
            1 => Ok(Self::Cancel),
            _ => Err(malformed("held fate tag")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Cancel => "cancel",
        }
    }
}

/// A deploy's fates, Begin's `held` (`places.Fates`): `all`, and `entries` sorted by
/// path with no path repeated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fates {
    pub all: Option<HeldFate>,
    pub entries: Vec<(Vec<u8>, HeldFate)>,
}

impl Wire for Fates {
    fn put(&self, w: &mut Writer) {
        w.option(&self.all, |w, f| f.put(w));
        w.u32(self.entries.len() as u32);
        for (path, fate) in &self.entries {
            w.bytes(path);
            fate.put(w);
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let all = r.option(HeldFate::get)?;
        let n = r.u32()?;
        let mut entries = Vec::new();
        for _ in 0..n {
            entries.push((r.bytes()?, HeldFate::get(r)?));
        }
        Ok(Self { all, entries })
    }
}

/// What holds a held group (`runner.fate.HeldBy`): a cut run, or a `Revision` or `Request`
/// hold, with whether the row's stamp equals NEW's identity digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldBy {
    Cut,
    Revision(bool),
    Request(bool),
}

/// One group of pending triggers in the prepare child's report (`runner.TriggerScanRow`):
/// class tag (0 cancelling, 1 held, 2 gone, 3 changed, 4 unchanged), kind tag (0 compute,
/// 1 transact, 2 query, 3 granted), path, schema, the hold and fate of a held group, count
/// and earliest due time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerLine {
    pub class: u32,
    pub kind: u32,
    pub path: Vec<u8>,
    pub schema: Vec<u8>,
    pub hold: Option<HeldBy>,
    pub fate: Option<HeldFate>,
    pub count: u64,
    pub earliest_due: u64,
}

/// The prepare child's trigger report (`runner.TriggerReport`): its groups, and each held
/// entry path that names no pending run and no entry OLD or NEW registers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriggerReport {
    pub rows: Vec<TriggerLine>,
    pub unmatched: Vec<Vec<u8>>,
}

impl Wire for TriggerReport {
    fn put(&self, w: &mut Writer) {
        w.u32(self.rows.len() as u32);
        for t in &self.rows {
            w.u32(t.class);
            w.u32(t.kind);
            w.bytes(&t.path);
            w.bytes(&t.schema);
            w.option(&t.hold, |w, hold| match *hold {
                HeldBy::Cut => w.u32(0),
                HeldBy::Revision(same) => {
                    w.u32(1);
                    w.bool(same);
                }
                HeldBy::Request(same) => {
                    w.u32(2);
                    w.bool(same);
                }
            });
            w.option(&t.fate, |w, f| f.put(w));
            w.u64(t.count);
            w.u64(t.earliest_due);
        }
        w.u32(self.unmatched.len() as u32);
        for path in &self.unmatched {
            w.bytes(path);
        }
    }
    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        let n = r.u32()?;
        let mut rows = Vec::new();
        for _ in 0..n {
            let class = r.u32()?;
            let kind = r.u32()?;
            if class > 4 || kind > 3 {
                return Err(malformed("trigger report tag"));
            }
            let path = r.bytes()?;
            let schema = r.bytes()?;
            let hold = r.option(|r| match r.u32()? {
                0 => Ok(HeldBy::Cut),
                1 => Ok(HeldBy::Revision(r.bool()?)),
                2 => Ok(HeldBy::Request(r.bool()?)),
                _ => Err(malformed("held-by tag")),
            })?;
            rows.push(TriggerLine {
                class,
                kind,
                path,
                schema,
                hold,
                fate: r.option(HeldFate::get)?,
                count: r.u64()?,
                earliest_due: r.u64()?,
            });
        }
        let n = r.u32()?;
        let mut unmatched = Vec::new();
        for _ in 0..n {
            unmatched.push(r.bytes()?);
        }
        Ok(Self { rows, unmatched })
    }
}

impl Decision {
    /// Whether the decision shows a held group or an unmatched path, which its Decide fates.
    pub(crate) fn shows_held(&self) -> bool {
        !self.triggers.unmatched.is_empty() || self.triggers.rows.iter().any(|t| t.class == 1)
    }
}

/// One key a `Need` asks for (`launcher.Wanted`): an object the launcher's verifier lacks,
/// or a source blob, by SHA-256, the group's blob set lacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Needed {
    Object(ObjectKey),
    Blob([u8; 32]),
    Recipe([u8; 32]),
    AssetBlob([u8; 32]),
}

const BLOB_TAG: u32 = 5;
const RECIPE_TAG: u32 = 6;
const ASSET_BLOB_TAG: u32 = 7;

impl Wire for Vec<Needed> {
    fn put(&self, w: &mut Writer) {
        w.len(self.len());
        for key in self {
            match key {
                Needed::Object(key) => put_object_key(w, key),
                Needed::Blob(digest) => {
                    w.u32(BLOB_TAG);
                    w.bytes(digest);
                }
                Needed::Recipe(digest) => {
                    w.u32(RECIPE_TAG);
                    w.bytes(digest);
                }
                Needed::AssetBlob(digest) => {
                    w.u32(ASSET_BLOB_TAG);
                    w.bytes(digest);
                }
            }
        }
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        (0..r.count(8)?)
            .map(|_| match r.u32()? {
                BLOB_TAG => Ok(Needed::Blob(
                    <[u8; 32]>::try_from(r.bytes()?)
                        .map_err(|_| malformed("needed blob digest"))?,
                )),
                RECIPE_TAG => Ok(Needed::Recipe(
                    <[u8; 32]>::try_from(r.bytes()?)
                        .map_err(|_| malformed("needed recipe digest"))?,
                )),
                ASSET_BLOB_TAG => Ok(Needed::AssetBlob(
                    <[u8; 32]>::try_from(r.bytes()?)
                        .map_err(|_| malformed("needed asset blob digest"))?,
                )),
                tag => Ok(Needed::Object(get_object_key(tag, r)?)),
            })
            .collect()
    }
}

/// One operator connection.
pub struct Connection {
    pub(crate) peer_evidence: Option<hirsel_tls::PeerEvidence>,
    reply_bytes: u64,
    stream: UnixStream,
    observer: Option<crate::operator_cli::Observer>,
    relay: Option<Arc<ClientRelay>>,
}

/// The operator UID: this process's effective UID.
pub fn operator_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Resolve a Unix UID to a printable, whitespace-free passwd username if one exists.
pub(crate) fn uid_name(uid: u32) -> Option<String> {
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 4096];
    let mut result = std::ptr::null_mut();
    // SAFETY: `pwd` and `buf` are valid writable buffers for `getpwuid_r`.
    let rc = unsafe {
        libc::getpwuid_r(
            uid as libc::uid_t,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: `getpwuid_r` succeeded and populated `pwd` with a NUL-terminated `pw_name`.
    let name_ptr = unsafe { (*result).pw_name };
    if name_ptr.is_null() {
        return None;
    }
    // SAFETY: `pw_name` points to a NUL-terminated C string inside `buf`.
    let name = unsafe { std::ffi::CStr::from_ptr(name_ptr) }
        .to_str()
        .ok()?
        .to_owned();
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'\'' | b'"' | b'`' | b'\\' | b'$'))
    {
        return None;
    }
    Some(name)
}

/// Actionable command-prefix hint when the invoking UID differs from the owner of
/// host state, sealing keys, or operator sockets (notably when running as `root`).
pub(crate) fn service_user_hint(
    current_uid: u32,
    owner_uid: u32,
    config_dir: Option<&Path>,
) -> Option<String> {
    if current_uid == owner_uid {
        return None;
    }
    let (owner, sudo_user) = match uid_name(owner_uid) {
        Some(name) => (format!("{name} (uid {owner_uid})"), name),
        None => (format!("uid {owner_uid}"), format!("#{owner_uid}")),
    };
    let command = match config_dir {
        Some(dir) => format!(
            "sudo -u {sudo_user} env XDG_CONFIG_HOME={} hirsel ...",
            dir.display()
        ),
        None => format!("sudo -u {sudo_user} hirsel ..."),
    };
    Some(format!(
        "owned by {owner}, current uid is {current_uid}; run as that user: {command}"
    ))
}

/// Return the installed service's `XDG_CONFIG_HOME` when `state` is the installed
/// service state directory or when the installed credentials directory belongs to `owner_uid`.
pub(crate) fn installed_config_hint(state: &Path, owner_uid: u32) -> Option<&'static Path> {
    let installed_state = Path::new(crate::launcher::up::STATE);
    if state == installed_state
        || state
            .canonicalize()
            .ok()
            .is_some_and(|path| path == installed_state)
    {
        return Some(Path::new(crate::launcher::up::KEY_CONFIG));
    }
    let key_config = Path::new(crate::launcher::up::KEY_CONFIG);
    if std::fs::symlink_metadata(key_config)
        .is_ok_and(|meta| meta.is_dir() && meta.uid() == owner_uid)
    {
        return Some(key_config);
    }
    None
}

use hirsel_host_tools::peer_uid;

pub fn check_state(state: &Path) -> io::Result<()> {
    check_state_for_uid(state, operator_uid())
}

pub(crate) fn check_state_for_uid(state: &Path, uid: u32) -> io::Result<()> {
    let meta = std::fs::metadata(state)?;
    if !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the host state directory is not the operator's private directory",
        ));
    }
    if meta.uid() != uid {
        let config_dir = installed_config_hint(state, meta.uid());
        let detail = match service_user_hint(uid, meta.uid(), config_dir) {
            Some(hint) => format!(
                "the host state directory is not the operator's private directory ({}): {hint}",
                state.display()
            ),
            None => "the host state directory is not the operator's private directory".into(),
        };
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, detail));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the host state directory is not the operator's private directory",
        ));
    }
    Ok(())
}

/// Connect to `state/operator.sock`. The state directory must be the operator's own and
/// private, and the listener must run as the operator.
pub fn connect(state: &Path) -> io::Result<Connection> {
    check_state(state)?;
    let stream = crate::host::connect_socket(state, hirsel_bundled::OPERATOR_SOCKET)?;
    let peer = peer_uid(&stream)?;
    let uid = operator_uid();
    if peer != uid {
        let detail = match service_user_hint(uid, peer, installed_config_hint(state, peer)) {
            Some(hint) => format!("the operator socket's listener is another user: {hint}"),
            None => "the operator socket's listener is another user".into(),
        };
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, detail));
    }
    let (_, policy) = crate::launcher::admit::read_envelope(state)?;
    Ok(Connection::stream(stream, policy.reply_bytes))
}

impl Connection {
    pub fn stream(stream: UnixStream, reply_bytes: u64) -> Self {
        Self {
            stream,
            reply_bytes,
            observer: None,
            peer_evidence: None,
            relay: None,
        }
    }

    pub fn remote(
        stream: UnixStream,
        evidence: hirsel_tls::PeerEvidence,
        relay: ClientRelay,
    ) -> Self {
        let mut connection = Self::stream(stream, MAX_FRAME as u64);
        connection.peer_evidence = Some(evidence);
        connection.relay = Some(Arc::new(relay));
        connection
    }

    pub(crate) fn limit_replies(&mut self, bytes: u64) {
        self.reply_bytes = bytes;
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            reply_bytes: self.reply_bytes,
            stream: self.stream.try_clone()?,
            observer: self.observer,
            peer_evidence: self.peer_evidence.clone(),
            relay: self.relay.clone(),
        })
    }

    pub fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        hirsel_host_tools::socket_option(self.stream.set_read_timeout(timeout))
    }

    pub fn observe(&mut self, observer: crate::operator_cli::Observer) -> io::Result<()> {
        let interval = Some(std::time::Duration::from_millis(100));
        self.stream.set_read_timeout(interval)?;
        self.stream.set_write_timeout(interval)?;
        self.observer = Some(observer);
        Ok(())
    }

    fn io<T>(&mut self, mut action: impl FnMut(&mut UnixStream) -> io::Result<T>) -> io::Result<T> {
        loop {
            if let Some(observer) = self.observer {
                observer.check()?;
            }
            match action(&mut self.stream) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e)
                    if self.observer.is_some()
                        && matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }

    pub fn send(&mut self, ask: &Ask) -> io::Result<()> {
        let body = ask.encode();
        fits_frame("the operator frame", body.len())?;
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(&body);
        let mut rest = frame.as_slice();
        while !rest.is_empty() {
            let count = self.io(|stream| stream.write(rest))?;
            if count == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            rest = &rest[count..];
        }
        Ok(())
    }

    /// The next answer, reassembled from its `Part`s; None at a clean end between frames.
    pub fn recv(&mut self) -> io::Result<Option<Answer>> {
        let Some(first) = self.frame()? else {
            return Ok(None);
        };
        let Answer::Part(total, offset, chunk) = first else {
            return Ok(Some(first));
        };
        if total > self.reply_bytes || offset != 0 || chunk.is_empty() || chunk.len() as u64 > total
        {
            return Err(malformed("operator reply parts"));
        }
        let mut whole = Vec::new();
        whole
            .try_reserve_exact(total as usize)
            .map_err(io::Error::other)?;
        let mut next = Some((total, offset, chunk));
        while let Some((t, at, chunk)) = next.take() {
            if t != total
                || at != whole.len() as u64
                || chunk.is_empty()
                || chunk.len() as u64 > total - at
            {
                return Err(malformed("operator reply parts"));
            }
            whole.extend_from_slice(&chunk);
            if whole.len() as u64 == total {
                break;
            }
            match self.frame()? {
                Some(Answer::Part(t, at, chunk)) => next = Some((t, at, chunk)),
                _ => return Err(malformed("operator reply ended inside its parts")),
            }
        }
        match Answer::decode(&whole)? {
            Answer::Part(..) => Err(malformed("operator reply parts nest")),
            answer => Ok(Some(answer)),
        }
    }

    fn frame(&mut self) -> io::Result<Option<Answer>> {
        let mut size = [0; 4];
        let mut got = 0;
        while got < 4 {
            match self.io(|stream| stream.read(&mut size[got..])) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => got += n,
                Err(error) => return Err(error),
            }
        }
        let size = u32::from_le_bytes(size) as usize;
        if size > MAX_FRAME || size as u64 > self.reply_bytes {
            return Err(malformed("operator frame too large"));
        }
        let mut body = vec![0; size];
        let mut rest = body.as_mut_slice();
        while !rest.is_empty() {
            let count = self.io(|stream| stream.read(rest))?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            rest = &mut rest[count..];
        }
        Answer::decode(&body).map(Some)
    }

    pub fn shutdown(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(test)]
mod tests;
