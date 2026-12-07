//! Client of the UID-checked local dev control socket, shared with operator commands.
use crate::launcher::session::{DeskBoundary, DeskTarget};
use hirsel_cli_output::{Envelope, Failure, RefusalCode};
use hirsel_envelope::StreamKind;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const MESSAGE_BYTES: u64 = 8192;
pub const DESK_PREFIX: &[u8] = b"desk ";
pub const DESK_HEADER_BYTES: usize = 21;
pub const CONTROL_POLL: Duration = Duration::from_millis(100);
pub const IO_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
pub enum Outcome {
    Building,
    Activated,
    Unchanged,
    Failed,
    Superseded,
    Interrupted,
}

pub fn outcome(reply: &Value) -> Result<Option<Outcome>, Failure> {
    serde_json::from_value(reply["state"].clone()).map_err(|error| Failure::io(error.into()))
}

pub fn socket_path(server: &Path) -> io::Result<PathBuf> {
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

pub fn at_socket<T: Send>(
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

pub fn query(socket: &Path, request: &[u8]) -> Result<Option<Value>, Failure> {
    query_waiting(socket, request, Some(IO_WAIT))
}

/// `query` with the reply's read wait, None for a request that waits on supervisor work.
pub fn query_waiting(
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

pub fn project(directory: Option<&str>, env: &mut Envelope) -> Result<PathBuf, Failure> {
    let project =
        fs::canonicalize(directory.unwrap_or(".")).map_err(|e| Failure::input("directory", e))?;
    env.set_target(json!({"kind":"dev","directory":project}));
    let socket = socket_path(&project).map_err(Failure::io)?;
    Ok(socket)
}

pub fn status(directory: Option<&str>, ready: bool, env: &mut Envelope) -> Result<(), Failure> {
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

pub fn trace_session(project: &Path) -> Result<Option<String>, Failure> {
    let socket = socket_path(project).map_err(Failure::io)?;
    Ok(query(&socket, b"status")?.and_then(|reply| reply["session"].as_str().map(str::to_owned)))
}

pub fn record(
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

pub fn write_record(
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

fn encode_desk_boundary(boundary: DeskBoundary, out: &mut Vec<u8>) {
    let (tag, branch, value) = match boundary {
        DeskBoundary::Latest => (0u8, 0u32, 0u64),
        DeskBoundary::Version(b, v) => (1u8, b, v),
        DeskBoundary::At(b, ms) => (2u8, b, ms),
    };
    out.push(tag);
    out.extend_from_slice(&branch.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
}

/// Sends one `store.desk_frame` request to a live `hirsel dev` session's serving Place over
/// its UID-verified control socket and returns `(pin, reply_bytes)`.
pub fn desk_exchange(
    directory: &str,
    pin: u64,
    target: DeskTarget,
    frame: &[u8],
) -> Result<(u64, Vec<u8>), (String, i32)> {
    const UNAVAILABLE: i32 = 75;
    let project = fs::canonicalize(directory).map_err(|e| {
        (
            format!("refused: invalid dev directory {directory}: {e}"),
            1,
        )
    })?;
    let socket = socket_path(&project)
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    let mut stream = match at_socket(&socket, |p| UnixStream::connect(p)) {
        Ok(stream) => stream,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err((
                format!(
                    "temporarily unavailable: no live hirsel dev session for {}",
                    project.display()
                ),
                UNAVAILABLE,
            ));
        }
        Err(e) => return Err((format!("temporarily unavailable: {e}"), UNAVAILABLE)),
    };
    let peer = hirsel_host_tools::peer_uid(&stream)
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    if peer != crate::operator::operator_uid() {
        return Err(("refused: dev socket has a different peer UID".into(), 1));
    }
    hirsel_host_tools::socket_option(stream.set_read_timeout(Some(IO_WAIT)))
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    hirsel_host_tools::socket_option(stream.set_write_timeout(Some(IO_WAIT)))
        .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    let mut payload = Vec::with_capacity(DESK_PREFIX.len() + 35 + frame.len());
    payload.extend_from_slice(DESK_PREFIX);
    payload.extend_from_slice(&pin.to_be_bytes());
    match target {
        DeskTarget::Latest => {
            payload.push(0u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
        DeskTarget::Version(b, v) => {
            payload.push(1u8);
            payload.extend_from_slice(&b.to_be_bytes());
            payload.extend_from_slice(&v.to_be_bytes());
        }
        DeskTarget::At(b, ms) => {
            payload.push(2u8);
            payload.extend_from_slice(&b.to_be_bytes());
            payload.extend_from_slice(&ms.to_be_bytes());
        }
        DeskTarget::Diff(from, to) => {
            payload.push(3u8);
            encode_desk_boundary(from, &mut payload);
            encode_desk_boundary(to, &mut payload);
        }
        DeskTarget::DiffLast => {
            payload.push(4u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
        DeskTarget::DiffBase => {
            payload.push(5u8);
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&0u64.to_be_bytes());
        }
    }
    payload.extend_from_slice(frame);
    let mut response = Vec::new();
    let max_reply = (crate::operator::MAX_FRAME as u64) + 16;
    (|| -> io::Result<()> {
        stream.write_all(&payload)?;
        stream.shutdown(std::net::Shutdown::Write)?;
        stream.take(max_reply).read_to_end(&mut response)?;
        Ok(())
    })()
    .map_err(|e| (format!("temporarily unavailable: {e}"), UNAVAILABLE))?;
    match response.split_first() {
        Some((0, rest)) if rest.len() >= 8 => {
            let answered = u64::from_be_bytes(rest[..8].try_into().unwrap());
            Ok((answered, rest[8..].to_vec()))
        }
        Some((1, detail)) => Err((format!("refused: {}", String::from_utf8_lossy(detail)), 1)),
        _ => Err((
            "temporarily unavailable: dev session closed the desk connection".into(),
            UNAVAILABLE,
        )),
    }
}
