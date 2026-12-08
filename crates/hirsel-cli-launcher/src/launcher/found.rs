//! First start publishes a complete identity before opening the controller Store.
use crate::launcher::spawn::layout::Controller as ControllerSlot;
use crate::operator_cli::{control_bucket::Bootstrap, installed};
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
use hirsel_core_net::secret_rights::SecretRight;

#[cfg(test)]
mod laws;

type Error = Box<dyn std::error::Error>;

fn write_keys(dir: &Path, files: &[(&str, &[u8])]) -> io::Result<()> {
    for &(name, bytes) in files {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join(name))?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    Ok(())
}

pub(super) fn link_identity(dir: &Path) -> Result<(), Error> {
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
    write_keys(dir, &[("key.der", &p256[..]), ("cert.der", &cert)])?;
    Ok(())
}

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
    link_identity(tmp.path())?;
    let document = Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map_err(|_| "generating Fleet assignment key failed")?;
    let pair =
        Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|_| "cannot load new Fleet key")?;
    write_keys(
        tmp.path(),
        &[
            ("assign.der", document.as_ref()),
            ("assign.pub", pair.public_key().as_ref()),
        ],
    )?;
    hirsel_durable_publish::durable_publish(tmp.path(), &path)?;
    Ok(())
}

pub(crate) fn prepare_sockets(state: &Path) -> io::Result<()> {
    for name in ["fleet.sock", "placement.sock"] {
        let path = state.join(name);
        match crate::host::connect_socket(state, name) {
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

pub(crate) fn controller_lock(state: &Path) -> io::Result<File> {
    let guard = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(state.join("controller.lock"))?;
    guard
        .try_lock()
        .map_err(|_| io::Error::other("the controller bootstrap is in use"))?;
    Ok(guard)
}

pub(super) struct Controller {
    state: std::path::PathBuf,
    _bootstrap: File,
    watch: Watch,
    process: Option<spawn::Spawned>,
    dns_right: Option<SecretDelivery>,
    seal: super::control_session::Conn,
    vault: crate::sealed_store::Vault,
    clock: crate::host::fleet_clock::ClockBound,
    bucket: Option<Bootstrap>,
}
/// The controller `helper`'s command and the secret rights it carries (docs/spec/fleet.md
/// "Controller settings"): a helper's environment, which holds no setting. The arguments,
/// each in its place and empty when unset, are LISTEN, the DNS steering, the Fleet worker
/// recovery recipient, `fleet.place.host_max`, `fleet.place.batch`,
/// `fleet.control.head_clients`, `fleet.control.background`,
/// `fleet.control.cold_heads_per_s`, `fleet.horizon.time_reserve_ms`,
/// `fleet.place.host_retained_max`, for the restricted controller (`shared`) whether it
/// serves the founder and its control Store bootstrap, `fleet.bucket.recover_days`,
/// the score thresholds and the two `place.move` limits.
/// The Fleet bucket and every credential are rights.
pub(super) fn command(
    helper: &Path,
    state: &Path,
    listen: &str,
    shared: Option<(&Bootstrap, bool)>,
    local: Option<&super::loopback::Bucket>,
    resolver: &mut hirsel_launch::resolver::Ceiling,
) -> Result<(Command, Vec<SecretRight>), Error> {
    command_with_move_limits(
        helper,
        state,
        listen,
        shared,
        local,
        resolver,
        crate::operator_cli::fleet_settings::move_limits()?,
    )
}

fn command_with_move_limits(
    helper: &Path,
    state: &Path,
    listen: &str,
    shared: Option<(&Bootstrap, bool)>,
    local: Option<&super::loopback::Bucket>,
    resolver: &mut hirsel_launch::resolver::Ceiling,
    move_limits: [Option<u32>; 2],
) -> Result<(Command, Vec<SecretRight>), Error> {
    let mut cmd = crate::child_env::command(helper, crate::child_env::Kind::Helper);
    cmd.arg(listen);
    let mut rights = Vec::new();
    rights.extend(crate::launch_settings::fleet_dns(state, &mut cmd)?);
    cmd.arg(if state.join("sealed/host").try_exists()? {
        hirsel_core_ids::hex::encode(&crate::sealed_store::Vault::at(state).recovery_recipient()?)
    } else {
        String::new()
    });
    cmd.arg(crate::operator_cli::fleet_settings::place_host_max()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::place_batch()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::control_head_clients()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::control_background()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::control_cold_heads_per_s()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::horizon_time_reserve_ms()?.to_string());
    cmd.arg(crate::operator_cli::fleet_settings::place_host_retained_max()?.to_string());
    if let Some(local) = local {
        cmd.arg("single");
        rights.extend(local.control_rights(resolver)?);
    } else {
        let (shared, serves_founder) = shared.ok_or("missing external Fleet bucket")?;
        let (fields, worker, writer) = shared.configure(&mut cmd, state, serves_founder)?;
        rights.extend(super::seat::seat_records(
            fields.each_ref().map(String::as_str),
            crate::sealed_store::FLEET_WORKER,
            worker,
            resolver,
        )?);
        rights.push(writer);
    }
    cmd.arg(crate::operator_cli::fleet_settings::recover_days()?.to_string());
    let (prefer, max) = crate::operator_cli::fleet_settings::score_thresholds()?;
    cmd.arg(prefer.to_string()).arg(max.to_string());
    cmd.args(move_limits.map(|limit| limit.map_or_else(String::new, |n| n.to_string())));
    Ok((cmd, rights))
}

impl Controller {
    pub(super) fn start(
        poll: &Readiness,
        state: &Path,
        listen: &str,
        serves_founder: bool,
        local: Option<&super::loopback::Bucket>,
    ) -> Result<Self, Error> {
        let bootstrap = controller_lock(state)?;
        identity(state)?;
        prepare_sockets(state)?;
        let shared = if local.is_none() {
            Some(Bootstrap::start(state, serves_founder)?)
        } else {
            None
        };
        let helper = installed("fleet_control")?;
        let mut services = hirsel_launch::services(&helper)?;
        let (mut cmd, rights) = command(
            &helper,
            state,
            listen,
            shared.as_ref().map(|shared| (shared, serves_founder)),
            local,
            &mut services.resolver,
        )?;
        let vault = crate::sealed_store::Vault::at(state);
        services.designate(&mut cmd)?;
        // Only this controller inherits the worker sealer and clock observation channel.
        let (ours, theirs) = UnixStream::pair()?;
        let mut seal = super::control_session::Conn::new(poll, ours)?;
        seal.watch()?;
        let mut slots = vec![
            (
                above_launch_slots(theirs.as_raw_fd())?,
                ControllerSlot::Stdin,
            ),
            (
                above_launch_slots(theirs.as_raw_fd())?,
                ControllerSlot::Stdout,
            ),
            (above_launch_slots(2)?, ControllerSlot::Stderr),
        ];
        if services.resolver.needed() {
            let channel = services.resolver.start(&mut cmd, None)?;
            slots.push((
                above_launch_slots(channel.as_raw_fd())?,
                ControllerSlot::Resolver,
            ));
        }
        let dns_right = if rights.is_empty() {
            None
        } else {
            let mut delivery = SecretDelivery::prepare(
                poll,
                &mut cmd,
                &mut slots,
                ControllerSlot::Secrets,
                &rights,
            )?;
            if delivery.send()? {
                None
            } else {
                delivery.watch.set(WRITE)?;
                Some(delivery)
            }
        };
        let process = spawn::start(&cmd, state, slots, None, false)?;
        let watch = poll.watch_exit(&process).inspect_err(|_| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        })?;
        Ok(Self {
            state: state.to_owned(),
            _bootstrap: bootstrap,
            watch,
            process: Some(process),
            dns_right,
            seal,
            vault,
            clock: crate::host::fleet_clock::ClockBound::new(),
            bucket: shared,
        })
    }

    pub(super) fn turn(&mut self, _poll: &Readiness, events: &[ReadyEvent]) -> io::Result<()> {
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
        if self.seal.watch.fired(events) {
            self.seal.fill();
            if let Some(frame) = self.seal.frame() {
                // A synchronized UTC lower bound (9431 SPEC §4.2); empty when unsynchronized.
                let envelope = if frame == b"clock lower bound" {
                    self.clock
                        .read()
                        .map(|lower| {
                            let mut reply = b"UTC1".to_vec();
                            reply.extend_from_slice(&lower.to_le_bytes());
                            reply
                        })
                        .unwrap_or_default()
                } else if let Some(raw) = frame.strip_prefix(b"STOR")
                    && raw.len() == 16
                {
                    let hi = u64::from_le_bytes(raw[..8].try_into().unwrap());
                    let lo = u64::from_le_bytes(raw[8..].try_into().unwrap());
                    let bucket = self
                        .bucket
                        .as_mut()
                        .ok_or_else(|| io::Error::other("unexpected external control Store"))?;
                    bucket
                        .pin_store(&self.state, [hi, lo])
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    b"OK".to_vec()
                } else {
                    frame
                        .as_slice()
                        .try_into()
                        .ok()
                        .and_then(|recipient| self.vault.fleet_worker_envelope(recipient).ok())
                        .unwrap_or_default()
                };
                self.seal.output.extend_from_slice(
                    &(u32::try_from(envelope.len()).map_err(io::Error::other)?).to_le_bytes(),
                );
                self.seal.output.extend_from_slice(&envelope);
            }
            self.seal.flush();
            self.seal.watch()?;
        }
        Ok(())
    }
}
impl Drop for Controller {
    fn drop(&mut self) {
        if let Some(process) = &self.process {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        }
    }
}

pub fn serve(state: &Path, listen: &str) -> Result<i32, Error> {
    serve_with(state, listen, false)
}

pub fn serve_founder(state: &Path, listen: &str) -> Result<i32, Error> {
    serve_with(state, listen, true)
}

fn serve_with(state: &Path, listen: &str, serves_founder: bool) -> Result<i32, Error> {
    let poll = Readiness::new()?;
    let mut controller = Controller::start(&poll, state, listen, serves_founder, None)?;
    let mut events = [super::ready::ReadyEvent::EMPTY; 8];
    loop {
        let count = poll.wait(None, &mut events)?;
        let events = &events[..count];
        if controller.watch.fired(events) {
            // Keep the worker's exit code so systemd can distinguish refusal from retry.
            let status = wait_pid(controller.process.as_ref().unwrap().pid())?;
            let process = controller.process.take();
            drop(controller);
            drop(process);
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "Fleet controller exited ({status})"
            );
            return Ok(status.code().filter(|&code| code != 0).unwrap_or(1));
        }
        controller.turn(&poll, events)?;
    }
}
