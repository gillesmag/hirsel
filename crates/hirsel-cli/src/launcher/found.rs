//! First start publishes a complete identity before opening the controller Store.
use crate::operator_cli::installed;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;

use super::{
    above_launch_slots,
    ready::{Readiness, Watch},
    spawn, wait_pid,
};

type Error = Box<dyn std::error::Error>;

fn identity(state: &Path) -> Result<(), Error> {
    let path = state.join("identity");
    let keys = ["key.der", "cert.der", "assign.der", "assign.pub"];
    if path.try_exists()? {
        if keys.iter().all(|k| path.join(k).is_file()) {
            return Ok(());
        }
        return Err("incomplete Fleet identity; restore the host identity from backup".into());
    }
    if state.join("store").try_exists()? {
        return Err(
            "existing controller Store has no identity; restore its identity from backup".into(),
        );
    }
    let tmp = tempfile::Builder::new()
        .prefix(".identity-")
        .tempdir_in(state)?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    let run = |args: &[&str]| -> Result<(), Error> {
        let output = Command::new("/usr/bin/openssl")
            .args(args)
            .current_dir(tmp.path())
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "cannot generate the Fleet identity: {}",
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        Ok(())
    };
    run(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-noenc",
        "-keyout",
        "key.pem",
        "-outform",
        "DER",
        "-out",
        "cert.der",
        "-days",
        "3650",
        "-subj",
        "/CN=hirsel",
    ])?;
    run(&[
        "pkcs8", "-topk8", "-nocrypt", "-in", "key.pem", "-outform", "DER", "-out", "key.der",
    ])?;
    fs::remove_file(tmp.path().join("key.pem"))?;
    let document = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "generating Fleet assignment key failed")?;
    let pair =
        Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|_| "cannot load new Fleet key")?;
    fs::write(tmp.path().join("assign.der"), document.as_ref())?;
    fs::write(tmp.path().join("assign.pub"), pair.public_key().as_ref())?;
    for key in keys {
        let file = File::open(tmp.path().join(key))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.sync_all()?;
    }
    File::open(tmp.path())?.sync_all()?;
    fs::rename(tmp.path(), path)?;
    File::open(state)?.sync_all()?;
    Ok(())
}

pub(super) struct Controller {
    pub(super) watch: Watch,
    process: spawn::Spawned,
}
impl Controller {
    pub(super) fn start(poll: &Readiness, state: &Path, listen: &str) -> Result<Self, Error> {
        identity(state)?;
        super::private_dir(state.join("store"))?;
        let socket = state.join("fleet.sock");
        if let Err(e) = UnixStream::connect(&socket) {
            if e.kind() == io::ErrorKind::ConnectionRefused {
                fs::remove_file(socket)?;
            } else if e.kind() != io::ErrorKind::NotFound {
                return Err(e.into());
            }
        } else {
            return Err("another controller already owns fleet.sock".into());
        }
        let helper = installed("fleet_control")?;
        let mut cmd = Command::new(&helper);
        cmd.args(["1", listen]);
        let services = hirsel_launch::services(&helper)?;
        services.designate(&mut cmd)?;
        spawn::clear_activation(&mut cmd);
        let null = File::open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, 0),
            (above_launch_slots(1)?, 1),
            (above_launch_slots(2)?, 2),
        ];
        if services.resolver.needed() {
            let channel = services.resolver.start(&mut cmd, None)?;
            slots.push((
                above_launch_slots(channel.as_raw_fd())?,
                hirsel_core_net::resolver::SLOT,
            ));
        }
        let process = spawn::start(&cmd, state, slots, None, false)?;
        let watch = poll.watch_exit(&process).inspect_err(|_| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        })?;
        Ok(Self { watch, process })
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.process.signal(libc::SIGKILL);
        let _ = wait_pid(self.process.pid());
    }
}
