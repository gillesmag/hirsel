//! One Place session for `hirsel call` and `hirsel mcp`, run by the client kernel's driver.
//! The kernel owns the handshake, placement, credit and settlement. This module names the
//! entry, waits within the call timeout and words what the session reports.
use super::catalog::Kind;
use super::*;
use hirsel_client::bindings::{EntryKind, EntryValidation, PlaceConfiguration, SlotValidation};
use hirsel_client::codec::CodecError;
use hirsel_client::frame::{Dial, Driver};
use hirsel_client::kernel::HandshakeRefusal;
use hirsel_client::live::{Address, DialError, Socket, TcpSocket, Transport, WebSocket};
use hirsel_client::protocol as wire;
use hirsel_client::protocol::{Budget, EndReason, Fate, FateOutcome, HostCommand, Publication};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};

pub(super) struct EntryRequest<'a> {
    pub url: &'a Url,
    pub frame: &'a Schema,
    pub launch: &'a Launch,
    pub entry: &'a Entry,
    pub timeout: Duration,
    pub credential: Option<&'a [u8]>,
    pub cancel: Option<Cancel>,
}

/// Closes a session from another thread. A session opened after cancellation
/// closes at once.
#[derive(Clone, Default)]
pub(super) struct Cancel(pub(super) Arc<Mutex<(bool, Option<TcpStream>)>>);

impl Cancel {
    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        state.0 = true;
        if let Some(stream) = &state.1 {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub fn cancelled(&self) -> bool {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner()).0
    }
}

/// The intent of the one call a session makes.
const INTENT: &[u8] = &[1];
/// The handle of the one query a session reads.
pub(super) const HANDLE: u32 = 0;

/// What the session has for its caller.
pub(super) enum Unit {
    Batch(wire::PublishedBatch),
    /// The Runner invalidated every image at this version. The kernel subscribes again.
    Reset(Option<u64>, Vec<Fate>),
    /// The latest completed position of the stream the session asked about, with its request
    /// digest, or none while the Store holds no row for it.
    Latest(Option<(u64, Vec<u8>)>),
    Over(Over),
}

/// The session is over.
pub(super) struct Over {
    pub reason: String,
    /// The session ended before the Place accepted it.
    pub refused: bool,
    /// The outcome that ended the subscription.
    pub outcome: Option<wire::Outcome>,
    pub fates: Vec<Fate>,
}

pub(super) struct Session<'a> {
    driver: Driver,
    request: EntryRequest<'a>,
    want: wire::Want,
    outcome: Schema,
    budget: Budget,
    deadline: Option<Instant>,
    /// The Place has answered this session with a unit.
    answered: bool,
}

fn accept(_: &[u8]) -> Result<(), CodecError> {
    Ok(())
}

