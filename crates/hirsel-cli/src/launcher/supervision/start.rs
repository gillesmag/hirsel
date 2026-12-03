use super::{
    Child, ChildNotice, ChildProgram, ChildReport, ChildSupervisor, End, Event, Kept, Mode,
    PreparedChild, Process, Readiness, Refusal, Role, RunningChild, Status, Watch, WatchTarget,
    control, front, spawn, spawn_child,
};
use crate::launcher::{
    Images,
    ready::WRITE,
    session::{HostReply, InstallKind, Launch, Phase},
};
use hirsel_core_ids::ContentHash;
use std::{io, path::PathBuf};

type StartResult = io::Result<(spawn::StartOutcome, PreparedChild)>;

pub(in crate::launcher) enum StartCheck {
    Existing(Phase, Option<HostReply>),
    Pending,
    Refused(Refusal),
    Ready(ChildProgram),
}

impl ChildSupervisor {
    pub(in crate::launcher) fn check_start(
        &mut self,
        launch: &Launch,
        images: &mut impl Images,
    ) -> StartCheck {
        let child = launch.child();
        match self.control.inspect(&child) {
            None => return StartCheck::Pending,
            Some(Some(state)) => {
                if state.phase == Phase::Pending {
                    return StartCheck::Pending;
                }
                let reply = self
                    .children
                    .get(&child)
                    .and_then(|kept| kept.install_reply.clone());
                return StartCheck::Existing(state.phase, reply);
            }
            Some(None) => {}
        }
        let refusal = match self.listener(&launch.group) {
            None => Some(Refusal::UnknownGroup),
            Some(listener) if listener.retiring => Some(Refusal::Retiring),
            Some(_) if launch.assembly.len() != 32 => Some(Refusal::Mismatch),
            Some(_)
                if launch.recording.as_ref().is_some_and(|r| {
                    r.id.len() != 16 || !matches!(launch.mode, Mode::Serving(..))
                }) =>
            {
                Some(Refusal::Mismatch)
            }
            Some(_) if matches!(launch.mode, Mode::Install(_, InstallKind::Standalone(0), _)) => {
                Some(Refusal::Mismatch)
            }
            Some(_) => None,
        };
        if let Some(why) = refusal {
            return StartCheck::Refused(why);
        }
        if let Mode::StoreControl(_, selected) = &launch.mode {
            if selected.activation == 0 || !launch.args.is_empty() {
                return StartCheck::Refused(Refusal::Mismatch);
            }
        }
        let candidate = match &launch.mode {
            Mode::Serving(_, serve) => serve.candidate,
            _ => None,
        };
        match self
            .control
            .dispatch(0, control::Input::Claim(&child, candidate))
        {
            Some(control::Effect::Claimed(true)) => {}
            Some(control::Effect::Claimed(false)) => return StartCheck::Refused(Refusal::Held),
            None => return StartCheck::Pending,
            _ => {
                self.control.invalid("unexpected Store claim decision");
                return StartCheck::Pending;
            }
        }
        if matches!(launch.mode, Mode::StoreControl(..)) {
            return StartCheck::Ready(ChildProgram::StoreControl);
        }
        match images.resolve(launch.assembly.as_slice().try_into().unwrap()) {
            Ok(image)
                if matches!(launch.mode, Mode::Serving(..))
                    && image.recording != launch.recording.is_some() =>
            {
                self.release_claim(&child);
                let assembly = ContentHash(launch.assembly.as_slice().try_into().unwrap());
                let why = if image.recording {
                    "a recording image serves only while recording"
                } else {
                    "serving capture requires a recording image"
                };
                StartCheck::Refused(Refusal::Image(format!("assembly {assembly}: {why}")))
            }
            Err(why) => {
                self.release_claim(&child);
                StartCheck::Refused(Refusal::Image(why))
            }
            Ok(image) => StartCheck::Ready(ChildProgram::Application(image)),
        }
    }

