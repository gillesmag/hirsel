//! TLS-7 credential grants. The provider alone contacts the credential source,
//! on a helper thread, and seals the secret access key as it parses the reply:
//! no byte of the key is ever written to program memory. The key id, session
//! token and expiry are public and reach the program's strings.
use crate::{
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    net::{Address, NetworkRequest, deadline},
    os_net::Operations,
    provider::*,
    secret::{Made, Origin, Secret},
};
use hirsel_core_net::{CredGrant, CredSource, StsSource, secret_aead::SecretBytes};
use hirsel_rt_kernel::provider::deadline::{DeadlineSite, Due};
use hirsel_rt_kernel::tasks::Outside;
use hirsel_rt_kernel::{Context, provider::*};
use hirsel_rt_kernel::{run_stop, tasks};
use std::{
    fs::File,
    io::{Read, Write},
    net::{SocketAddr, SocketAddrV4, TcpStream},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    ptr,
    sync::{Arc, Mutex},
    time::Duration,
};
use zeroize::Zeroizing;

mod startup;
mod sts;
pub use startup::{GrantOperations, hirsel_core_os_cred_ops};
use sts::assume_role;

/// A `Cred` grant as the run holds it: its record (holding the parsed source and policy),
/// and the provider handle its fetches carry (a tape's grant handle, or 0).
#[derive(Clone)]
pub struct Granted {
    pub record: CredGrant,
    pub(crate) sealed: Option<Arc<SecretBytes>>,
    workdir: Option<Arc<OwnedFd>>,
    pub imds_ttl_s: u32,
    pub handle: u64,
}

impl Granted {
    pub(crate) fn read(
        [name, source, policy]: [&[u8]; 3],
        index: u64,
        entries: Option<&mut crate::secret::rights::EntryRights>,
        workdir: Option<BorrowedFd<'_>>,
    ) -> Option<Self> {
        let text = |view| std::str::from_utf8(view).ok();
        let mut grant = Self::bound(
            CredGrant::new(text(name)?, text(source)?, text(policy)?).ok()?,
            0,
            hirsel_rt_reactor::imds_ttl_s().ok()?,
        );
        if matches!(grant.record.source(), CredSource::Sealed(_)) {
            grant.sealed = Some(crate::secret::rights::EntryRights::material(
                entries,
                hirsel_core_net::secret_rights::ENTRY_CRED,
                index,
                &grant.record.policy().text(),
            )?);
        }
        if matches!(grant.record.source(), CredSource::Sts(_)) {
            grant.workdir = workdir
                .map(|dir| dir.try_clone_to_owned().map(Arc::new))
                .transpose()
                .ok()?;
        }
        Some(grant)
    }

    #[cfg(feature = "record")]
    pub fn with_handle(&self, handle: u64) -> Self {
        Self {
            handle,
            ..self.clone()
        }
    }

    /// Replay never contacts the source and does not load the live host policy.
    #[cfg(feature = "record")]
    pub fn replay(record: CredGrant, handle: u64) -> Self {
        Self::bound(record, handle, 0)
    }

    pub fn bound(record: CredGrant, handle: u64, imds_ttl_s: u32) -> Self {
        Self {
            sealed: None,
            workdir: None,
            imds_ttl_s,
            record,
            handle,
        }
    }
}

/// The outcome error tags (`CredError` case plus one; `core_ops` lowers them).
const ROOM: u8 = 1;
const NET: u8 = 2;
const TOKEN: u8 = 3;
const STATUS: u8 = 4;
const MALFORMED: u8 = 5;
/// A key longer than its grant's `redact(<max>)` class (TLS-5, redaction).
const INVALID: u8 = 6;
/// The designation's admission was refused; the source raises it (MEM-21).
const REFUSED: u8 = 7;
/// NetError tags carried in `written` under NET.
const NET_REFUSED: u64 = 2;
const NET_UNREACHABLE: u64 = 3;
const NET_RESET: u64 = 5;
const NET_TIMED_OUT: u64 = 6;
const NET_ABORTED: u64 = 7;
const NET_OTHER: u64 = 8;
const NET_TLS: u64 = 9;
/// IoError tags carried in `written` under TOKEN; any other is `Other(code)`.
const IO_NOT_FOUND: u64 = 1;
const IO_DENIED: u64 = 2;
const IO_OTHER: u64 = 5;

