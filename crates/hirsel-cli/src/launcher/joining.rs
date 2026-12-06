//! Join this host to a Fleet. Before the first dial, the host's link identity, sealed
//! sealing root and listen address are durable under `KEY_CONFIG`, so every attempt with
//! the same token presents one binding and the controller answers a retry with the same
//! receipt.
use super::session::Wire;
use crate::operator::{self, Answer, Ask};
use hirsel_host_tools::{durable_publish_new, sync_dir};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type Error = Box<dyn std::error::Error>;

// Below `KEY_CONFIG`: the pre-dial record, the host state the join fills in, and the
// staged Catalog's scratch directory. Only `pending-host` becomes the host's state.
const JOIN: &str = "join";
const PENDING: &str = "pending-host";
const SCRATCH: &str = "join-tmp";

/// The controller's verdict did not arrive. The same command presents the same binding,
/// which reads back whatever the controller committed.
#[derive(Debug)]
pub(crate) struct OutcomeUnknown;

impl std::fmt::Display for OutcomeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Fleet enrollment outcome unknown; repeat the same command")
    }
}

impl std::error::Error for OutcomeUnknown {}

/// The controller refused this invitation (spent on another binding, expired or invalid).
#[derive(Debug)]
struct Denied;

impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the Fleet controller refused this invitation")
    }
}

impl std::error::Error for Denied {}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Enrollment {
    invitation: [u8; 32],
    pub(super) listen: SocketAddr,
    pub(super) bucket: bool,
    request: Vec<u8>,
}

impl Enrollment {
    pub(super) fn read(state: &Path) -> Result<Self, Error> {
        Ok(serde_json::from_reader(File::open(
            state.join("fleet/enrollment"),
        )?)?)
    }

    pub(super) fn apply(&self, conn: &mut operator::Connection) -> Result<(), Error> {
        let request = Ask::decode(&self.request)?;
        let Ask::Enroll(id, ref seed, _, _) = request else {
            return Err("invalid stored Fleet enrollment".into());
        };
        conn.send(&request)?;
        match conn.recv()? {
            Some(Answer::Node(node))
                if node.enrolled == Some(id)
                    && node.seed.as_ref().is_some_and(|pinned| {
                        pinned.controller == seed.controller
                            && pinned.fleet_key == seed.fleet_key
                            && (pinned.bucket == seed.bucket || seed.bucket.is_none())
                    }) =>
            {
                Ok(())
            }
            _ => Err("host catalog refused the Fleet enrollment".into()),
        }
    }
}

/// Everything besides the token that a retry needs to present the first attempt's
/// binding. It stays in the root-only `KEY_CONFIG` and is deleted before the host state
/// is published. The sealing root is sealed to the host key there, like the sealed
/// store's own copy, so it never reaches the disk in the clear.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    invitation: [u8; 32],
    listen: SocketAddr,
    root: crate::sealed_store::SealedRoot,
}

impl Join {
    fn read(config: &Path) -> Result<Self, Error> {
        Ok(serde_json::from_reader(File::open(config.join(JOIN))?)?)
    }
}

// The helper exits 1 only for a controller verdict that refuses the invitation, and 75
// when no verdict arrived. Any other exit is a known failure that leaves the pending
// state for the same command to retry.
fn redeem(helper: &Path, state: &Path, arguments: &[&str], token: &str) -> Result<Vec<u8>, Error> {
    let mut command = crate::child_env::command(helper, crate::child_env::Kind::Helper);
    command
        .current_dir(state)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    hirsel_launch::services(helper)?.designate(&mut command)?;
    // A killed installer must not leave the helper holding the listen port.
    crate::host::kill_with_parent(&mut command);
    let mut child = command.spawn()?;
    let sent = child.stdin.take().unwrap().write_all(token.as_bytes());
    let reply = child.wait_with_output()?;
    match reply.status.code() {
        Some(0) => (),
        Some(1) => return Err(Denied.into()),
        Some(75) => return Err(OutcomeUnknown.into()),
        _ => return Err(format!("Fleet join helper exited {}", reply.status).into()),
    }
    sent?;
    Ok(reply.stdout)
}

