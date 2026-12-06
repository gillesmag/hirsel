//! One expiry process per fenced controller. Its stdin is the selected job and
//! its private rights pipe carries only that job's expiry principal and Net.
use super::{
    above_launch_slots,
    ready::{Readiness, ReadyEvent, WRITE, Watch},
    secret_rights::SecretDelivery,
    spawn::{self, layout::ArchiveExpiry as Slot},
    wait_pid,
};
use crate::{operator::ArchiveExpiryLaunch, operator_cli::installed, sealed_store::Vault};
use hirsel_core_net::secret_rights::ArchiveRole;
use std::{
    fs::File,
    io::{self, Seek, Write},
    os::fd::AsRawFd,
    path::Path,
    process::Command,
};

pub(super) struct Expiry {
    child: Option<spawn::Spawned>,
    exit: Watch,
    delivery: Option<SecretDelivery>,
    // Store may use this directory for the plan. Drop it after the process ends.
    _work: tempfile::TempDir,
}

/// The expiry helper `program`'s command: a helper's environment and its `services`.
pub(super) fn command(program: &Path, services: &hirsel_launch::Services) -> io::Result<Command> {
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    services.designate(&mut command)?;
    Ok(command)
}

impl Expiry {
    pub(super) fn start(
        poll: &Readiness,
        state: &Path,
        vault: &Vault,
        body: &[u8],
    ) -> io::Result<Self> {
        use super::session::Wire;
        let job = ArchiveExpiryLaunch::decode(body)?;
        let lineage = &job.lineage;
        if lineage.op_ms == 0 || lineage.binding.id == 0 || lineage.binding.attachment_epoch == 0 {
            return Err(io::Error::other(
                "invalid Fleet archive maintenance designation",
            ));
        }
        let role = ArchiveRole::Expire;
        let material = vault.archive_grant(role, &lineage.expire)?;
        crate::operator_cli::bucket_access_key(&material)?;
        let helper =
            installed("fleet_archive_expiry").map_err(|why| io::Error::other(why.to_string()))?;
        let services = hirsel_launch::services(&helper)?;
        let mut resolver = services.resolver.clone();
        let rights = super::seat::bucket_records(
            role.set(),
            role.name(),
            material,
            &lineage.binding.sink.endpoint,
            &mut resolver,
        )?;
        let work = tempfile::Builder::new()
            .prefix("archive-expiry-")
            .tempdir_in(state)?;
        let mut job_file = tempfile::tempfile_in(work.path())?;
        job_file.write_all(body)?;
        job_file.rewind()?;
        let scratch = File::open(work.path())?;
        let mut cmd = command(&helper, &services)?;
        let mut slots = vec![
            (above_launch_slots(job_file.as_raw_fd())?, Slot::Stdin),
            (above_launch_slots(2)?, Slot::Stderr),
            (above_launch_slots(scratch.as_raw_fd())?, Slot::Scratch),
        ];
        if resolver.needed() {
            let channel = resolver.start(&mut cmd, None)?;
            slots.push((above_launch_slots(channel.as_raw_fd())?, Slot::Resolver));
        }
        let mut delivery =
            SecretDelivery::prepare(poll, &mut cmd, &mut slots, Slot::Secrets, &rights)?;
        let delivery = if delivery.send()? {
            None
        } else {
            delivery.watch.set(WRITE)?;
            Some(delivery)
        };
        let child = spawn::start(&cmd, state, slots, None, false)?;
        let exit = poll.watch_exit(&child).inspect_err(|_| {
            let _ = child.signal(libc::SIGKILL);
            let _ = wait_pid(child.pid());
        })?;
        Ok(Self {
            child: Some(child),
            exit,
            delivery,
            _work: work,
        })
    }

    pub(super) fn finished(&mut self, events: &[ReadyEvent]) -> io::Result<bool> {
        if self.exit.fired(events) {
            if let Some(child) = self.child.take() {
                let status = wait_pid(child.pid())?;
                if !status.success() {
                    eprintln!("hirsel fleet archive maintenance exited {status}");
                }
            }
            return Ok(true);
        }
        if let Some(delivery) = &mut self.delivery
            && delivery.watch.fired(events)
            && delivery.send()?
        {
            self.delivery = None;
        }
        Ok(false)
    }
}

impl Drop for Expiry {
    fn drop(&mut self) {
        if let Some(child) = self.child.take() {
            let _ = child.signal(libc::SIGKILL);
            let _ = wait_pid(child.pid());
        }
    }
}