#[cfg(any(feature = "charge-observation", feature = "unit-check"))]
pub(crate) fn sweep_error() -> IoError {
    // TOKEN selects IoError. An unmatched inner tag lowers to Other(code).
    IoError {
        tag: TOKEN,
        code: libc::EIO as u32,
    }
}

/// The most bytes the provider receives in one reply.
const REPLY_MAX: usize = 64 * 1024;

#[repr(C)]
pub struct CredRequest {
    pub network: NetworkRequest,
    sealed: Option<Arc<SecretBytes>>,
    source: CredSource,
    workdir: Option<Arc<OwnedFd>>,
    binding: hirsel_core_net::resolver::Binding,
    pub(crate) broker: crate::host::resolver::Resolver,
    imds_ttl_s: u32,
    /// The grant's `redact(<max>)` class, which a fetched key must fit.
    class: Option<u64>,
    /// The spare capacities of `key_id` and `token` at issue, for the tape.
    pub spares: [u64; 2],
    job: Option<Job>,
    /// A delivered success, until the adapter takes it.
    pub fetched: Option<Fetched>,
}

pub struct Fetched {
    pub key_id: Zeroizing<Vec<u8>>,
    pub token: Zeroizing<Vec<u8>>,
    /// Absent on replay: the designation has no bytes behind it.
    pub secret: Option<Arc<SecretBytes>>,
    pub expires_ns: u64,
}

pub(crate) static OPERATIONS: Operations = Operations {
    bind_resolver: Some(|request, broker| {
        // SAFETY: the owning adapter pins this request's extension through delivery.
        let extension = unsafe { &mut *(*request).path.cast_mut().cast::<CredRequest>() };
        extension.broker.clone_from(broker);
    }),
    step,
    abort,
    adopt_listener: crate::os_net::no_listener,
};

type Answer = Result<Fetched, Outcome>;

struct Job {
    completion: Arc<Mutex<Completion>>,
}

pub struct Completion {
    active: Option<Outside>,
    answer: Option<Answer>,
}

impl Drop for Job {
    fn drop(&mut self) {
        // A late reply finds no one waiting; its buffers are zeroed as it drops.
        self.completion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .take();
    }
}

fn failure(tag: u8, value: u64, code: u32, written: u64) -> Outcome {
    Outcome {
        value,
        error: IoError { tag, code },
        written,
        ..Outcome::default()
    }
}

fn net(tag: u64) -> Outcome {
    failure(NET, 0, 0, tag)
}

/// A key over its grant's class, refused before designation; it zeroes as it drops.
fn over_class(fetched: &Fetched, class: Option<u64>) -> bool {
    let len = fetched.secret.as_ref().map_or(0, |key| key.len() as u64);
    class.is_some_and(|max| len > max)
}

fn done(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

unsafe fn step(request: *mut Request, token: u64, first: bool) -> Step {
    // SAFETY: CRED_FETCH pins its adapter extension through delivery.
    let cred = unsafe { &mut *(*request).path.cast_mut().cast::<CredRequest>() };
    // SAFETY: the adapter pins the optional clock for the request.
    let due = unsafe { DeadlineSite::Provider.query(cred.network.until, token) };
    if due == Due::Passed {
        cred.job.take();
        return done(net(NET_TIMED_OUT));
    }
    let deadline = due.host();
    if first {
        let mut submit = Submit {
            token,
            deadline,
            source: cred.source.clone(),
        };
        // SAFETY: submission is synchronous and hands the helper owned data.
        let outcome =
            unsafe { tasks::host_operation((&raw mut submit).cast(), request, submit_on_stack) };
        if outcome.error != IoError::OK {
            return done(outcome);
        }
    } else {
        #[expect(
            clippy::unwrap_used,
            reason = "a pending step follows the submit that set its job"
        )]
        let job = cred.job.as_ref().unwrap();
        let answer = job
            .completion
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .answer
            .take();
        if let Some(answer) = answer {
            cred.job.take();
            return done(match answer {
                Ok(fetched) if over_class(&fetched, cred.class) => failure(INVALID, 0, 0, 0),
                Ok(fetched) => {
                    cred.fetched = Some(fetched);
                    Outcome::default()
                }
                Err(outcome) => outcome,
            });
        }
    }
    Step {
        kind: STEP_PENDING,
        deadline_ns: deadline.unwrap_or(0),
        ..Step::default()
    }
}

