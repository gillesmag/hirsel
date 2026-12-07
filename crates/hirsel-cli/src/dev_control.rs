use super::{
    CONTROL_POLL, Error, STOP, checkpoint, fallback_sources, link, served, source_state, sources,
    stopped,
};
use crate::launcher::{dev::DeskEndpoint, session::InstallRefusal};
use crate::operator_cli::{
    finite::{Envelope, Failure},
    wait::Wait,
};
use hirsel_envelope::StreamKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    net::SocketAddr,
    os::unix::{
        fs::{MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[path = "dev_control_desk.rs"]
mod desk;
pub(crate) use desk::desk_exchange;

const RECEIPTS: usize = 64;
const MESSAGE_BYTES: u64 = 8192;
const DESK_PREFIX: &[u8] = b"desk ";
const DESK_HEADER_BYTES: usize = 21;
const IO_WAIT: Duration = Duration::from_secs(2);

pub(super) fn edit(paths: &[PathBuf]) -> String {
    edit_state(paths, &source_state(paths))
}

pub(super) fn edit_state(paths: &[PathBuf], state: &[super::directory::SourceStamp]) -> String {
    let mut hash = Sha256::new();
    for (path, metadata) in paths.iter().zip(state) {
        let bytes = path.as_os_str().as_encoded_bytes();
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        hash.update(serde_json::to_vec(&metadata).unwrap());
    }
    hirsel_core_ids::hex::encode(&hash.finalize())
}

#[derive(Clone)]
pub(super) struct State {
    session: Arc<Mutex<Session>>,
    link: Option<link::Control>,
    addresses: Arc<Value>,
    desk: Arc<Mutex<Option<DeskEndpoint>>>,
    desk_ask: Arc<AtomicU64>,
    served: Arc<Mutex<Option<served::Served>>>,
    jobs: checkpoint::Jobs,
}

struct Session {
    id: String,
    counter: u64,
    active: Option<Value>,
    receipts: VecDeque<Receipt>,
    stopping: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
pub(super) enum Outcome {
    Building,
    Activated,
    Unchanged,
    Failed,
    Superseded,
    Interrupted,
}

#[derive(Serialize)]
#[serde(tag = "kind")]
pub(super) enum Cause {
    CompilerDiagnostic {
        diagnostic: Box<hirsel_envelope::Diagnostic>,
    },
    InstallRefused {
        #[serde(serialize_with = "install_reason")]
        reason: InstallRefusal,
    },
    Failure {
        summary: &'static str,
    },
}

impl Cause {
    fn refusal(&self) -> hirsel_envelope::StreamRefusal {
        use hirsel_envelope::{ExitClass, Refusal, RefusalCode, RetryPolicy, StreamRefusal};
        let (code, message, diagnostics) = match self {
            Self::CompilerDiagnostic { diagnostic } => (
                RefusalCode::BuildRefused,
                diagnostic.message.clone(),
                vec![(**diagnostic).clone()],
            ),
            Self::InstallRefused { reason } => (
                RefusalCode::InstallRefused,
                format!("install refused: {}", install_label(reason)),
                vec![],
            ),
            Self::Failure { summary } => (RefusalCode::EditFailed, (*summary).to_owned(), vec![]),
        };
        StreamRefusal::from_parts(
            Refusal::new(code, ExitClass::Negative, message, RetryPolicy::None, None),
            diagnostics,
        )
    }
}

fn install_reason<S: serde::Serializer>(
    reason: &InstallRefusal,
    out: S,
) -> Result<S::Ok, S::Error> {
    out.serialize_str(install_label(reason))
}

fn install_label(reason: &InstallRefusal) -> &'static str {
    match reason {
        InstallRefusal::Held => "Held",
        InstallRefusal::Store => "Store",
        InstallRefusal::Place => "Place",
        InstallRefusal::Migration => "Migration",
        InstallRefusal::Current => "Current",
        InstallRefusal::Identity => "Identity",
        InstallRefusal::Capacity => "Capacity",
        InstallRefusal::Config => "Config",
        InstallRefusal::WrongVersion(_) => "WrongVersion",
        InstallRefusal::Predecessor(_) => "Predecessor",
        InstallRefusal::Unsettled => "Unsettled",
    }
}

#[derive(Serialize)]
struct Attempt {
    edit: String,
    sequence: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<String>,
}

#[derive(Serialize)]
struct Receipt {
    attempted: Attempt,
    active: Option<Value>,
    superseded: Option<Value>,
    state: Outcome,
    #[serde(skip)]
    cause: Option<Cause>,
}

impl Receipt {
    fn value(&self) -> Value {
        let mut value = json!(self);
        if self.state == Outcome::Failed
            && let Some(cause) = &self.cause
        {
            value["cause"] = json!(cause);
            value["log"] = json!("hirsel dev stderr");
        }
        value
    }
}

impl State {
    pub(super) fn new(link: Option<link::Control>, addresses: Value) -> Self {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            session: Arc::new(Mutex::new(Session {
                id: format!("{}-{}", std::process::id(), started.as_nanos()),
                counter: 0,
                active: None,
                receipts: VecDeque::new(),
                stopping: false,
            })),
            link,
            addresses: Arc::new(addresses),
            desk: Arc::new(Mutex::new(None)),
            desk_ask: Arc::new(AtomicU64::new(0)),
            served: Arc::new(Mutex::new(None)),
            jobs: checkpoint::Jobs::default(),
        }
    }

    /// The checkpoint or restore a client asked for, with its reply channel.
    pub(super) fn take_job(&self) -> Option<(checkpoint::Job, std::sync::mpsc::Sender<Value>)> {
        self.jobs.take()
    }

    /// Refuses any checkpoint or restore the ended supervisor loop can no longer run.
    pub(super) fn close_jobs(&self) {
        self.jobs.close();
    }

    pub(super) fn set_desk(&self, endpoint: Option<DeskEndpoint>) {
        *self.desk.lock().unwrap() = endpoint;
    }

    pub(super) fn session(&self) -> String {
        self.session.lock().unwrap().id.clone()
    }

    pub(super) fn active(&self, active: Option<Value>) {
        self.session.lock().unwrap().active = active;
    }

    pub(super) fn served(&self, served: Option<served::Served>) {
        *self.served.lock().unwrap() = served;
    }

    pub(super) fn begin(&self, edit: String) -> io::Result<u64> {
        let mut state = self.session.lock().unwrap();
        let sequence = state
            .counter
            .checked_add(1)
            .ok_or_else(|| io::Error::other("dev edit sequence exhausted"))?;
        state.counter = sequence;
        let receipt = Receipt {
            attempted: Attempt {
                edit,
                sequence: sequence.to_string(),
                generation: None,
            },
            active: state.active.clone(),
            superseded: None,
            state: Outcome::Building,
            cause: None,
        };
        if state.receipts.len() == RECEIPTS {
            state.receipts.pop_front();
        }
        state.receipts.push_back(receipt);
        Ok(sequence)
    }

    pub(super) fn generation(&self, generation: u64) {
        if let Some(receipt) = self.session.lock().unwrap().receipts.back_mut() {
            receipt.attempted.generation = Some(generation.to_string());
        }
    }

    pub(super) fn failed(&self, cause: Cause) {
        if let Some(receipt) = self.session.lock().unwrap().receipts.back_mut()
            && receipt.state == Outcome::Building
        {
            receipt.cause.get_or_insert(cause);
        }
    }

    pub(super) fn finish(
        &self,
        outcome: Outcome,
        superseded: Option<Value>,
    ) -> (Value, Option<hirsel_envelope::StreamRefusal>) {
        let mut state = self.session.lock().unwrap();
        let active = state.active.clone();
        let receipt = state.receipts.back_mut().expect("finish follows begin");
        receipt.active = active;
        receipt.superseded = superseded;
        receipt.state = outcome;
        if outcome != Outcome::Failed {
            receipt.cause = None;
        }
        (receipt.value(), receipt.cause.as_ref().map(Cause::refusal))
    }

    pub(super) fn snapshot(&self) -> Value {
        let state = self.session.lock().unwrap();
        summary(&state, state.receipts.back())
    }
}

fn summary(state: &Session, receipt: Option<&Receipt>) -> Value {
    let mut value = receipt.map_or_else(
        || json!({"attempted":null, "superseded":null, "state":null}),
        Receipt::value,
    );
    value["active"] = json!(state.active);
    value["stopping"] = json!(state.stopping);
    value
}

fn outcome(reply: &Value) -> Result<Option<Outcome>, Failure> {
    serde_json::from_value(reply["state"].clone()).map_err(|error| Failure::io(error.into()))
}

pub(super) fn socket_path(server: &Path) -> io::Result<PathBuf> {
    let identity = fs::metadata(server)?;
    let digest = Sha256::digest(server.as_os_str().as_encoded_bytes());
    let path = hirsel_host_tools::runtime_directory("hirsel")?;
    Ok(path.join(format!(
        "dev-{:x}-{:x}-{}.sock",
        identity.dev(),
        identity.ino(),
        hirsel_core_ids::hex::encode(&digest[..8])
    )))
}

pub(super) fn at_socket<T: Send>(
    path: &Path,
    open: impl FnOnce(&Path) -> io::Result<T> + Send,
) -> io::Result<T> {
    let parent = std::fs::File::open(path.parent().expect("dev runtime directory"))?;
    crate::host::with_socket_path(
        &parent,
        Path::new(path.file_name().expect("dev socket name")),
        open,
    )
}

pub(super) struct Server {
    shutdown: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
    path: PathBuf,
}

impl Server {
    pub(super) fn start(project: &Path, state: State) -> Result<Self, Error> {
        let path = socket_path(project)?;
        // The project's dev lock is held throughout this server's lifetime.
        match fs::remove_file(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let listener = at_socket(&path, |p| UnixListener::bind(p))?;
        let mut server = Self {
            shutdown: Arc::new(AtomicBool::new(false)),
            worker: None,
            path,
        };
        fs::set_permissions(&server.path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let shutdown = Arc::clone(&server.shutdown);
        server.worker = Some(thread::Builder::new().spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = serve(stream, &state);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(CONTROL_POLL)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                    Err(_) => break,
                }
            }
        })?);
        Ok(server)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            #[expect(
                clippy::disallowed_methods,
                reason = "joined in drop: resuming the panic mid-unwind would abort, and the panic hook already reported it"
            )]
            let _ = worker.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn serve(mut peer: UnixStream, state: &State) -> io::Result<()> {
    if hirsel_host_tools::peer_uid(&peer)? != crate::operator::operator_uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    // Darwin inherits O_NONBLOCK from the listener. Read through the
    // client's half-close under the existing timeout.
    peer.set_nonblocking(false)?;
    hirsel_host_tools::socket_option(peer.set_read_timeout(Some(IO_WAIT)))?;
    hirsel_host_tools::socket_option(peer.set_write_timeout(Some(IO_WAIT)))?;
    let mut request = Vec::new();
    let max_read = (crate::operator::MAX_FRAME as u64).max(MESSAGE_BYTES);
    (&mut peer).take(max_read).read_to_end(&mut request)?;
    if let Some(body) = request.strip_prefix(DESK_PREFIX) {
        return desk::serve(peer, state, body);
    }
    if request == served::REQUEST {
        let current = state.served.lock().unwrap().clone();
        return served::answer(peer, current);
    }
    if request.len() as u64 > MESSAGE_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let link = state.link.clone();
    let mut reply = match request.as_slice() {
        b"status" => {
            let session = state.session.lock().unwrap();
            summary(&session, session.receipts.back())
        }
        b"stop" => {
            let mut session = state.session.lock().unwrap();
            session.stopping = true;
            STOP.store(true, Ordering::Relaxed);
            summary(&session, session.receipts.back())
        }
        b"link open" => link
            .as_ref()
            .map(link::Control::open)
            .unwrap_or_else(|| json!({"address":null})),
        b"link cut" => link
            .as_ref()
            .map(link::Control::cut)
            .unwrap_or_else(|| json!({"address":null})),
        bytes if bytes.strip_prefix(b"link hold ").is_some() => {
            let direction =
                std::str::from_utf8(&bytes[10..]).map_err(|_| io::ErrorKind::InvalidInput)?;
            link.as_ref()
                .map(|control| control.hold(direction))
                .transpose()?
                .unwrap_or_else(|| json!({"address":null}))
        }
        bytes if bytes.starts_with(b"checkpoint ") => {
            checkpoint::request(&state.jobs, false, &bytes[11..])
        }
        bytes if bytes.starts_with(b"restore ") => {
            checkpoint::request(&state.jobs, true, &bytes[8..])
        }
        bytes if bytes.len() == 64 => {
            let session = state.session.lock().unwrap();
            let receipt = session
                .receipts
                .iter()
                .rev()
                .find(|entry| entry.attempted.edit.as_bytes() == bytes);
            receipt.map_or_else(|| summary(&session, None), Receipt::value)
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    {
        let session = state.session.lock().unwrap();
        reply["stopping"] = json!(session.stopping || stopped());
        reply["session"] = json!(session.id);
    }
    reply["addresses"] = (*state.addresses).clone();
    serde_json::to_writer(&mut peer, &reply)?;
    Ok(())
}

fn query(socket: &Path, request: &[u8]) -> Result<Option<Value>, Failure> {
    query_waiting(socket, request, Some(IO_WAIT))
}

/// `query` with the reply's read wait, None for a request that waits on supervisor work.
pub(super) fn query_waiting(
    socket: &Path,
    request: &[u8],
    read_wait: Option<Duration>,
) -> Result<Option<Value>, Failure> {
    let mut stream = match at_socket(socket, |p| UnixStream::connect(p)) {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(Failure::io(e)),
    };
    if hirsel_host_tools::peer_uid(&stream).map_err(Failure::io)? != crate::operator::operator_uid()
    {
        return Err(Failure::input("dev", "dev socket has a different peer UID"));
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(read_wait)).map_err(Failure::io)?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))
        .map_err(Failure::io)?;
    let exchange = || -> io::Result<Vec<u8>> {
        stream.write_all(request)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        let mut bytes = Vec::new();
        stream.take(MESSAGE_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match exchange() {
        Ok(bytes) if bytes.is_empty() => Ok(None),
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(Failure::damaged),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::NotConnected
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(Failure::io(error)),
    }
}

fn project(directory: Option<&str>, env: &mut Envelope) -> Result<PathBuf, Failure> {
    let project =
        fs::canonicalize(directory.unwrap_or(".")).map_err(|e| Failure::input("directory", e))?;
    env.set_target(json!({"kind":"dev","directory":project}));
    let socket = socket_path(&project).map_err(Failure::io)?;
    Ok(socket)
}

pub(crate) fn status(
    directory: Option<&str>,
    ready: bool,
    env: &mut Envelope,
) -> Result<(), Failure> {
    use crate::operator_cli::finite::RefusalCode;
    let socket = project(directory, env)?;
    let reply = query(&socket, b"status")?
        .ok_or_else(|| Failure::blocked(RefusalCode::Unavailable, "no live dev session"))?;
    let active = !reply["active"].is_null() && reply["stopping"] == false;
    let failed = outcome(&reply)? == Some(Outcome::Failed) || reply["stopping"] == true;
    env.set_result(reply);
    if ready && !active {
        if failed {
            return Err(Failure::negative(
                RefusalCode::Unready,
                "the dev session has no serving release",
            ));
        }
        return Err(Failure::blocked(
            RefusalCode::Unproved,
            "the dev session has no serving proof yet",
        ));
    }
    Ok(())
}

pub(super) fn trace_session(project: &Path) -> Result<Option<String>, Failure> {
    let socket = socket_path(project).map_err(Failure::io)?;
    Ok(query(&socket, b"status")?.and_then(|reply| reply["session"].as_str().map(str::to_owned)))
}

pub(crate) fn run(req: hirsel_cli_args::Request<hirsel_cli_args::DevControlOption>) -> i32 {
    use crate::operator_cli::finite::{ContractMode, Effect, RefusalCode};
    let mut env = Envelope::read(req.command.name);
    env.contract = ContractMode::Wait;
    let machine = req
        .options
        .contains(&hirsel_cli_args::DevControlOption::Json);
    if req.command.name == "dev trace" {
        let follow = req
            .options
            .contains(&hirsel_cli_args::DevControlOption::Follow);
        env.contract = if follow {
            ContractMode::Wait
        } else {
            ContractMode::Read
        };
        let directory = req.positional.as_deref().unwrap_or(".");
        let observed = fs::canonicalize(directory)
            .map_err(|error| Failure::input("directory", error))
            .and_then(|directory| super::telemetry::observe(&directory, follow, machine));
        return match observed {
            Ok(()) => 0,
            Err(failure) => {
                env.fail(failure);
                if machine {
                    hirsel_cli_args::render::emit_stream_end(
                        json!({"kind":"dev_trace","directory":directory}),
                        &mut env.inner,
                    )
                } else {
                    env.render(false)
                }
            }
        };
    }
    let action = || -> Result<(), Failure> {
        let named = matches!(
            req.command.name,
            "dev link hold" | "dev checkpoint" | "dev restore"
        );
        let directory = if named {
            req.arguments.first().map(String::as_str)
        } else {
            req.positional.as_deref()
        };
        let socket = project(directory, &mut env)?;
        let wait = Wait::start(None)?;
        if let restore @ ("dev checkpoint" | "dev restore") = req.command.name {
            let name = req.positional.as_deref();
            return checkpoint::client(&socket, restore == "dev restore", name, &mut env);
        }
        if req.command.name.starts_with("dev link") {
            let command = match req.command.name {
                "dev link hold" => match req.positional.as_deref() {
                    Some(direction @ ("in" | "out" | "both")) => {
                        format!("link hold {direction}").into_bytes()
                    }
                    _ => {
                        return Err(Failure::input(
                            "direction",
                            "dev link hold expects in, out or both",
                        ));
                    }
                },
                "dev link open" => b"link open".to_vec(),
                "dev link cut" => b"link cut".to_vec(),
                _ => unreachable!(),
            };
            let reply = query(&socket, &command)?
                .ok_or_else(|| Failure::blocked(RefusalCode::Unavailable, "no live dev session"))?;
            if reply["address"].is_null() {
                return Err(Failure::blocked(
                    RefusalCode::Unavailable,
                    "the dev session was not started with --link",
                ));
            }
            env.set_result(reply);
            env.set_outcome("Link", Effect::Committed);
            return Ok(());
        }
        if req.command.name == "dev stop" {
            let reply = query(&socket, b"stop")?
                .ok_or_else(|| Failure::blocked(RefusalCode::Unavailable, "no live dev session"))?;
            let session = reply["session"].clone();
            env.set_result(reply);
            while query(&socket, b"status")?.is_some_and(|current| current["session"] == session) {
                wait.poll()?;
            }
            env.set_outcome("Stopped", Effect::Committed);
            return Ok(());
        }
        let directory = Path::new(req.positional.as_deref().unwrap_or("."))
            .canonicalize()
            .map_err(Failure::io)?;
        let capture = || {
            edit(
                &sources(&directory)
                    .map(|s| s.files)
                    .unwrap_or_else(|_| fallback_sources(&directory)),
            )
        };
        let wanted = capture();
        loop {
            let reply = query(&socket, wanted.as_bytes())?.ok_or_else(|| {
                Failure::blocked(
                    RefusalCode::Unavailable,
                    "dev session ended before the selected edit finished",
                )
            })?;
            let state = outcome(&reply)?;
            let completed =
                reply["attempted"]["edit"] == wanted && state != Some(Outcome::Building);
            let interrupted = state == Some(Outcome::Interrupted) || reply["stopping"] == true;
            env.set_result(reply);
            if completed && state == Some(Outcome::Superseded) {
                return Err(Failure::blocked(
                    RefusalCode::Superseded,
                    "a newer save superseded the selected edit",
                ));
            }
            if completed && !interrupted {
                if state == Some(Outcome::Failed) {
                    return Err(Failure::negative(
                        RefusalCode::EditFailed,
                        "the selected edit did not activate",
                    ));
                }
                return Ok(());
            }
            if interrupted {
                return Err(Failure::blocked(
                    RefusalCode::Interrupted,
                    "the dev session is stopping",
                ));
            }
            if env.result_ref()["attempted"].is_null() && capture() != wanted {
                env.result_mut()["attempted"] = json!({"edit":wanted});
                return Err(Failure::blocked(
                    RefusalCode::Superseded,
                    "the selected edit changed before it was observed",
                ));
            }
            wait.poll()?;
        }
    };
    let mut action = action;
    if let Err(failure) = action() {
        env.fail(failure);
    }
    env.render(machine)
}

impl super::Supervisor<'_> {
    pub(super) fn lifecycle(
        &self,
        state: &str,
        mut payload: serde_json::Value,
    ) -> Result<(), Error> {
        payload["state"] = state.into();
        payload["listen"] = self.public.to_string().into();
        if self.options.json {
            record(Some(&self.options.name), StreamKind::Event, None, payload)?;
        } else if self.options.workspace || state != "Serving" {
            eprintln!("hirsel dev {}: {payload}", self.options.name);
        }
        Ok(())
    }
}

/// One stdout line, or one `event` record under `--json`, for a bound dev edge.
pub(super) fn announce_edge(json: bool, name: &str, address: SocketAddr) -> io::Result<()> {
    if json {
        let payload = json!({"event":"address","service":"edge","address":address.to_string()});
        return write_record(
            json!({"kind":"dev","edge":name}),
            StreamKind::Event,
            None,
            payload,
        );
    }
    let mut stdout = hirsel_guard::output::stdout().lock();
    writeln!(
        stdout,
        "hirsel dev listen service=edge address={address} edge={name}"
    )?;
    stdout.flush()
}

pub(super) fn record(
    place: Option<&str>,
    kind: StreamKind,
    attempt: Option<u64>,
    payload: Value,
) -> io::Result<()> {
    let mut subject = json!({"kind":"dev"});
    if let Some(place) = place {
        subject["place"] = place.into();
    }
    write_record(subject, kind, attempt, payload)
}

fn write_record(
    subject: Value,
    kind: StreamKind,
    attempt: Option<u64>,
    payload: Value,
) -> io::Result<()> {
    let mut stdout = hirsel_guard::output::stdout().lock();
    let observed_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|v| v.as_millis().to_string());
    let record = hirsel_envelope::StreamRecord {
        v: hirsel_envelope::SCHEMA_VERSION,
        kind,
        subject,
        operation: attempt.map(|v| Value::String(v.to_string())),
        cursor: None,
        observed_at,
        payload,
    };
    serde_json::to_writer(&mut stdout, &record)?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::{
        dev::DevEndpoint,
        session::{
            DeskAsker, DeskBoundary, DeskNote, DeskTarget, HostCommand, HostReply, Wire,
            write_frame,
        },
    };

    #[test]
    fn selected_receipt_retains_first_cause_across_newer_saves() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::new(None, json!({}));
        let _server = Server::start(dir.path(), state.clone()).unwrap();
        let path = socket_path(dir.path()).unwrap();
        let rejected = "a".repeat(64);
        let superseded = "b".repeat(64);
        let repaired = "c".repeat(64);
        let active = json!({"generation":"1"});
        state.active(Some(active.clone()));
        state.begin(rejected.clone()).unwrap();
        state.generation(2);
        state.failed(Cause::InstallRefused {
            reason: InstallRefusal::Predecessor(vec![65; MESSAGE_BYTES as usize]),
        });
        state.failed(Cause::Failure {
            summary: "recovery failed",
        });
        state.finish(Outcome::Failed, None);
        state.begin(superseded.clone()).unwrap();
        state.finish(Outcome::Superseded, None);
        state.begin(repaired.clone()).unwrap();
        state.active(Some(json!({"generation":"3"})));
        state.finish(Outcome::Activated, Some(active.clone()));

        let latest = query(&path, b"status").unwrap().unwrap();
        assert_eq!(latest["attempted"]["edit"], repaired);
        assert_eq!(latest["state"], "Activated");
        assert!(latest["cause"].is_null());
        let skipped = query(&path, superseded.as_bytes()).unwrap().unwrap();
        assert_eq!(skipped["state"], "Superseded");
        assert!(skipped["cause"].is_null());
        let failed = query(&path, rejected.as_bytes()).unwrap().unwrap();
        assert_eq!(failed["active"], active);
        assert_eq!(failed["attempted"]["generation"], "2");
        assert_eq!(
            failed["cause"],
            json!({"kind":"InstallRefused","reason":"Predecessor"})
        );
    }

    fn read_test_frame(stream: &mut UnixStream) -> Vec<u8> {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).unwrap();
        let size = u32::from_le_bytes(header) as usize;
        let mut body = vec![0u8; size];
        stream.read_exact(&mut body).unwrap();
        body
    }

    #[test]
    fn host_command_desk_timeline_and_at_round_trip() {
        for cmd in [
            HostCommand::DeskTimeline(4096),
            HostCommand::DeskAt(
                7,
                DeskAsker::Operator,
                0,
                DeskTarget::Latest,
                b"cat".to_vec(),
            ),
            HostCommand::DeskAt(
                8,
                DeskAsker::Operator,
                42,
                DeskTarget::Version(0, 19),
                b"page".to_vec(),
            ),
            HostCommand::DeskAt(
                9,
                DeskAsker::Caller(2, b"sub".to_vec()),
                0,
                DeskTarget::At(0, 1_700_000_000_000),
                b"stats".to_vec(),
            ),
            HostCommand::DeskAt(
                10,
                DeskAsker::Operator,
                0,
                DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Version(0, 5)),
                b"cat".to_vec(),
            ),
            HostCommand::DeskAt(
                11,
                DeskAsker::Operator,
                0,
                DeskTarget::DiffLast,
                b"cat".to_vec(),
            ),
            HostCommand::DeskAt(
                12,
                DeskAsker::Operator,
                99,
                DeskTarget::DiffBase,
                b"get".to_vec(),
            ),
        ] {
            let encoded = cmd.encode();
            let decoded = HostCommand::decode(&encoded).unwrap();
            assert_eq!(decoded, cmd);
        }
    }

    #[test]
    fn dev_control_desk_ingress_relays_frames_and_refuses_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::new(None, json!({}));
        let _server = Server::start(dir.path(), state.clone()).unwrap();
        let path = dir.path().to_str().unwrap();

        // No active serving Place yet -> Conflict refusal.
        let err = desk_exchange(path, 0, DeskTarget::Latest, b"ping").unwrap_err();
        assert_eq!(err.1, 1);
        assert!(err.0.contains("Conflict"), "unexpected error: {}", err.0);

        // Attach a simulated serving Place HostControl socketpair.
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let endpoint = Arc::new(Mutex::new(Some(DevEndpoint::new(ours).unwrap())));
        state.set_desk(Some(DeskEndpoint::Dedicated(endpoint)));

        let responder = thread::spawn(move || {
            for expected_target in [
                DeskTarget::Version(0, 5),
                DeskTarget::Latest,
                DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Latest),
                DeskTarget::DiffLast,
                DeskTarget::DiffBase,
            ] {
                let raw = read_test_frame(&mut theirs);
                let HostCommand::DeskAt(ask, asker, pin, target, frame) =
                    HostCommand::decode(&raw).unwrap()
                else {
                    panic!("expected DeskAt");
                };
                assert_eq!(asker, DeskAsker::Operator);
                assert_eq!(target, expected_target);
                let out_pin = if pin == 0 { 99 } else { pin };
                let reply = HostReply::Desk(
                    ask,
                    out_pin,
                    [b"reply:".as_slice(), frame.as_slice()].concat(),
                    DeskNote {
                        collection: "items".into(),
                        plan: 1,
                        rows: 1,
                        read_bytes: 10,
                        refused: false,
                    },
                );
                write_frame(&mut theirs, &reply).unwrap();
            }
        });

        let (pin, reply1) = desk_exchange(path, 0, DeskTarget::Version(0, 5), b"v5").unwrap();
        assert_eq!(pin, 99);
        assert_eq!(reply1, b"reply:v5");

        let (pin2, reply2) = desk_exchange(path, pin, DeskTarget::Latest, b"p2").unwrap();
        assert_eq!(pin2, 99);
        assert_eq!(reply2, b"reply:p2");

        let (pin3, reply3) = desk_exchange(
            path,
            0,
            DeskTarget::Diff(DeskBoundary::Version(0, 4), DeskBoundary::Latest),
            b"diff",
        )
        .unwrap();
        assert_eq!(pin3, 99);
        assert_eq!(reply3, b"reply:diff");

        let (pin4, reply4) = desk_exchange(path, 0, DeskTarget::DiffLast, b"last").unwrap();
        assert_eq!(pin4, 99);
        assert_eq!(reply4, b"reply:last");

        let (pin5, reply5) = desk_exchange(path, pin4, DeskTarget::DiffBase, b"base").unwrap();
        assert_eq!(pin5, 99);
        assert_eq!(reply5, b"reply:base");

        responder.join().unwrap();
        state.set_desk(None);
    }

    #[test]
    fn dev_timeline_bytes_setting_resolves_defaults_and_overrides() {
        use crate::launch_settings::{Assignments, DEV_DESK_TIMELINE_BYTES, DevTiming};
        let mut empty = Assignments::default();
        let default = DevTiming::resolve(&mut empty, None).unwrap();
        assert_eq!(default.desk_timeline_bytes, 16 << 20);

        let mut custom = Assignments::default();
        custom
            .insert(&format!("{}=8192", DEV_DESK_TIMELINE_BYTES.key))
            .unwrap();
        let resolved = DevTiming::resolve(&mut custom, None).unwrap();
        assert_eq!(resolved.desk_timeline_bytes, 8192);

        let mut zero = Assignments::default();
        zero.insert(&format!("{}=0", DEV_DESK_TIMELINE_BYTES.key))
            .unwrap();
        assert_eq!(
            DevTiming::resolve(&mut zero, None)
                .unwrap()
                .desk_timeline_bytes,
            0
        );
    }
}