impl<'a> EntryRequest<'a> {
    /// Opens the session. `stream` names the stream of its call, sent at position zero.
    pub fn open(self, stream: Option<(u64, u64)>) -> Result<Session<'a>, Error> {
        let entry = self.entry;
        let want = wire::Want {
            identity: entry.identity.clone(),
            args_fp: entry.args_fp.parse()?,
            result_fp: entry.result_fp.parse()?,
            recovery: entry.recovery.map(|policy| match policy {
                hirsel_sdk::Recovery::Recovered => wire::Recovery::Recovered,
                hirsel_sdk::Recovery::Unrecovered => wire::Recovery::Unrecovered,
                hirsel_sdk::Recovery::Participating => wire::Recovery::Participating,
            }),
        };
        // The Describe schemas check each value where it is printed, so the kernel takes the
        // bytes as they are.
        let slot = SlotValidation {
            key: accept,
            value: accept,
        };
        let place = PlaceConfiguration {
            digest: self.launch.digest.clone(),
            target: self.launch.target.clone(),
            allowance: self.launch.n_place.parse()?,
            entries: vec![EntryValidation {
                want: want.clone(),
                arguments: accept,
                result: accept,
                slots: vec![slot; entry.slots.len()],
                kind: match entry.kind {
                    Kind::Granted => EntryKind::Granted,
                    Kind::Query => EntryKind::Query,
                    _ => EntryKind::Call,
                },
                event: None,
                state: None,
                message: None,
            }],
        };
        let outcome = self
            .frame
            .definitions()
            .iter()
            .position(|definition| definition["name"].as_str().map(short) == Some("Outcome"))
            .ok_or("the Frame schema has no Outcome")?;
        let outcome = Schema::value(json!([19, outcome]), self.frame.definitions().to_vec());
        let deadline = Instant::now() + self.timeout;
        let (address, cancel) = (self.url.address(), self.cancel.clone());
        let secure = self.url.secure();
        let dial: Dial = Arc::new(move |credential| {
            if secure {
                let socket =
                    WebSocket::connect_with(&address, credential, deadline, 262_144, |tcp| {
                        TlsSocket::new(&address, tcp)
                    })?;
                register_socket(socket, cancel.as_ref())
            } else {
                let socket = WebSocket::connect(&address, credential, deadline, 262_144)?;
                register_socket(socket, cancel.as_ref())
            }
        });
        let mut driver = Driver::new(place, u64::from_le_bytes(random()?), dial)
            .credential(self.credential.map(<[u8]>::to_vec));
        if let Some((t, n)) = stream {
            driver.state_mut().name_stream(wire::StreamId { t, n }, 0);
        }
        // The server's frame limit bounds every unit, and the largest is one message.
        let hard = Budget {
            bytes: 2 * MESSAGE_LIMIT as u64,
            work: 1 << 32,
        };
        let open = wire::Open {
            required: vec![wire::Capability::SessionMemory],
            hard: hard.clone(),
            reserve: Budget {
                bytes: 1024,
                work: 16,
            },
        };
        let mut session = Session {
            driver,
            request: self,
            want,
            outcome,
            budget: hard,
            deadline: Some(deadline),
            answered: false,
        };
        session.submit(HostCommand::Open(open))?;
        Ok(session)
    }
}

