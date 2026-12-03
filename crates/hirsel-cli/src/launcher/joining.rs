//! Publish the joining host's link key and the controller's signed catalog request together.
use super::session::Wire;
use crate::operator::{self, Answer, Ask};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

type Error = Box<dyn std::error::Error>;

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

fn redeem(helper: &Path, state: &Path, arguments: &[&str], token: &str) -> Result<Vec<u8>, Error> {
    let mut command = Command::new(helper);
    command
        .current_dir(state)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    hirsel_launch::services(helper)?.designate(&mut command)?;
    let mut child = command.spawn()?;
    let sent = child.stdin.take().unwrap().write_all(token.as_bytes());
    let reply = child.wait_with_output()?;
    if !reply.status.success() {
        return Err(format!("Fleet join helper exited {}", reply.status).into());
    }
    sent?;
    Ok(reply.stdout)
}

// The controller binds the node to the public attestation key of this exact
// Catalog. Run the normal Catalog in the private staging directory so failed
// redemptions leave neither a system service nor a published Catalog behind.
fn redeem_staged(
    helper: &Path,
    host: &Path,
    arguments: &[&str],
    token: &str,
) -> Result<Vec<u8>, Error> {
    let scratch = tempfile::tempdir_in(host.parent().ok_or("missing staging directory")?)?;
    let mut launcher = Command::new(hirsel_host_tools::compiler_executable()?)
        .args(["dev", "launcher", "--state"])
        .arg(host)
        .arg("--control")
        .arg(host.join("launcher.sock"))
        .arg("--operator-listen")
        .arg(host.join("operator.sock"))
        .env("TMPDIR", scratch.path())
        .stdin(Stdio::null())
        .spawn()?;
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
    result
}

pub(super) fn install(state: &Path, token: &str) -> Result<(), Error> {
    if !token.starts_with("hj1_") {
        return Err("invalid Fleet join token".into());
    }
    let invitation: [u8; 32] = Sha256::digest(token.as_bytes()).into();
    if state.try_exists()? {
        let known = Enrollment::read(state)
            .map_err(|_| "existing host state has no joined Fleet identity")?;
        if known.invitation != invitation {
            return Err("this host is already enrolled using a different invitation".into());
        }
        return Ok(());
    }

    let parent = state
        .parent()
        .ok_or("host state needs a parent directory")?;
    let config = Path::new(super::up::KEY_CONFIG);
    let pending = config.join("pending-host");
    if config.try_exists()? {
        // Only a directory published by this root installer can finish a join.
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(config)?;
        if !meta.is_dir()
            || meta.uid() != 0
            || meta.mode() & 0o077 != 0
            || Enrollment::read(&pending)?.invitation != invitation
        {
            return Err("a different host sealing directory already exists".into());
        }
        publish(&pending, state)?;
        File::open(config)?.sync_all()?;
        File::open(parent)?.sync_all()?;
        return Ok(());
    }
    let stage = tempfile::Builder::new()
        .prefix(".hirsel-join-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    let host = stage.path().join("pending-host");
    fs::create_dir(&host)?;
    fs::set_permissions(&host, fs::Permissions::from_mode(0o700))?;
    let fleet = host.join("fleet");
    fs::create_dir(&fleet)?;
    fs::set_permissions(&fleet, fs::Permissions::from_mode(0o700))?;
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
    let root = hirsel_core_net::host_envelope::fresh();
    let recipient = hirsel_core_ids::hex::encode(&crate::sealed_store::public(&root[..])?);
    let response = redeem_staged(&helper, &host, &[&listen.to_string(), &recipient], token)?;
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
    {
        let (recovery, envelope) = delivery
            .split_at_checked(32)
            .ok_or("missing Fleet worker credential")?;
        let vault = crate::sealed_store::Vault::staging(&host, stage.path());
        vault.init_root(recovery.try_into()?, &root[..])?;
        vault.install(crate::sealed_store::FLEET_WORKER, envelope, false)?;
    }
    let receipt = Enrollment {
        invitation,
        listen,
        bucket: true,
        request: request.to_vec(),
    };
    let mut file = File::create_new(fleet.join("enrollment"))?;
    serde_json::to_writer(&mut file, &receipt)?;
    file.sync_all()?;
    File::open(&fleet)?.sync_all()?;
    File::open(stage.path())?.sync_all()?;
    File::open(&host)?.sync_all()?;
    publish(stage.path(), config)?;
    File::open(parent)?.sync_all()?;
    publish(&pending, state)?;
    File::open(config)?.sync_all()?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

fn publish(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}