struct Submit {
    token: u64,
    deadline: Option<u64>,
    source: CredSource,
}

unsafe extern "C" fn submit_on_stack(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: step pins the arguments until this callback returns.
    let (submit, cred) = unsafe {
        (
            &mut *state.cast::<Submit>(),
            &mut *(*request).path.cast_mut().cast::<CredRequest>(),
        )
    };
    let (token, deadline, source) = (submit.token, submit.deadline, submit.source.clone());
    let imds_ttl_s = cred.imds_ttl_s;
    let broker = cred.broker.clone();
    let binding = cred.binding;
    let sealed = cred.sealed.clone();
    let workdir = cred.workdir.clone();
    let completion = Arc::new(Mutex::new(Completion {
        active: Some(Outside::begin()),
        answer: None,
    }));
    let result = completion.clone();
    let helper = hirsel_core_net::pool::submit(move || {
        let answer = match source {
            CredSource::Sealed(_) => sealed
                .as_ref()
                .ok_or_else(|| failure(MALFORMED, 0, 0, 0))
                .and_then(|bytes| credential_fields(bytes, true)),
            CredSource::Imds(at) => imds(at, imds_ttl_s, deadline),
            CredSource::Sts(sts) => assume_role(
                &sts,
                &broker,
                &binding,
                deadline,
                workdir.as_deref().map(AsFd::as_fd),
            ),
        };
        let mut result = result
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = result.active.take() {
            result.answer = Some(answer);
            active.complete(token);
        }
    });
    match helper {
        Ok(()) => {
            cred.job = Some(Job { completion });
            Outcome::default()
        }
        Err(error) => failure(
            NET,
            0,
            error.raw_os_error().unwrap_or(libc::EAGAIN) as u32,
            NET_OTHER,
        ),
    }
}

unsafe fn abort(request: *mut Request, _: u64, reason: u8) -> Outcome {
    // SAFETY: the scheduler exclusively owns the pinned adapter during abort.
    let cred = unsafe { &mut *(*request).path.cast_mut().cast::<CredRequest>() };
    cred.job.take();
    net(if reason == ABORT_CANCEL {
        NET_ABORTED
    } else {
        NET_TIMED_OUT
    })
}

/// The time left before the host deadline, for the helper's socket calls.
fn remaining(deadline: Option<u64>) -> Result<Option<Duration>, Outcome> {
    let Some(at) = deadline else {
        return Ok(None);
    };
    let now = tasks::clock::monotonic_ns();
    if at <= now {
        return Err(net(NET_TIMED_OUT));
    }
    Ok(Some(Duration::from_nanos(at - now)))
}

fn io_failure(error: &std::io::Error) -> Outcome {
    use std::io::ErrorKind::*;
    match error.kind() {
        ConnectionRefused => net(NET_REFUSED),
        NetworkUnreachable | HostUnreachable | AddrNotAvailable => net(NET_UNREACHABLE),
        ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof => net(NET_RESET),
        TimedOut | WouldBlock => net(NET_TIMED_OUT),
        _ => failure(NET, 0, error.raw_os_error().unwrap_or(0) as u32, NET_OTHER),
    }
}

/// Connects to the first of `addresses` that accepts before the deadline.
fn connect(addresses: &[SocketAddr], deadline: Option<u64>) -> Result<TcpStream, Outcome> {
    let mut last = net(NET_UNREACHABLE);
    for address in addresses {
        let connected = match remaining(deadline)? {
            Some(left) => TcpStream::connect_timeout(address, left),
            None => TcpStream::connect(address),
        };
        match connected {
            Ok(stream) => return Ok(stream),
            Err(error) => last = io_failure(&error),
        }
    }
    Err(last)
}