impl Session<'_> {
    fn submit(&mut self, command: HostCommand) -> Result<(), Error> {
        self.driver.submit(command).map_err(|refusal| {
            format!("the session refused the command: {}", refusal.case()).into()
        })
    }

    pub fn subscribe(&mut self, argument: &[u8]) -> Result<(), Error> {
        self.submit(HostCommand::Subscribe(
            HANDLE,
            self.want.clone(),
            argument.to_vec(),
        ))
    }

    /// The call timeout bounds each wait: for an image, or for the next of several calls.
    pub fn wait_again(&mut self) {
        self.deadline = Some(Instant::now() + self.request.timeout);
    }

    /// An established subscription may idle.
    pub fn follow(&mut self) {
        self.deadline = None;
    }

    /// The next unit. It waits until the deadline, then ends the session.
    pub fn next(&mut self) -> Result<Unit, Error> {
        let idle = Duration::from_secs(3600);
        loop {
            let deadline = self.deadline.unwrap_or_else(|| Instant::now() + idle);
            let page = match self.driver.next(&self.budget, deadline) {
                wire::PullResult::Page(page) => page,
                wire::PullResult::NeedBudget(_) => {
                    return Err("the session holds a unit beyond its own capacity".into());
                }
                wire::PullResult::Empty => {
                    if let Some(HandshakeRefusal::SubjectTooLong { limit, actual }) =
                        self.driver.state().handshake_refusal()
                    {
                        let refusal = format!("Caller subject is {actual} bytes, limit is {limit}");
                        return Err(refusal.into());
                    }
                    if self.driver.state().is_ended() {
                        return Err("the session ended".into());
                    }
                    if self.driver.state().is_offline() {
                        return self.lost(Vec::new());
                    }
                    if self
                        .deadline
                        .is_some_and(|deadline| deadline <= Instant::now())
                    {
                        let refused = self.driver.state().awaiting_welcome();
                        let reason = "timed out waiting for the server".into();
                        return self.over(reason, refused, Vec::new());
                    }
                    continue;
                }
            };
            self.driver.release(page.id);
            return match page.unit {
                Publication::Batch(batch) => {
                    self.answered = true;
                    Ok(Unit::Batch(batch))
                }
                Publication::Gap(gap) if self.driver.state().is_offline() => self.lost(gap.fates),
                Publication::Gap(gap) => Ok(Unit::Reset(self.driver.state().version(), gap.fates)),
                Publication::Ended(end) => {
                    let outcome = match &end.reason {
                        EndReason::Subscription(_, outcome) => Some(outcome.clone()),
                        _ => None,
                    };
                    Ok(Unit::Over(Over {
                        reason: self.ended(&end.reason),
                        refused: outcome.is_none() && !self.answered,
                        outcome,
                        fates: end.fates,
                    }))
                }
                Publication::Room(_) => Err("server sent Live out of order".into()),
                Publication::Latest(_, answer) => {
                    self.answered = true;
                    Ok(Unit::Latest(answer))
                }
            };
        }
    }

    /// The connection is gone and this session does not dial again.
    fn lost(&mut self, fates: Vec<Fate>) -> Result<Unit, Error> {
        let cancelled = self.request.cancel.as_ref().is_some_and(Cancel::cancelled);
        let dial = self.driver.dial_error().map(|error| error.reason.clone());
        let reason = match (&dial, self.driver.state().last_close_code()) {
            _ if cancelled => "cancelled".into(),
            _ if let Some(HandshakeRefusal::Behind(applied)) =
                self.driver.state().handshake_refusal() =>
            {
                format!(
                    "the reader is behind at {:016x}{:016x}:{}:{}",
                    applied.store.hi, applied.store.lo, applied.branch, applied.version
                )
            }
            _ if self.driver.state().handshake_refusal()
                == Some(HandshakeRefusal::BookmarkReset) =>
            {
                "the server refused the session bookmark".into()
            }
            (Some(reason), _) => reason.clone(),
            (None, Some(code)) => format!("server closed the session with code {code}"),
            (None, None) => "server closed the connection".into(),
        };
        self.over(reason, dial.is_some() || !self.answered, fates)
    }

    /// Closes a session that can learn nothing more, and collects what it still owes.
    fn over(&mut self, reason: String, refused: bool, mut fates: Vec<Fate>) -> Result<Unit, Error> {
        let _ = self.driver.submit(HostCommand::Close);
        let far = Instant::now() + Duration::from_secs(1);
        while let wire::PullResult::Page(page) = self.driver.next(&self.budget, far) {
            self.driver.release(page.id);
            match page.unit {
                Publication::Batch(batch) => fates.extend(batch.fates),
                Publication::Gap(gap) => fates.extend(gap.fates),
                Publication::Ended(end) => fates.extend(end.fates),
                Publication::Room(_) | Publication::Latest(..) => {}
            }
        }
        Ok(Unit::Over(Over {
            reason,
            refused,
            outcome: None,
            fates,
        }))
    }

    /// Why the kernel ended the session, in the caller's words.
    fn ended(&self, reason: &EndReason) -> String {
        let state = self.driver.state();
        let entry = self.request.entry;
        match (reason, state.placed().first()) {
            (_, Some(wire::Entry::Gone)) => format!(
                "the server does not serve `{}` with the described identity and fingerprints (args {:016x}, result {:016x}): Placed Gone; the call was not sent",
                entry.path(),
                self.want.args_fp,
                self.want.result_fp
            ),
            (EndReason::Malformed, Some(wire::Entry::Resolve(..))) => {
                "Placed Resolve is unsupported; the call was not sent".into()
            }
            (EndReason::Fenced, _) => match state.handshake_refusal() {
                Some(HandshakeRefusal::Launch {
                    digest,
                    target,
                    allowance,
                }) => {
                    let launch = self.request.launch;
                    format!(
                        "the server runs release {} ({target}, n_place {allowance}), not the described {} ({}, n_place {}); the call was not sent",
                        hex::encode(&digest),
                        hex::encode(&launch.digest),
                        launch.target,
                        launch.n_place
                    )
                }
                _ => match state.last_close_code() {
                    Some(code) => format!("the server closed the session with code {code}"),
                    None => "the server's Welcome is not valid".into(),
                },
            },
            (EndReason::Subscription(..), _) => "the query ended".into(),
            (EndReason::Closed, _) => "the session closed".into(),
            (EndReason::Malformed, _) => "the server sent a malformed frame".into(),
            (EndReason::Capacity(_), _) => {
                format!("the server's frames exceed {MESSAGE_LIMIT_MIB} MiB")
            }
            (other, _) => format!("the session ended: {}", other.case()),
        }
    }

    /// The outcome as the Frame codec prints it, with the version of the frame that carried it.
    fn fate(&self, fate: Fate, lost: &str) -> Result<Value, Error> {
        match fate.outcome {
            FateOutcome::Runner(outcome, version) => {
                let bytes =
                    hirsel_client::codec::encode(&outcome).map_err(|_| "Malformed: outcome")?;
                let mut fate = decode(&self.outcome, &bytes)?;
                fate["deliveryVersion"] = json!(version);
                Ok(fate)
            }
            FateOutcome::LocallyUnknown => Ok(locally_unknown(lost)),
            FateOutcome::LocalRefusal(refusal) => Err(match refusal.as_str() {
                "NoEntry" => match self.driver.state().placed().first() {
                    Some(wire::Entry::Resolve(..)) => {
                        "Placed Resolve is unsupported; the call was not sent".into()
                    }
                    _ => self.ended(&EndReason::Closed),
                },
                "FrameTooLarge" => "request exceeds the server frame limit".into(),
                "Closed" | "Cancelled" => lost.to_owned(),
                other => format!("{other}; the call was not sent"),
            }
            .into()),
        }
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        let _ = self.driver.submit(HostCommand::Close);
    }
}