    pub(in crate::launcher) fn release_claim(&mut self, child: &Child) {
        self.control
            .dispatch(0, control::Input::ReleaseClaim(child));
    }

    pub(super) fn start_program(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        program: ChildProgram,
        journal: Option<(
            std::os::unix::net::UnixStream,
            std::os::unix::net::UnixStream,
        )>,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) -> Option<StartResult> {
        let scratch = self.scratch_of(&launch.group);
        Some(match program {
            ChildProgram::Application(image) => {
                let (launch, image, journal) =
                    self.start_packed(poll, launch, image, journal, pending_signal, notices)?;
                spawn_child(
                    poll,
                    self.cgroup_root.as_deref(),
                    self.scratch.parent().expect("host state contains scratch"),
                    &scratch,
                    &launch,
                    &image,
                    self.pack.as_ref().map(|pack| pack.program()),
                    self.sinks.as_ref(),
                    self.bucket.as_ref(),
                    journal,
                    #[cfg(test)]
                    self.stderr.as_ref(),
                )
            }
            ChildProgram::StoreControl => {
                let program = self.store_control_program();
                program.and_then(|program| {
                    spawn::spawn_store_control(
                        poll,
                        self.cgroup_root.as_deref(),
                        &scratch,
                        &launch,
                        &program,
                    )
                })
            }
        })
    }

    fn store_control_program(&self) -> io::Result<PathBuf> {
        #[cfg(test)]
        if let Some(program) = &self.store_control {
            return Ok(program.clone());
        }
        crate::operator_cli::installed("store_control")
            .map_err(|why| io::Error::other(format!("Store control helper: {why}")))
    }