/// One HTTP/1.1 exchange on its own plain connection.
fn exchange(
    at: SocketAddrV4,
    request: &[u8],
    deadline: Option<u64>,
) -> Result<(Zeroizing<Vec<u8>>, std::ops::Range<usize>), Outcome> {
    let mut stream = connect(&[SocketAddr::V4(at)], deadline)?;
    stream
        .set_write_timeout(remaining(deadline)?)
        .map_err(|e| io_failure(&e))?;
    stream.write_all(request).map_err(|e| io_failure(&e))?;
    let mut reply = Reply::new();
    while !reply.whole() {
        stream
            .set_read_timeout(remaining(deadline)?)
            .map_err(|e| io_failure(&e))?;
        match stream.read(reply.room()?) {
            Ok(0) => break,
            Ok(n) => reply.len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(io_failure(&e)),
        }
    }
    reply.body()
}

/// A reply received into a fixed buffer of `REPLY_MAX` bytes that never
/// grows and is zeroed on drop.
struct Reply {
    bytes: Zeroizing<Vec<u8>>,
    len: usize,
}

impl Reply {
    fn new() -> Self {
        Self {
            bytes: Zeroizing::new(vec![0u8; REPLY_MAX + 1]),
            len: 0,
        }
    }

    /// The unfilled part; a reply over `REPLY_MAX` is `Malformed`.
    fn room(&mut self) -> Result<&mut [u8], Outcome> {
        if self.len > REPLY_MAX {
            return Err(failure(MALFORMED, 0, 0, 0));
        }
        Ok(&mut self.bytes[self.len..])
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(), Outcome> {
        let room = self.room()?;
        let n = bytes.len().min(room.len());
        room[..n].copy_from_slice(&bytes[..n]);
        self.len += n;
        if n < bytes.len() {
            return Err(failure(MALFORMED, 0, 0, 0));
        }
        Ok(())
    }

    /// Whether the head and the body its `Content-Length` declares are in.
    fn whole(&self) -> bool {
        let received = &self.bytes[..self.len];
        let Some(head_end) = find(received, b"\r\n\r\n") else {
            return false;
        };
        let declared = received[..head_end]
            .split(|&b| b == b'\n')
            .skip(1)
            .find_map(|line| {
                let colon = line.iter().position(|&b| b == b':')?;
                line[..colon]
                    .eq_ignore_ascii_case(b"content-length")
                    .then(|| {
                        std::str::from_utf8(line[colon + 1..].trim_ascii())
                            .ok()?
                            .parse::<usize>()
                            .ok()
                    })?
            });
        declared.is_some_and(|n| self.len >= head_end + 4 + n)
    }

    /// The buffer and its body's range, once the status is 200.
    fn body(self) -> Result<(Zeroizing<Vec<u8>>, std::ops::Range<usize>), Outcome> {
        let reply = self.bytes;
        let len = self.len;
        let head_end = find(&reply[..len], b"\r\n\r\n").ok_or(failure(MALFORMED, 0, 0, 0))?;
        let head = &reply[..head_end];
        let status = head
            .strip_prefix(b"HTTP/1.1 ")
            .or_else(|| head.strip_prefix(b"HTTP/1.0 "))
            .and_then(|rest| rest.get(..3))
            .and_then(|code| std::str::from_utf8(code).ok()?.parse::<u16>().ok())
            .ok_or(failure(MALFORMED, 0, 0, 0))?;
        if status != 200 {
            return Err(failure(STATUS, u64::from(status), 0, 0));
        }
        let mut body = head_end + 4..len;
        for line in head.split(|&b| b == b'\n').skip(1) {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let Some(colon) = line.iter().position(|&b| b == b':') else {
                continue;
            };
            let (name, value) = (&line[..colon], line[colon + 1..].trim_ascii());
            if name.eq_ignore_ascii_case(b"transfer-encoding") {
                return Err(failure(MALFORMED, 0, 0, 0));
            }
            if name.eq_ignore_ascii_case(b"content-length") {
                let n = std::str::from_utf8(value)
                    .ok()
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|&n| n <= body.len())
                    .ok_or(failure(MALFORMED, 0, 0, 0))?;
                body.end = body.start + n;
            }
        }
        Ok((reply, body))
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// A request text built in a buffer of exact capacity, zeroed on drop.
fn request(parts: &[&[u8]]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(parts.iter().map(|p| p.len()).sum()));
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// IMDSv2: a session token, the role name, then the role's credentials.
fn imds(at: SocketAddrV4, ttl_s: u32, deadline: Option<u64>) -> Answer {
    let host = Zeroizing::new(format!("Host: {}\r\n", at.ip()).into_bytes());
    let ttl = ttl_s.to_string();
    let put = request(&[
        b"PUT /latest/api/token HTTP/1.1\r\n",
        &host,
        b"X-aws-ec2-metadata-token-ttl-seconds: ",
        ttl.as_bytes(),
        b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let (reply, body) = exchange(at, &put, deadline)?;
    let session = &reply[body];
    if session.is_empty() || !session.iter().all(|b| b.is_ascii_graphic()) {
        return Err(failure(MALFORMED, 0, 0, 0));
    }
    const ROLES: &[u8] = b"/latest/meta-data/iam/security-credentials/";
    let get = |path: &[&[u8]]| {
        let mut parts: Vec<&[u8]> = vec![b"GET "];
        parts.extend_from_slice(path);
        parts.extend_from_slice(&[
            b" HTTP/1.1\r\n",
            &host,
            b"X-aws-ec2-metadata-token: ",
            session,
            b"\r\nConnection: close\r\n\r\n",
        ]);
        request(&parts)
    };
    let (roles, body) = exchange(at, &get(&[ROLES]), deadline)?;
    let listing = &roles[body];
    let role = listing
        .split(|&b| b == b'\n')
        .next()
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|role| {
            !role.is_empty()
                && role
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || b"+=,.@_-".contains(&b))
        })
        .ok_or(failure(MALFORMED, 0, 0, 0))?;
    let (reply, body) = exchange(at, &get(&[ROLES, role]), deadline)?;
    let json = &reply[body];
    if member(json, b"Code")? != b"Success" {
        return Err(failure(MALFORMED, 0, 0, 0));
    }
    credential_fields(json, false)
}

fn credential_fields(json: &[u8], sealed: bool) -> Answer {
    let secret = member(json, b"SecretAccessKey")?;
    if secret.is_empty() {
        return Err(failure(MALFORMED, 0, 0, 0));
    }
    let fetched = Fetched {
        key_id: exact(member(json, b"AccessKeyId")?),
        token: exact(member(json, b"Token")?),
        expires_ns: match member(json, b"Expiration")? {
            b"never" if sealed && member(json, b"Token")?.is_empty() => u64::MAX,
            expiration => expiry(expiration)?,
        },
        secret: Some(Arc::new(SecretBytes::new(exact(secret)))),
    };
    Ok(fetched)
}

/// What a fetch of a sealed grant answers: key id, secret key and expiry.
#[cfg(feature = "unit-check")]
pub(crate) fn sealed_fields_for_test(grant: &Granted) -> Option<(Vec<u8>, Vec<u8>, u64)> {
    if !matches!(grant.record.source(), CredSource::Sealed(_)) {
        return None;
    }
    let fetched = credential_fields(grant.sealed.as_deref()?, true).ok()?;
    Some((
        fetched.key_id.to_vec(),
        fetched.secret?.to_vec(),
        fetched.expires_ns,
    ))
}

/// A TLS failure as `Net(Tls(f))`.
fn tls_net(failure_outcome: Outcome) -> Outcome {
    failure(NET, 0, failure_outcome.error.code, NET_TLS)
}

fn open_credential_file(path: &str, workdir: Option<BorrowedFd<'_>>) -> std::io::Result<File> {
    // Opening a FIFO for reading would wait for a writer without O_NONBLOCK.
    let file = File::from(crate::os::directory_grant::open_directory_at(
        workdir,
        std::path::Path::new(path),
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
    )?);
    let kind = file.metadata()?.file_type();
    if !kind.is_file() {
        let code = if kind.is_dir() {
            libc::EISDIR
        } else {
            libc::EINVAL
        };
        return Err(std::io::Error::from_raw_os_error(code));
    }
    Ok(file)
}

/// The web identity token file, read whole at each fetch into a fixed buffer.
fn identity_token(
    path: &str,
    workdir: Option<BorrowedFd<'_>>,
) -> Result<Zeroizing<Vec<u8>>, Outcome> {
    let token_error = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::NotFound => failure(TOKEN, 0, 0, IO_NOT_FOUND),
        std::io::ErrorKind::PermissionDenied => failure(TOKEN, 0, 0, IO_DENIED),
        _ => failure(TOKEN, 0, error.raw_os_error().unwrap_or(0) as u32, IO_OTHER),
    };
    let mut file = open_credential_file(path, workdir).map_err(token_error)?;
    let mut token = Zeroizing::new(vec![0u8; REPLY_MAX + 1]);
    let mut len = 0;
    loop {
        match file.read(&mut token[len..]) {
            Ok(0) => break,
            Ok(n) => len += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(token_error(e)),
        }
        if len > REPLY_MAX {
            return Err(failure(MALFORMED, 0, 0, 0));
        }
    }
    if len == 0 {
        return Err(failure(TOKEN, 0, 0, IO_NOT_FOUND));
    }
    token.truncate(len);
    Ok(token)
}

/// The content of the first `<name>` element.
fn element<'a>(xml: &'a [u8], name: &[u8]) -> Result<&'a [u8], Outcome> {
    let malformed = failure(MALFORMED, 0, 0, 0);
    let open = [b"<", name, b">"].concat();
    let close = [b"</", name, b">"].concat();
    let start = find(xml, &open).ok_or(malformed)? + open.len();
    let end = start + find(&xml[start..], &close).ok_or(malformed)?;
    Ok(&xml[start..end])
}