/// Send a Call exactly once. A reply may be unavailable even when the Place has applied
/// the call.
pub(super) fn call(
    request: EntryRequest<'_>,
    argument: &[u8],
    stream: Option<(u64, u64)>,
) -> Result<Value, Error> {
    if request.local() && stream.is_some() {
        return Err("--stream is unavailable for an unrecovered transaction".into());
    }
    request.open(stream)?.call(INTENT, argument)
}

impl EntryRequest<'_> {
    /// The entry's calls take no stream position.
    pub fn local(&self) -> bool {
        matches!(
            self.entry.recovery,
            Some(hirsel_sdk::Recovery::Unrecovered | hirsel_sdk::Recovery::Participating)
        )
    }
}

impl Session<'_> {
    /// Sends one call and waits for its Fate. On a named stream the call takes the lane's
    /// position, and a recorded reply moves the lane to the next.
    pub fn call(&mut self, intent: &[u8], argument: &[u8]) -> Result<Value, Error> {
        u32::try_from(argument.len())?
            .checked_add(if self.request.local() { 24 } else { 40 })
            .ok_or("argument exceeds the Call item limit")?;
        let deadline_ms = u32::try_from(self.request.timeout.as_millis()).unwrap_or(u32::MAX);
        self.submit(HostCommand::Call(
            intent.to_vec(),
            self.want.clone(),
            argument.to_vec(),
            Some(deadline_ms),
            Vec::new(),
        ))?;
        let lost = "the session lost the reply";
        loop {
            let fates = match self.next()? {
                Unit::Batch(batch) => batch.fates,
                Unit::Reset(_, fates) => fates,
                Unit::Latest(_) => continue,
                Unit::Over(over) => {
                    let settled = over.fates.into_iter().find(|fate| fate.intent == intent);
                    return match settled {
                        Some(fate) => self.fate(fate, &over.reason),
                        None => Err(over.reason.into()),
                    };
                }
            };
            if let Some(fate) = fates.into_iter().find(|fate| fate.intent == intent) {
                return self.fate(fate, lost);
            }
        }
    }

    /// Asks the Place for the latest completed position of the Caller's `stream`.
    pub fn latest(&mut self, stream: (u64, u64)) -> Result<Option<(u64, Vec<u8>)>, Error> {
        let (t, n) = stream;
        self.submit(HostCommand::Latest(wire::StreamId { t, n }))?;
        loop {
            match self.next()? {
                Unit::Latest(answer) => return Ok(answer),
                Unit::Over(over) => return Err(over.reason.into()),
                Unit::Batch(_) | Unit::Reset(..) => {}
            }
        }
    }

    /// Names the stream of the session's calls and the position the next one takes.
    pub fn name_stream(&mut self, stream: (u64, u64), position: u64) {
        let (t, n) = stream;
        self.driver
            .state_mut()
            .name_stream(wire::StreamId { t, n }, position);
    }
}