    /// A started child becomes a kept one. A packed child has no process of its own.
    #[expect(clippy::too_many_arguments, reason = "child promotion state transfer")]
    pub(super) fn promote_started(
        &mut self,
        child: Child,
        running: Option<(RunningChild, Watch)>,
        mut prepared: PreparedChild,
        pending_signal: Option<i32>,
        exited_now: bool,
        exits: &mut Vec<Child>,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let (running, watch) = running.unzip();
        if let (Some(sig), Some(running)) = (pending_signal, &running) {
            let _ = running.signal(sig);
        }
        if let Some(delivery) = &mut prepared.secret_delivery
            && let Err(error) = delivery.watch.set(WRITE)
        {
            if let Some(running) = running
                && running.signal(libc::SIGKILL).is_ok()
            {
                let _ = running.wait();
            }
            let _ = self.dec_active(&child);
            return Err(error);
        }
        if let Some(conn) = &mut prepared.endpoint {
            if let Err(error) = conn.watch() {
                if let Some(running) = running
                    && running.signal(libc::SIGKILL).is_ok()
                {
                    let _ = running.wait();
                }
                let _ = self.dec_active(&child);
                return Err(error);
            }
            self.tokens
                .insert(conn.watch.token(), WatchTarget::Endpoint(child.clone()));
        }
        let places = match prepared.places.take() {
            Some(mut stream) => {
                if !self.tokens.contains_key(&stream.token())
                    && let Err(error) = self.watch_places(&child, &mut stream)
                {
                    if let Some(running) = running
                        && running.signal(libc::SIGKILL).is_ok()
                    {
                        let _ = running.wait();
                    }
                    let _ = self.dec_active(&child);
                    return Err(error);
                }
                Some(stream)
            }
            None => None,
        };
        let exit_immediately = exited_now || watch.as_ref().is_some_and(Watch::is_exited);
        if let Some(watch) = &watch {
            self.tokens
                .insert(watch.token(), WatchTarget::ChildExit(child.clone()));
        }
        if let Some(delivery) = &prepared.secret_delivery {
            self.tokens.insert(
                delivery.watch.token(),
                WatchTarget::SecretDelivery(child.clone()),
            );
        }
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_))
            && let Some(listener) = self.listener_mut(&child.group)
        {
            listener.reported = false;
        }
        if let Some(expected) = &prepared.opening {
            self.control
                .opening(control::Open::Expect(&child, expected));
        }
        let process = Process {
            secret_delivery: prepared.secret_delivery.take(),
            watch,
            child: running,
            endpoint: prepared.endpoint.take(),
            reattach_front: prepared.reattach_front,
            front: match prepared.front.take() {
                Some(stream) => front::FrontEnd::Held(stream),
                None => front::FrontEnd::Absent,
            },
            report: ChildReport::default(),
            answer: prepared.answer.take(),
            install_target: prepared.install_target.take(),
            triggers: prepared.triggers.take(),
            places,
            _telemetry: prepared.telemetry.take(),
        };
        self.children.insert(
            child.clone(),
            Kept {
                process: Some(process),
                install_reply: None,
            },
        );
        self.control.record(control::Change::Started(&child));
        notices.push(ChildNotice::Event(Event::Launched(
            child.clone(),
            Phase::Started,
        )));
        if exit_immediately {
            exits.push(child);
        }
        Ok(())
    }

    pub(super) fn deliver_secrets(&mut self, child: &Child) {
        let slot = if let Some(starting) = self
            .pack
            .as_mut()
            .and_then(|pack| pack.starting.get_mut(child))
        {
            &mut starting.secret_delivery
        } else if let Some(process) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
        {
            &mut process.secret_delivery
        } else {
            return;
        };
        let Some(delivery) = slot.as_mut() else {
            return;
        };
        let outcome = delivery.send();
        if matches!(outcome, Ok(false)) {
            return;
        }
        self.tokens.remove(&delivery.watch.token());
        *slot = None;
        if let Err(error) = outcome {
            eprintln!(
                "hirsel launcher: cannot deliver secret rights to {}: {error}",
                child.group.name
            );
            self.signal(child, libc::SIGKILL);
        }
    }

    pub(super) fn log_certs_refusal(child: &Child, refusal: &Refusal) {
        if child.group.name == "certs@1" {
            eprintln!(
                "hirsel launcher: certs@1 ({:?}) start refused: {refusal:?}",
                child.role
            );
        }
    }

    pub(super) fn log_certs_exit(&mut self, child: &Child, end: &End) {
        if child.group.name != "certs@1" {
            return;
        }
        let store_accepted = self
            .control
            .inspect(child)
            .flatten()
            .is_some_and(|row| row.store_accepted);
        if !store_accepted || !matches!(end.status, Status::Code(0)) {
            eprintln!(
                "hirsel launcher: certs@1 ({:?}) ended ({:?}, report={:?}, store_accepted={store_accepted}){}",
                child.role,
                end.status,
                end.report,
                if !store_accepted {
                    " — failed before PlaceOpened (check certs_host stderr or stale Store schema across toolchain upgrade)"
                } else {
                    ""
                }
            );
        }
    }
}

impl Drop for ChildSupervisor {
    fn drop(&mut self) {
        self.tokens.clear();
        self.start_queue.clear();
        for (_, mut entry) in self.pending.drain() {
            entry.error_watch.take();
            entry.pidfd_watch.take();
            if let Some(spawn) = entry.spawn.take() {
                spawn.kill_and_reap();
            }
            if let Some(group) = entry.prepared.cgroup.take() {
                let _ = super::cleanup_cgroup(group);
            }
        }
        for (_, entry) in self.draining.drain() {
            drop(entry.watch);
            let _ = entry.running.signal(libc::SIGKILL);
            let _ = entry.running.wait();
        }
        for (_, mut kept) in self.children.drain() {
            if let Some(mut process) = kept.process.take()
                && let Some(child) = process.child.take()
            {
                process.watch.take();
                if child.signal(libc::SIGKILL).is_ok() {
                    let _ = child.wait();
                }
            }
        }
    }
}