// The controller binds the node to the public attestation key of this exact Catalog,
// whose seed lives in the pending host's Store, so every attempt attests the same key.
fn redeem_staged(
    helper: &Path,
    config: &Path,
    host: &Path,
    arguments: &[&str],
    token: &str,
) -> Result<Vec<u8>, Error> {
    let scratch = config.join(SCRATCH);
    clear(&scratch)?;
    super::private_dir(scratch.clone())?;
    // A socket left by an earlier attempt must not pass for this launcher's readiness.
    for socket in ["launcher.sock", "operator.sock"] {
        remove_file(&host.join(socket))?;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "a staged join's launcher is the toolchain itself, run in the operator's session with its own scratch"
    )]
    let mut command = Command::new(hirsel_host_tools::compiler_executable()?);
    command
        .args(["dev", "launcher", "--state"])
        .arg(host)
        .arg("--control")
        .arg(host.join("launcher.sock"))
        .arg("--operator-listen")
        .arg(host.join("operator.sock"))
        .env("TMPDIR", &scratch)
        .stdin(Stdio::null());
    crate::host::kill_with_parent(&mut command);
    let mut launcher = command.spawn()?;
    let result = (|| {
        loop {
            if let Some(status) = launcher.try_wait()? {
                return Err(format!("staged Catalog exited {status}").into());
            }
            if host.join("operator.sock").try_exists()? {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        redeem(helper, host, arguments, token)
    })();
    if launcher.try_wait()?.is_none() {
        launcher.kill()?;
    }
    launcher.wait()?;
    for socket in ["launcher.sock", "operator.sock"] {
        remove_file(&host.join(socket))?;
    }
    clear(&scratch)?;
    result
}

pub(super) fn install(state: &Path, token: &str) -> Result<(), Error> {
    if !token.starts_with("hj1_") {
        return Err("invalid Fleet join token".into());
    }
    let config = Path::new(super::up::KEY_CONFIG);
    // `KEY_CONFIG` and its siblings have fixed names whatever `--units` names, so one
    // fixed lock beside them serialises every join on this host.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(sibling(config, "lock")?)?;
    lock.lock()?;
    // A refusal killed while it removed the pending state left only this name.
    retire(&sibling(config, "trash")?)?;
    let invitation: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    if state.try_exists()? {
        let known = Enrollment::read(state)
            .map_err(|_| "existing host state has no joined Fleet identity")?;
        if known.invitation != invitation {
            return Err("this host is already enrolled using a different invitation".into());
        }
        return Ok(());
    }
    if !config.try_exists()? {
        prepare(config, token, invitation)?;
    }
    resume(config, state, token, invitation)
}

// `.NAME.SUFFIX` beside `KEY_CONFIG`, on the same file system so a rename moves it whole.
fn sibling(config: &Path, suffix: &str) -> Result<PathBuf, Error> {
    let name = config
        .file_name()
        .ok_or("missing host sealing directory name")?;
    let mut sibling = std::ffi::OsString::from(".");
    sibling.push(name);
    sibling.push(".");
    sibling.push(suffix);
    Ok(config.with_file_name(sibling))
}

// Step 0: make the binding durable before anything is presented to the controller.
// A refusal here (an invalid token, or one without a Bucket) publishes nothing.
fn prepare(config: &Path, token: &str, invitation: [u8; 32]) -> Result<(), Error> {
    let stage = sibling(config, "join")?;
    clear(&stage)?;
    let built = (|| -> Result<(), Error> {
        super::private_dir(stage.clone())?;
        let host = super::private_dir(stage.join(PENDING))?;
        let fleet = super::private_dir(host.join("fleet"))?;
        super::found::link_identity(&fleet)?;
        let helper = crate::operator_cli::installed("fleet_redeem")?;
        let ip = redeem(&helper, &host, &["up-controller-ip"], token)?;
        let peer: IpAddr = std::str::from_utf8(&ip)?.parse()?;
        let route = UdpSocket::bind(if peer.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        route.connect(SocketAddr::new(peer, 7443))?;
        let listen = SocketAddr::new(route.local_addr()?.ip(), 7443);
        drop(route);
        // The host key is created in the stage and published with it.
        let join = Join {
            invitation,
            listen,
            root: crate::sealed_store::SealedRoot::seal(
                &hirsel_core_net::host_envelope::fresh()[..],
                &stage,
            )?,
        };
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(stage.join(JOIN))?;
        serde_json::to_writer(&mut file, &join)?;
        Ok(durable_publish_new(&stage, config)?)
    })();
    if built.is_err() {
        clear(&stage)?;
    }
    built
}

// Every attempt after step 0. Each step is either complete on disk or redone from the
// durable record, so a kill or an error anywhere is repaired by the same command.
fn resume(config: &Path, state: &Path, token: &str, invitation: [u8; 32]) -> Result<(), Error> {
    // Only a directory published by this root installer can finish a join.
    let meta = fs::symlink_metadata(config)?;
    if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o077 != 0 {
        return Err("a different host sealing directory already exists".into());
    }
    let pending = config.join(PENDING);
    if let Ok(done) = Enrollment::read(&pending) {
        if done.invitation != invitation {
            return Err("a different host sealing directory already exists".into());
        }
        return finish(config, &pending, state);
    }
    let join = Join::read(config)
        .ok()
        .filter(|join| join.invitation == invitation)
        .ok_or("a different host sealing directory already exists")?;
    let root = join.root.open(config)?;
    let recipient = hirsel_core_ids::hex::encode(&crate::sealed_store::public(&root)?);
    let helper = crate::operator_cli::installed("fleet_redeem")?;
    let listen = join.listen.to_string();
    let response = match redeem_staged(&helper, config, &pending, &[&listen, &recipient], token) {
        Err(error) if error.is::<Denied>() => {
            // No binding of this host was admitted, so nothing here can ever finish. One
            // rename retires all of it; a kill after that leaves only the trash, which the
            // next attempt sweeps.
            let trash = sibling(config, "trash")?;
            #[expect(
                clippy::disallowed_methods,
                reason = "retires a name before deleting it; publishes nothing a reader trusts after a crash"
            )]
            fs::rename(config, &trash)?;
            sync_dir(parent(config)?)?;
            retire(&trash)?;
            return Err(error);
        }
        response => response?,
    };
    let (size, payload) = response.split_at_checked(4).ok_or("truncated enrollment")?;
    let size = u32::from_le_bytes(size.try_into()?) as usize;
    let (request, delivery) = payload
        .split_at_checked(size)
        .ok_or("truncated enrollment")?;
    let Ask::Enroll(_, seed, _, _) = Ask::decode(request)? else {
        return Err("invalid Fleet enrollment response".into());
    };
    if seed.bucket.is_none() {
        return Err("joined Fleet has no Bucket".into());
    }
    let (recovery, envelope) = delivery
        .split_at_checked(32)
        .ok_or("missing Fleet worker credential")?;
    // The sealed store is a function of the root and the receipt, so a partial one from
    // an earlier attempt is rebuilt rather than trusted.
    clear(&pending.join("sealed"))?;
    let vault = crate::sealed_store::Vault::staging(&pending, config);
    vault.init_root(recovery.try_into()?, &root)?;
    vault.install(crate::sealed_store::FLEET_WORKER, envelope, false)?;
    let receipt = Enrollment {
        invitation,
        listen: join.listen,
        bucket: true,
        request: request.to_vec(),
    };
    let staged = pending.join("fleet/enrollment.staged");
    remove_file(&staged)?;
    let mut file = File::create_new(&staged)?;
    serde_json::to_writer(&mut file, &receipt)?;
    drop(file);
    durable_publish_new(&staged, &pending.join("fleet/enrollment"))?;
    finish(config, &pending, state)
}

// The receipt is durable, so the pending record is no longer needed, and it must not
// follow the host state to the service user.
fn finish(config: &Path, pending: &Path, state: &Path) -> Result<(), Error> {
    remove_file(&config.join(JOIN))?;
    sync_dir(config)?;
    // Syncs both `parent` (the new name) and `config` (the old one).
    Ok(durable_publish_new(pending, state)?)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("host sealing directory needs a parent"))
}

// Delete a retired tree and sync its parent, so a power loss cannot bring back the host
// key and sealed root it held.
fn retire(trash: &Path) -> io::Result<()> {
    if trash.symlink_metadata().is_ok() {
        clear(trash)?;
        sync_dir(parent(trash)?)?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn clear(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