impl Session<'_> {
    /// A subscription's terminal outcome, as the Frame codec prints it.
    pub fn outcome(&self, outcome: &wire::Outcome) -> Result<Value, Error> {
        let bytes = hirsel_client::codec::encode(outcome).map_err(|_| "Malformed: outcome")?;
        Ok(decode(&self.outcome, &bytes)?)
    }
}

pub(super) fn locally_unknown(error: impl std::fmt::Display) -> Value {
    json!({"tag": "LocallyUnknown", "reason": error.to_string()})
}

fn register_socket(
    socket: WebSocket<impl Socket + 'static>,
    cancel: Option<&Cancel>,
) -> Result<Box<dyn Transport>, DialError> {
    if let Some(cancel) = cancel {
        let mut state = cancel.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if state.0 {
            return Err(DialError {
                code: 1006,
                reason: "cancelled".into(),
            });
        }
        state.1 = Some(socket.stream().try_clone()?);
    }
    Ok(Box::new(socket))
}

struct TlsSocket(rustls::StreamOwned<rustls::ClientConnection, TcpSocket>);

impl TlsSocket {
    fn new(address: &Address, tcp: TcpSocket) -> Result<Self, DialError> {
        use rustls::pki_types::ServerName;
        use std::sync::OnceLock;
        static ROOTS: OnceLock<Result<Arc<rustls::RootCertStore>, hirsel_http::NoTrustRoots>> =
            OnceLock::new();
        let tls_error = |error: &dyn std::fmt::Display| DialError {
            code: 1006,
            reason: format!("TLS for {}: {error}", address.host),
        };
        let name = address.host.trim_start_matches('[').trim_end_matches(']');
        let name = ServerName::try_from(name)
            .map_err(|error| tls_error(&error))?
            .to_owned();
        let profile = hirsel_tls::OwnedKex::provisioned().map_err(|error| tls_error(&error))?;
        let roots = ROOTS
            .get_or_init(|| hirsel_http::native_roots().map(Arc::new))
            .clone()
            .map_err(|error| tls_error(&error))?;
        let config = hirsel_tls::owned_client(profile, roots).map_err(|error| tls_error(&error))?;
        let mut connection = rustls::ClientConnection::new(config.into(), name)
            .map_err(|error| tls_error(&error))?;
        let mut tcp = tcp;
        connection
            .complete_io(&mut tcp)
            .map_err(|error| tls_error(&error))?;
        let evidence = hirsel_tls::PeerEvidence::from_tls(
            &connection,
            profile,
            hirsel_tls::PeerAuth::PublicPkix,
            Some(address.host.clone()),
        )
        .map_err(|error| tls_error(&error))?;
        evidence.trace();
        Ok(Self(rustls::StreamOwned::new(connection, tcp)))
    }
}

impl std::io::Read for TlsSocket {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        std::io::Read::read(&mut self.0, buf)
    }
}

impl std::io::Write for TlsSocket {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(&mut self.0, buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.0)
    }
}

impl Socket for TlsSocket {
    fn tcp(&self) -> &TcpSocket {
        &self.0.sock
    }

    fn tcp_mut(&mut self) -> &mut TcpSocket {
        &mut self.0.sock
    }
}