/// Element text with no markup and no entity reference (an escape).
fn text(value: &[u8]) -> Result<&[u8], Outcome> {
    if value.iter().any(|&b| b == b'<' || b == b'&') {
        return Err(failure(MALFORMED, 0, 0, 0));
    }
    Ok(value)
}

/// A copy in storage of exactly its length, so it never reallocates.
fn exact(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(bytes.len()));
    out.extend_from_slice(bytes);
    out
}

/// Validate the complete private right document before the runtime installs it.
/// The launcher writes four credential strings without escapes.
pub(crate) fn valid_private_document(json: &[u8], static_only: bool) -> bool {
    fn fields(mut json: &[u8]) -> Option<[&[u8]; 4]> {
        fn space(bytes: &[u8]) -> &[u8] {
            let end = bytes
                .iter()
                .take_while(|&&byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                .count();
            &bytes[end..]
        }

        fn consume<'a>(bytes: &mut &'a [u8], prefix: u8) -> Option<()> {
            *bytes = space(bytes).strip_prefix(&[prefix])?;
            Some(())
        }

        fn string<'a>(bytes: &mut &'a [u8]) -> Option<&'a [u8]> {
            consume(bytes, b'"')?;
            let end = bytes.iter().position(|&b| b == b'"')?;
            let (value, rest) = bytes.split_at(end);
            *bytes = &rest[1..];
            hirsel_core_net::secret_rights::credential_member_fault(value)
                .is_none()
                .then_some(value)
        }

        consume(&mut json, b'{')?;
        let mut fields = [None; 4];
        for i in 0..fields.len() {
            if i != 0 {
                consume(&mut json, b',')?;
            }
            let index = match string(&mut json)? {
                b"AccessKeyId" => 0,
                b"SecretAccessKey" => 1,
                b"Token" => 2,
                b"Expiration" => 3,
                _ => return None,
            };
            consume(&mut json, b':')?;
            if fields[index].replace(string(&mut json)?).is_some() {
                return None;
            }
        }
        consume(&mut json, b'}')?;
        let [Some(id), Some(key), Some(token), Some(expiration)] = fields else {
            return None;
        };
        space(json)
            .is_empty()
            .then_some([id, key, token, expiration])
    }

    let Some([id, key, token, expiration]) = fields(json) else {
        return false;
    };
    if id.is_empty() || key.is_empty() {
        return false;
    }
    if token.is_empty() {
        expiration == b"never"
    } else {
        !static_only && hirsel_core_net::credential_expiration_ns(expiration).is_some()
    }
}

