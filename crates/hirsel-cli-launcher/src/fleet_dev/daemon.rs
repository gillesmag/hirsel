//! Local Fleet dev daemon, Unix control socket RPC, and pure-Hirsel `local_bucket` supervisor.
use super::{
    CONTROL_SOCKET, ClusterStatus, Error, FleetDevCredentials, LocalFleetProfile, NodeConfig,
    RPC_TIMEOUT, load_or_create_credentials, prepare_node_layout, validate_profile,
    write_json_durable,
};
use crate::launcher::runtime_stamp::{
    self, RuntimeStampGuard, StartOrReuse, live_owner, wait_for_owner_exit,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};
use std::time::Duration;

/// Running pure-Hirsel `local_bucket` child process controlled over private stdin/stdout pipes.
pub(crate) struct LocalBucketProcess {
    child: BucketChild,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    pub port: u16,
    pub endpoint: String,
}

struct BucketChild(Child);

impl BucketChild {
    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for BucketChild {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Build the `local_bucket` helper command with a bounded default untied worker count
/// unless the caller explicitly set `HIRSEL_UNTIED`.
pub(crate) fn local_bucket_command(bin: &Path) -> std::process::Command {
    crate::child_env::helper_command(bin)
}

impl LocalBucketProcess {
    /// Starts the one loopback authority for `state`. The caller owns the state lock.
    /// Refuse an incompatible profile before writing credentials or starting the helper.
    pub(crate) fn start(
        state: &Path,
        profile: &LocalFleetProfile,
        bin: &Path,
    ) -> Result<(Self, FleetDevCredentials), Error> {
        validate_profile(profile, "http://127.0.0.1", None, None)?;
        let credentials = load_or_create_credentials(state, &profile.bucket_name)?;
        let process = Self::spawn(bin, &state.join("bucket"), profile, &credentials)?;
        Ok((process, credentials))
    }

    fn spawn(
        bin: &Path,
        bucket_dir: &Path,
        profile: &LocalFleetProfile,
        creds: &FleetDevCredentials,
    ) -> Result<Self, Error> {
        fs::create_dir_all(bucket_dir)?;
        // The Catalog pins the endpoint in its enrollment seed. A restart must
        // bind the same address, not silently pick a new port if it is busy.
        let port_path = bucket_dir.join("port.json");
        let persisted: Option<u16> = match fs::read(&port_path) {
            Ok(bytes) => {
                let port = serde_json::from_slice(&bytes)?;
                if port == 0 {
                    return Err("local_bucket persisted port must not be zero".into());
                }
                Some(port)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(port) = persisted
            && profile.port != 0
            && profile.port != port
        {
            return Err(format!(
                "local_bucket uses persisted port {port}; requested {}",
                profile.port
            )
            .into());
        }
        let requested = persisted.unwrap_or(profile.port);
        let bin = std::path::absolute(bin)?;
        let mut cmd = local_bucket_command(&bin);
        // Keep terminal signals to the supervisor from stopping storage
        // before the Places that use it have drained.
        cmd.process_group(0)
            .current_dir(bucket_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        crate::host::kill_with_parent(&mut cmd);
        let mut child = BucketChild(
            cmd.spawn()
                .map_err(|e| format!("failed to spawn local_bucket {}: {e}", bin.display()))?,
        );
        let mut stdin = child
            .0
            .stdin
            .take()
            .ok_or("local_bucket missing stdin pipe")?;
        let stdout_raw = child
            .0
            .stdout
            .take()
            .ok_or("local_bucket missing stdout pipe")?;
        let mut stdout = BufReader::new(stdout_raw);

        writeln!(stdin, "bucket {}", profile.bucket_name)?;
        writeln!(stdin, "region {}", profile.aws_region)?;
        writeln!(stdin, "port {requested}")?;
        writeln!(stdin, "fsync {}", if profile.fsync { 1 } else { 0 })?;
        writeln!(stdin, "recover_days {}", profile.recover_days)?;
        for (name, value) in profile.bucket_limits() {
            if let Some(value) = value {
                writeln!(stdin, "{name} {value}")?;
            }
        }
        for role in creds.all() {
            writeln!(
                stdin,
                "principal {} {}",
                role.access_key_id, role.secret_access_key
            )?;
            for g in &role.grants {
                let prefix = if g.prefix.is_empty() {
                    "*"
                } else {
                    g.prefix.as_str()
                };
                let bit = |b: bool| if b { '1' } else { '0' };
                writeln!(
                    stdin,
                    "grant {} {} {}{}{}{}{}",
                    g.bucket,
                    prefix,
                    bit(g.read),
                    bit(g.write),
                    bit(g.delete),
                    bit(g.delete_version),
                    bit(g.inspect)
                )?;
            }
        }
        writeln!(stdin, "START")?;
        stdin.flush()?;

        let mut line = String::new();
        if stdout.read_line(&mut line)? == 0 {
            return Err("local_bucket closed its control pipe before READY".into());
        }
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("READY ") else {
            if trimmed.contains("NewStore(") {
                return Err(format!(
                    "local_bucket startup failed for {}: {trimmed}; run `hirsel dev --fresh` or choose a new `--store` directory",
                    bucket_dir.display()
                )
                .into());
            }
            return Err(format!(
                "local_bucket startup failed for {}: {trimmed}",
                bucket_dir.display()
            )
            .into());
        };
        let Some((port_s, ep)) = rest.split_once(' ') else {
            return Err(format!("malformed READY line from local_bucket: {trimmed}").into());
        };
        let port: u16 = port_s.parse()?;
        let endpoint = format!("http://127.0.0.1:{port}");
        if port == 0 || (requested != 0 && requested != port) || ep != endpoint {
            return Err(format!("unexpected local_bucket endpoint in {trimmed}").into());
        }
        if persisted.is_none() {
            write_json_durable(&port_path, &port, 0o600)?;
        }
        Ok(Self {
            child,
            stdin,
            stdout,
            port,
            endpoint,
        })
    }

    /// Revoke all in-memory grants when the control pipe cannot confirm revocation.
    pub(crate) fn fence_grants(&mut self) {
        self.child.stop();
    }

    pub(crate) fn stdout_fd(&self) -> RawFd {
        self.stdout.get_ref().as_raw_fd()
    }

    pub(crate) fn command(&mut self, line: &str) -> Result<String, Error> {
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()?;
        let mut reply = String::new();
        let n = self.stdout.read_line(&mut reply)?;
        if n == 0 {
            return Err("local_bucket closed control pipe unexpectedly".into());
        }
        let trimmed = reply.trim().to_owned();
        if let Some(err) = trimmed.strip_prefix("ERR ") {
            return Err(err.to_owned().into());
        }
        Ok(trimmed)
    }

    pub fn shutdown(mut self) -> Result<(), Error> {
        let _ = writeln!(self.stdin, "SHUTDOWN");
        let _ = self.stdin.flush();
        let mut reply = String::new();
        let _ = self.stdout.read_line(&mut reply);
        drop(self.stdin);
        let status = self.child.0.wait()?;
        if !status.success() {
            return Err(format!("local_bucket exited with {status}").into());
        }
        Ok(())
    }
}

/// Wire RPC over `STATE/fleet-dev.sock`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum DaemonRpc {
    Ping,
    Status,
    Stop,
    Reset,
    Snapshot { name: String },
    Fork { from: String, to: String },
    UseBranch { name: String },
    Rewind { name: String },
    DeleteSnapshot { name: String },
    LedgerCount,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum DaemonReply {
    Pong,
    Status(ClusterStatus),
    Ok { message: String },
    LedgerCount { count: u64 },
    Error { message: String },
}

pub(crate) fn send_rpc(endpoint: &str, rpc: &DaemonRpc) -> Result<DaemonReply, Error> {
    let mut stream = UnixStream::connect(endpoint)?;
    stream.set_read_timeout(Some(RPC_TIMEOUT))?;
    stream.set_write_timeout(Some(RPC_TIMEOUT))?;
    let mut payload = serde_json::to_vec(rpc)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let n = reader.read_line(&mut line)?;
    if n == 0 {
        return Err("daemon closed connection without replying".into());
    }
    let reply: DaemonReply = serde_json::from_str(line.trim())?;
    Ok(reply)
}

pub(crate) fn probe_daemon(endpoint: &str) -> bool {
    matches!(send_rpc(endpoint, &DaemonRpc::Ping), Ok(DaemonReply::Pong))
}

fn daemon_lock(state: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(state.join("fleet-dev.lock"))?;
    file.try_lock().map_err(|_| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "another fleet dev daemon holds this state directory",
        )
    })?;
    Ok(file)
}

/// Remove the managed directories/files under `STATE` ONLY after verifying no live owner exists.
fn clean_state_contents(state: &Path) -> io::Result<()> {
    for dir in ["bucket", "nodes", "control", "restore"] {
        let p = state.join(dir);
        match fs::remove_dir_all(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    for file in [
        "profile.json",
        "credentials.json",
        CONTROL_SOCKET,
        runtime_stamp::STAMP_FILE,
    ] {
        let p = state.join(file);
        match fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Safe `fleet dev reset` (VERIFIED-PROSPECT-SYNTHESIS §4 item 5 & 7, 9424 §11.8):
/// - Checks `STATE/runtime.json` via PID-reuse-safe `live_owner`.
/// - If a live daemon owns `STATE`, sends `DaemonRpc::Reset` over `stamp.endpoint` so the
///   daemon closes `local_bucket` and releases all handles before any deletion, then waits
///   boundedly for exit.
/// - Only after confirming `live_owner(state) == None` and acquiring `fleet-dev.lock`,
///   cleans the state tree (never blind `rm -rf`).
pub(crate) fn reset_state(state: &Path, drain_wait: Duration) -> Result<(), Error> {
    if !state.exists() {
        return Ok(());
    }
    if let Some(stamp) = live_owner(state)? {
        match send_rpc(&stamp.endpoint, &DaemonRpc::Reset) {
            Ok(DaemonReply::Ok { .. }) => {
                if !wait_for_owner_exit(&stamp, drain_wait)? {
                    return Err(format!(
                        "fleet dev daemon pid {} did not exit within {}ms during reset",
                        stamp.pid,
                        drain_wait.as_millis()
                    )
                    .into());
                }
            }
            Ok(DaemonReply::Error { message }) => {
                return Err(format!("daemon refused reset: {message}").into());
            }
            Ok(_) => {
                return Err("unexpected daemon reply to reset".into());
            }
            Err(e) => {
                return Err(format!(
                    "cannot reset {}: live owner pid {} is unreachable at {} ({e}); stop it first",
                    state.display(),
                    stamp.pid,
                    stamp.endpoint
                )
                .into());
            }
        }
    }
    if let Some(still_live) = live_owner(state)? {
        return Err(format!(
            "refusing to reset {}: pid {} is still live",
            state.display(),
            still_live.pid
        )
        .into());
    }
    let _lock = daemon_lock(state)?;
    clean_state_contents(state)?;
    Ok(())
}

/// Running unprivileged multi-node local Fleet dev daemon.
pub(crate) struct FleetDevDaemon {
    state: PathBuf,
    control_socket: PathBuf,
    listener: UnixListener,
    bucket: LocalBucketProcess,
    profile: LocalFleetProfile,
    nodes: Vec<NodeConfig>,
    _node_stamps: Vec<RuntimeStampGuard>,
    _root_stamp: RuntimeStampGuard,
    _lock: File,
}

pub(crate) enum DaemonStart {
    Reused(ClusterStatus),
    Started(FleetDevDaemon),
}

impl FleetDevDaemon {
    /// Start a fresh multi-node local Fleet dev cluster or reuse a live responding owner
    /// via Rivet-style `runtime.json` `start_or_reuse`.
    pub(crate) fn start_or_reuse(
        state: &Path,
        profile: LocalFleetProfile,
        local_bucket_bin: &Path,
        drain_wait: Duration,
    ) -> Result<DaemonStart, Error> {
        fs::create_dir_all(state)?;
        let canonical = state.canonicalize()?;
        let sock_path = canonical.join(CONTROL_SOCKET);

        let root_stamp = match runtime_stamp::start_or_reuse(
            &canonical,
            &sock_path,
            drain_wait,
            probe_daemon,
        )? {
            StartOrReuse::Reused(stamp) => {
                let status = match send_rpc(&stamp.endpoint, &DaemonRpc::Status)? {
                    DaemonReply::Status(mut st) => {
                        st.reused = true;
                        st
                    }
                    DaemonReply::Error { message } => return Err(message.into()),
                    _ => return Err("unexpected reply to status from live daemon".into()),
                };
                return Ok(DaemonStart::Reused(status));
            }
            StartOrReuse::Started(guard) => guard,
        };

        let lock = daemon_lock(&canonical)?;
        let (bucket, creds) = LocalBucketProcess::start(&canonical, &profile, local_bucket_bin)?;
        let nodes = prepare_node_layout(&canonical, &profile, &creds, &bucket.endpoint)?;

        let mut node_stamps = Vec::with_capacity(nodes.len());
        for node in &nodes {
            let guard = runtime_stamp::acquire(Path::new(&node.state_dir), &sock_path)?;
            node_stamps.push(guard);
        }

        if sock_path.exists() {
            let _ = fs::remove_file(&sock_path);
        }
        let listener = UnixListener::bind(&sock_path)?;

        Ok(DaemonStart::Started(Self {
            state: canonical,
            control_socket: sock_path,
            listener,
            bucket,
            profile,
            nodes,
            _node_stamps: node_stamps,
            _root_stamp: root_stamp,
            _lock: lock,
        }))
    }

    pub fn status(&self) -> ClusterStatus {
        ClusterStatus {
            running: true,
            reused: false,
            pid: std::process::id(),
            canonical_root: self.state.display().to_string(),
            control_socket: self.control_socket.display().to_string(),
            bucket_endpoint: self.bucket.endpoint.clone(),
            bucket_port: self.bucket.port,
            bucket_name: self.profile.bucket_name.clone(),
            aws_region: self.profile.aws_region.clone(),
            fsync: self.profile.fsync,
            objects_cache_bytes: self.profile.objects_cache_bytes,
            nodes: self.nodes.clone(),
            roles: vec![
                "control".to_owned(),
                "worker".to_owned(),
                "restore".to_owned(),
            ],
        }
    }

    /// Serve control RPCs until `Stop` or `Reset` is received, then cleanly shut down
    /// `local_bucket` and remove the control socket and stamps.
    pub fn serve(mut self) -> Result<(), Error> {
        let mut should_reset = false;
        loop {
            let (mut stream, _) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(_) => continue,
            };
            let _ = stream.set_read_timeout(Some(RPC_TIMEOUT));
            let _ = stream.set_write_timeout(Some(RPC_TIMEOUT));
            let mut line = String::new();
            let read_res = BufReader::new(&stream).read_line(&mut line);
            if read_res.is_err() || line.trim().is_empty() {
                continue;
            }
            let rpc: DaemonRpc = match serde_json::from_str(line.trim()) {
                Ok(r) => r,
                Err(e) => {
                    let _ = write_reply(
                        &mut stream,
                        &DaemonReply::Error {
                            message: format!("invalid rpc: {e}"),
                        },
                    );
                    continue;
                }
            };
            let (reply, exit_loop) = self.dispatch_rpc(rpc, &mut should_reset);
            let _ = write_reply(&mut stream, &reply);
            if exit_loop {
                break;
            }
        }
        let Self {
            state,
            control_socket,
            listener,
            bucket,
            _node_stamps,
            _root_stamp,
            _lock,
            ..
        } = self;
        drop(listener);
        let shutdown_res = bucket.shutdown();
        let _ = fs::remove_file(&control_socket);
        drop(_node_stamps);
        drop(_root_stamp);
        if should_reset {
            clean_state_contents(&state)?;
        }
        drop(_lock);
        shutdown_res
    }

    fn dispatch_rpc(&mut self, rpc: DaemonRpc, should_reset: &mut bool) -> (DaemonReply, bool) {
        match rpc {
            DaemonRpc::Ping => (DaemonReply::Pong, false),
            DaemonRpc::Status => (DaemonReply::Status(self.status()), false),
            DaemonRpc::Stop => (
                DaemonReply::Ok {
                    message: "stopping".to_owned(),
                },
                true,
            ),
            DaemonRpc::Reset => {
                *should_reset = true;
                (
                    DaemonReply::Ok {
                        message: "resetting".to_owned(),
                    },
                    true,
                )
            }
            DaemonRpc::Snapshot { name } => self.forward_bucket_cmd(
                &format!("SNAPSHOT {name}"),
                &format!("snapshot {name} created"),
            ),
            DaemonRpc::Fork { from, to } => self.forward_bucket_cmd(
                &format!("FORK {from} {to}"),
                &format!("forked {from} -> {to}"),
            ),
            DaemonRpc::UseBranch { name } => {
                self.forward_bucket_cmd(&format!("USE {name}"), &format!("active branch {name}"))
            }
            DaemonRpc::Rewind { name } => {
                self.forward_bucket_cmd(&format!("REWIND {name}"), &format!("rewound to {name}"))
            }
            DaemonRpc::DeleteSnapshot { name } => self.forward_bucket_cmd(
                &format!("DELETE_SNAPSHOT {name}"),
                &format!("deleted snapshot {name}"),
            ),
            DaemonRpc::LedgerCount => match self.bucket.command("LEDGER_COUNT") {
                Ok(raw) => {
                    let count = raw
                        .strip_prefix("OK ")
                        .and_then(|n| n.parse::<u64>().ok())
                        .unwrap_or(0);
                    (DaemonReply::LedgerCount { count }, false)
                }
                Err(e) => (
                    DaemonReply::Error {
                        message: e.to_string(),
                    },
                    false,
                ),
            },
        }
    }

    fn forward_bucket_cmd(&mut self, cmd: &str, ok_msg: &str) -> (DaemonReply, bool) {
        match self.bucket.command(cmd) {
            Ok(_) => (
                DaemonReply::Ok {
                    message: ok_msg.to_owned(),
                },
                false,
            ),
            Err(e) => (
                DaemonReply::Error {
                    message: e.to_string(),
                },
                false,
            ),
        }
    }
}

pub(super) fn write_reply(stream: &mut UnixStream, reply: &DaemonReply) -> io::Result<()> {
    let mut payload = serde_json::to_vec(reply)?;
    payload.push(b'\n');
    stream.write_all(&payload)?;
    stream.flush()
}
