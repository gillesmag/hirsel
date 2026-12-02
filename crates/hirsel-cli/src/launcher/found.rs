//! First start publishes a complete identity before opening the controller Store.
use crate::operator_cli::installed;
use hirsel_core_net::p256_key::{self, HostSigner};
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use super::{
    above_launch_slots,
    ready::{Readiness, ReadyEvent, WRITE, Watch},
    secret_rights::SecretDelivery,
    spawn, wait_pid,
};

#[cfg(test)]
mod laws;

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
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(state)?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    let start = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    const CERT_SECONDS: u64 = 3650 * 24 * 60 * 60;
    let end = start
        .checked_add(CERT_SECONDS)
        .ok_or("Fleet certificate validity overflow")?;
    let p256 = p256_key::generate_host(&mut [0; p256_key::PUBLIC_LEN])
        .map_err(|error| format!("generating Fleet P-256 key failed: {error:?}"))?;
    let tls_key = HostSigner::load(&p256[..])
        .map_err(|error| format!("loading new Fleet P-256 key failed: {error:?}"))?;
    let cert = tls_key
        .self_signed_certificate("hirsel", start, end)
        .map_err(|error| format!("issuing Fleet certificate failed: {error:?}"))?;
    let document = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "generating Fleet assignment key failed")?;
    let pair =
        Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|_| "cannot load new Fleet key")?;
    let data = [
        &p256[..],
        cert.as_slice(),
        document.as_ref(),
        pair.public_key().as_ref(),
    ];
    for (name, bytes) in keys.into_iter().zip(data) {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(tmp.path().join(name))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    File::open(tmp.path())?.sync_all()?;
    fs::rename(tmp.path(), path)?;
    File::open(state)?.sync_all()?;
    Ok(())
}

pub(crate) fn prepare_sockets(state: &Path) -> io::Result<()> {
    for name in ["fleet.sock", "placement.sock"] {
        let path = state.join(name);
        match UnixStream::connect(&path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another controller owns {}", path.display()),
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) struct Controller {
    watch: Watch,
    process: spawn::Spawned,
    dns_right: Option<SecretDelivery>,
}
impl Controller {
    pub(super) fn start(poll: &Readiness, state: &Path, listen: &str) -> Result<Self, Error> {
        identity(state)?;
        super::private_dir(state.join("store"))?;
        prepare_sockets(state)?;
        let helper = installed("fleet_control")?;
        let mut cmd = Command::new(&helper);
        cmd.arg(listen);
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
        let dns_right = crate::launch_settings::fleet_dns(state, &mut cmd)?
            .map(|right| {
                let delivery = SecretDelivery::prepare(
                    poll,
                    &mut cmd,
                    &mut slots,
                    hirsel_core_ids::launch::FIRST_INHERITED_FD,
                    &[right],
                )?;
                let mut delivery = delivery;
                if delivery.send()? {
                    return Ok::<_, io::Error>(None);
                }
                delivery.watch.set(WRITE)?;
                Ok(Some(delivery))
            })
            .transpose()?
            .flatten();
        let process = spawn::start(&cmd, state, slots, None, false)?;
        let watch = poll.watch_exit(&process).inspect_err(|_| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        })?;
        Ok(Self {
            watch,
            process,
            dns_right,
        })
    }

    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> io::Result<()> {
        if self.watch.fired(events) {
            return Err(io::Error::other(
                "Fleet controller exited; inspect its service log",
            ));
        }
        if let Some(delivery) = &mut self.dns_right
            && delivery.watch.fired(events)
            && delivery.send()?
        {
            self.dns_right = None;
        }
        Ok(())
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.process.signal(libc::SIGKILL);
        let _ = wait_pid(self.process.pid());
    }
}