/// The string value of a JSON object member, which must hold no escape.
fn member<'a>(json: &'a [u8], name: &[u8]) -> Result<&'a [u8], Outcome> {
    let malformed = failure(MALFORMED, 0, 0, 0);
    let mut at = 0;
    while let Some(found) = find(&json[at..], name) {
        let start = at + found;
        at = start + name.len();
        if start == 0 || json[start - 1] != b'"' || json.get(at) != Some(&b'"') {
            continue;
        }
        let rest = json[at + 1..].trim_ascii_start();
        let Some(rest) = rest.strip_prefix(b":") else {
            continue;
        };
        let rest = rest
            .trim_ascii_start()
            .strip_prefix(b"\"")
            .ok_or(malformed)?;
        let end = rest.iter().position(|&b| b == b'"').ok_or(malformed)?;
        let value = &rest[..end];
        if value.contains(&b'\\') {
            return Err(malformed);
        }
        return Ok(value);
    }
    Err(malformed)
}

fn expiry(text: &[u8]) -> Result<u64, Outcome> {
    hirsel_core_net::credential_expiration_ns(text).ok_or_else(|| failure(MALFORMED, 0, 0, 0))
}

fn spare(buffer: &Buffer) -> usize {
    buffer.appendable().capacity.saturating_sub(buffer.len)
}

/// # Safety
/// The buffer is the caller's live String carrier with `bytes.len()` spare.
unsafe fn append(buffer: &mut Buffer, bytes: &[u8]) {
    // SAFETY: checked spare capacity in the caller's own storage.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.data.add(buffer.len), bytes.len());
    }
    buffer.len += bytes.len();
}

/// # Safety
/// Live run, a Cred grant and optional Clock grant, and the source's exclusively
/// borrowed String carriers.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_cred_fetch(
    context: *mut Context,
    cred: u64,
    key_id: *mut Buffer,
    token: *mut Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the source pins the request and both carriers through delivery.
    unsafe {
        // A describe run's inert designation has no grant behind it; its
        // provider denies the request before any source is used.
        let grant = (hirsel_core_capability_handle(context, cred) as *const Granted).as_ref();
        let (key_id, token) = (&mut *key_id, &mut *token);
        let mut fetch = CredRequest {
            sealed: grant.and_then(|g| g.sealed.clone()),
            network: NetworkRequest {
                send_tail: ptr::null(),
                address: Address::default(),
                sockets: ptr::null_mut(),
                until: deadline(context, until_kind, clock, deadline_ns),
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 0,
                os: &OPERATIONS,
                tls: ptr::null_mut(),
                tls_send_pending: false,
                max_receive: 0,
            },
            source: grant.map_or(CredSource::Imds(SocketAddrV4::new(0.into(), 0)), |g| {
                g.record.source().clone()
            }),
            workdir: grant.and_then(|g| g.workdir.clone()),
            binding: grant.map_or([0; 32], |g| {
                hirsel_core_net::resolver::cred_binding(&g.record.source().text())
            }),
            broker: Default::default(),
            imds_ttl_s: grant.map_or(0, |g| g.imds_ttl_s),
            class: grant.and_then(|g| g.record.policy().redact()),
            spares: [spare(key_id) as u64, spare(token) as u64],
            job: None,
            fetched: None,
        };
        let mut request = Request {
            operation: CRED_FETCH,
            mode: 0,
            handle: grant.map_or(0, |g| g.handle),
            path: (&raw mut fetch).cast(),
            path_len: size_of::<CredRequest>(),
            buffer: Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site,
        };
        let provider = hirsel_core_capability_provider(context, cred);
        let outcome = crate::provider::hirsel_core_host(context, provider, &mut request);
        if outcome.status != 0 || outcome.error != IoError::OK {
            return outcome;
        }
        let (Some(fetched), Some(grant)) = (fetch.fetched.take(), grant) else {
            run_stop::stop_static(b"CredFetch")
        };
        if spare(key_id) < fetched.key_id.len() || spare(token) < fetched.token.len() {
            return failure(
                ROOM,
                fetched.key_id.len() as u64,
                0,
                fetched.token.len() as u64,
            );
        }
        // A tape designates the key by its delivery position, so concurrent
        // fetches keep their origins on replay; without one it is 0.
        let origin = Origin::here(Made::Fetched(outcome.value));
        let designated = crate::secret::designate(
            context,
            Secret::new(origin, grant.record.policy().clone(), fetched.secret, None),
        );
        if designated.error != IoError::OK {
            return Outcome {
                error: IoError {
                    tag: REFUSED,
                    code: 0,
                },
                ..designated
            };
        }
        append(key_id, &fetched.key_id);
        append(token, &fetched.token);
        Outcome {
            value: designated.value,
            written: fetched.expires_ns,
            ..Outcome::default()
        }
    }
}
