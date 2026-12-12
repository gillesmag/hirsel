use super::{
    Child, ChildNotice, ChildProgram, ChildReport, ChildSupervisor, End, Event, Kept, Mode,
    PreparedChild, Process, Readiness, Refusal, Role, RunningChild, Status, Watch, WatchTarget,
    cgroup, control, front, pending, read_child_outputs, spawn, spawn_child,
};
use crate::launcher::{
    Images,
    ready::WRITE,
    session::{HostCommand, HostReply, InstallKind, Launch, Phase},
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
    /// Reserve and launch (or enqueue when at the concurrent-start bound) a validated start
    /// whose store-holder claim has already been acquired.
    pub(in crate::launcher) fn start_reserved(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        program: ChildProgram,
        journal: Option<crate::launcher::journal::SlotStreams>,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let child = launch.child();
        if let Err(error) = self.inc_active(&child, launch.place) {
            let refusal = Refusal::Spawn(error.to_string());
            Self::log_certs_refusal(&child, &refusal);
            notices.push(ChildNotice::ClaimReleased(child.clone()));
            notices.push(ChildNotice::Event(Event::Refused(child, refusal)));
            return;
        }
        if pending_signal == Some(libc::SIGTERM) {
            self.note_ordered_stop(&child);
        }
        if let Mode::Serving(_, serve) = &launch.mode
            && !serve.hub_bindings.is_empty()
        {
            self.hub_bindings.insert(
                child.clone(),
                super::InstalledCalls {
                    bytes: serve.hub_bindings.clone(),
                    opening_genesis: serve.activation == 0,
                },
            );
        }
        let activation = match &launch.mode {
            Mode::Serving(_, serve) => Some(serve.activation),
            Mode::StoreControl(_, selected) => Some(selected.activation),
            _ => None,
        };
        let selection = activation.map(|a| {
            crate::launcher::session::Selection::new(a, launch.assembly.clone(), launch.generation)
        });
        self.control
            .record(control::Change::Reserved(&child, selection));
        let signal = pending_signal.map_or(control::Signal::None, control::Signal::requested);
        self.start_queue.insert(
            child.clone(),
            super::QueuedStart {
                launch,
                program,
                journal,
            },
        );
        let next = self
            .control
            .dispatch(0, control::Input::Schedule(&child, signal));
        self.spawn_scheduled(poll, next, notices);
    }

    pub(in crate::launcher) fn is_place_live(&self, place: u64, incarnation: u64) -> bool {
        self.place_live.contains_key(&(place, incarnation))
    }

    pub(super) fn inc_place(&mut self, child: &Child, place: Option<(u64, u64)>) {
        if let Some(key) = place {
            self.child_place.insert(child.clone(), key);
            *self.place_live.entry(key).or_insert(0) += 1;
        }
    }

    pub(super) fn dec_place(&mut self, child: &Child) {
        if let Some(key) = self.child_place.remove(child) {
            if let Some(count) = self.place_live.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    self.place_live.remove(&key);
                    if self.deferred_reap.remove(&key) {
                        let _ = self.places.remove(key.0, key.1);
                    }
                }
            }
        }
    }

    /// The generations a child this supervisor still holds, dedicated or packed, was
    /// started with, forgetting the children it no longer holds. A child opens its read-only
    /// grants in its tree for as long as it runs, and an old child drains on its generation
    /// after a rollout, so a collection keeps each of these.
    pub(in crate::launcher) fn linked_generations(&mut self) -> Vec<[u8; 32]> {
        let held = |child: &Child| {
            // A child's entry outlives its process; only a live one holds its tree.
            self.children
                .get(child)
                .is_some_and(|kept| kept.process.is_some())
                || self.pending.contains_key(child)
                || self.draining.contains_key(child)
                || self.failed_cleanup.contains_key(child)
                || self.start_queue.contains_key(child)
                || self.packs().any(|pack| pack.holds(child))
        };
        let gone: Vec<Child> = self.linked.keys().filter(|c| !held(c)).cloned().collect();
        for child in gone {
            self.linked.remove(&child);
        }
        self.linked
            .values()
            .copied()
            .chain(self.packs().flat_map(|pack| pack.replacement_generations()))
            .collect()
    }

    pub(in crate::launcher) fn check_start(
        &mut self,
        launch: &Launch,
        images: &mut impl Images,
    ) -> StartCheck {
        let child = launch.child();
        if self.failed_cleanup.contains_key(&child) {
            return StartCheck::Refused(Refusal::Held);
        }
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
            Some(_)
                if launch.recording.is_some()
                    && matches!(&launch.mode, Mode::Serving(_, serve) if !serve.hub_bindings.is_empty()) =>
            {
                Some(Refusal::Image(
                    "recording a Hub with installed calls is unsupported".into(),
                ))
            }
            Some(_) if matches!(launch.mode, Mode::Install(_, InstallKind::Standalone(0), _)) => {
                Some(Refusal::Mismatch)
            }
            Some(_)
                if launch
                    .place
                    .is_some_and(|(place, incarnation)| place == 0 || incarnation == 0) =>
            {
                Some(Refusal::Mismatch)
            }
            Some(_)
                if launch.place.is_some()
                    && launch.seat.is_none()
                    && matches!(
                        launch.mode,
                        Mode::Serving(..) | Mode::Install(..) | Mode::StoreControl(..)
                    ) =>
            {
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
        if let Mode::Reader(generation, _) = launch.mode {
            let Some((place, _)) = launch.place else {
                return StartCheck::Refused(Refusal::Mismatch);
            };
            if generation == 0
                || launch.memory.unwrap_or_default() == 0
                || !launch.seat.as_ref().is_some_and(|(seat, _)| {
                    let suffix = format!("place/{place}/");
                    seat.prefix == suffix || seat.prefix.ends_with(&format!("/{suffix}"))
                })
            {
                return StartCheck::Refused(Refusal::Mismatch);
            }
            // No Claim operation, even transiently. A reader uses a dedicated
            // executable and has no writer's descriptor or handover channel.
            return match images.resolve(launch.assembly.as_slice().try_into().unwrap()) {
                Ok(image)
                    if image.place
                        && !image.recording
                        && image.edge.is_none()
                        && image.services.handover.is_none()
                        && image.place().is_none() =>
                {
                    StartCheck::Ready(ChildProgram::Application(image, false))
                }
                Ok(_) => StartCheck::Refused(Refusal::Mismatch),
                Err(why) => StartCheck::Refused(Refusal::Image(why)),
            };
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
        let assembly_bytes: [u8; 32] = launch.assembly.as_slice().try_into().unwrap();
        match images.resolve(assembly_bytes) {
            Ok(image)
                if matches!(launch.mode, Mode::Serving(..))
                    && image.recording != launch.recording.is_some() =>
            {
                self.release_claim(&child);
                let assembly = ContentHash(assembly_bytes);
                let why = if image.recording {
                    "a recording image serves only while recording"
                } else {
                    "serving capture requires a recording image"
                };
                StartCheck::Refused(Refusal::Image(format!("assembly {assembly}: {why}")))
            }
            Ok(image) => {
                // Package dev Images are admitted by the local build. They have
                // no Fleet assembly record or retention recipe.
                if self.dev_workdir.is_none()
                    && let Err(why) = Self::check_launched_recipe(launch, assembly_bytes, &image)
                {
                    self.release_claim(&child);
                    return StartCheck::Refused(Refusal::Image(why));
                }
                StartCheck::Ready(ChildProgram::Application(image, false))
            }
            Err(why) => {
                self.release_claim(&child);
                StartCheck::Refused(Refusal::Image(why))
            }
        }
    }

    pub(in crate::launcher) fn check_launched_recipe(
        launch: &Launch,
        assembly_bytes: [u8; 32],
        image: &super::Image,
    ) -> Result<(), String> {
        if let Mode::Serving(_, serve) = &launch.mode
            && let Some(places) = &image.services.places
        {
            let class_child = matches!(serve.room, super::super::session::ServingRoom::Required(_));
            for slot in &places.called {
                let assigned = match &slot.source {
                    hirsel_launch::CallSource::ClassChild => class_child,
                    hirsel_launch::CallSource::OwningHub { manager } => {
                        !class_child
                            && serve.classes.iter().any(|class| {
                                image.services.places_param(u64::from(class.param))
                                    == Some(manager.as_str())
                            })
                    }
                };
                if !assigned || launch.recording.is_some() {
                    return Err(format!(
                        "called slot `{}` has no matching unrecorded serving assignment",
                        slot.name
                    ));
                }
            }
        }
        let supplied = match &launch.mode {
            Mode::Serving(_, serve) if assembly_bytes != crate::launcher::CERTS_ASSEMBLY => {
                serve.recipe
            }
            Mode::Install(_, InstallKind::Class { recipe, .. }, _) => *recipe,
            Mode::Install(_, InstallKind::Genesis | InstallKind::Standalone(_), _) => None,
            _ => return Ok(()),
        };
        let Some(resolved) = image.recipe else {
            let assembly = ContentHash(assembly_bytes);
            return Err(format!(
                "assembly {assembly}: assembly record has no recipe"
            ));
        };
        if let Some(given) = supplied
            && given != resolved
        {
            let assembly = ContentHash(assembly_bytes);
            return Err(format!(
                "assembly {assembly}: launch recipe does not match assembly record"
            ));
        }
        Ok(())
    }

    pub(in crate::launcher) fn apply_launched_recipe(launch: &mut Launch, image: &super::Image) {
        let Some(resolved) = image.recipe else {
            return;
        };
        match &mut launch.mode {
            Mode::Serving(_, serve) => serve.recipe = Some(resolved),
            Mode::Install(_, InstallKind::Class { recipe, .. }, _) => *recipe = Some(resolved),
            _ => {}
        }
    }

    pub(in crate::launcher) fn release_claim(&mut self, child: &Child) {
        self.control
            .dispatch(0, control::Input::ReleaseClaim(child));
    }

    pub(super) fn start_program(
        &mut self,
        poll: &Readiness,
        mut launch: Launch,
        program: ChildProgram,
        journal: Option<super::super::journal::SlotStreams>,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) -> Option<StartResult> {
        let mut scratch = self.scratch_of(&launch.group);
        if let Mode::Reader(generation, _) = launch.mode {
            scratch.push(format!("reader-{generation}"));
        }
        Some(match program {
            ChildProgram::Application(image, claimant) => {
                Self::apply_launched_recipe(&mut launch, &image);
                // The child is handed its own generation's tree, which its read-only Dir
                // grants open in first. A describing or previewing child binds no grant, and
                // a preparing child serves nothing, so none of them takes a tree.
                let assets = match &launch.mode {
                    Mode::Describe(_) | Mode::Preview(..) | Mode::Prepare(..) => None,
                    _ if launch.generation == [0; 32] => None,
                    _ => {
                        let state = self.scratch.parent().expect("host state contains scratch");
                        match crate::launcher::assets::open_tree(state, &launch.generation) {
                            Ok(tree) => {
                                // A collection keeps the generation while this child is held.
                                self.linked.insert(launch.child(), launch.generation);
                                Some(tree)
                            }
                            Err(why) => return Some(Err(io::Error::other(why))),
                        }
                    }
                };
                let state = self.scratch.parent().expect("host state contains scratch");
                let settings =
                    match self
                        .cores
                        .reserve(state, &launch, image.services.cores.unwrap_or(0))
                    {
                        Ok(path) => path.map(std::path::Path::to_owned),
                        Err(error) => return Some(Err(error)),
                    };
                let (launch, image, journal, assets) = self.start_packed(
                    poll,
                    launch,
                    image,
                    journal,
                    assets,
                    pending_signal,
                    notices,
                )?;
                let state = self.scratch.parent().expect("host state contains scratch");
                let places = &self.places;
                let place_live = &self.place_live;
                let deferred_reap = &mut self.deferred_reap;
                spawn_child(
                    &self.protected,
                    settings.as_deref(),
                    claimant,
                    poll,
                    self.cgroup_root.as_deref(),
                    state,
                    &self.groups,
                    |place, incarnation| {
                        let (fd, deferred) = places
                            .create(place, incarnation, |p, i| place_live.contains_key(&(p, i)))?;
                        for old in deferred {
                            deferred_reap.insert((place, old));
                        }
                        Ok((fd, places.path(place, incarnation)?))
                    },
                    &scratch,
                    &launch,
                    &image,
                    self.pack_config.as_ref().map(|pack| pack.program()),
                    self.sinks.as_ref(),
                    self.bucket.as_ref(),
                    journal,
                    assets,
                    self.dev_workdir
                        .as_deref()
                        .zip(self.dev_store.as_deref())
                        .zip(self.dev_trace.as_ref())
                        .map(|((workdir, store), trace)| (workdir, store, trace)),
                    #[cfg(test)]
                    self.stderr.as_ref(),
                )
            }
            ChildProgram::StoreControl => {
                let program = self.store_control_program();
                let state = self.scratch.parent().expect("host state contains scratch");
                let places = &self.places;
                let place_live = &self.place_live;
                let deferred_reap = &mut self.deferred_reap;
                program.and_then(|program| {
                    spawn::spawn_store_control(
                        poll,
                        self.cgroup_root.as_deref(),
                        state,
                        &self.groups,
                        |place, incarnation| {
                            let (fd, deferred) = places.create(place, incarnation, |p, i| {
                                place_live.contains_key(&(p, i))
                            })?;
                            for old in deferred {
                                deferred_reap.insert((place, old));
                            }
                            Ok((fd, places.path(place, incarnation)?))
                        },
                        &scratch,
                        &launch,
                        self.bucket.as_ref(),
                        journal,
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

    #[cfg(test)]
    pub(in crate::launcher) fn set_child_place(&mut self, child: Child, place: (u64, u64)) {
        self.child_place.insert(child, place);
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
        let ready = (|| {
            if let Some(delivery) = &mut prepared.secret_delivery {
                delivery.watch.set(WRITE)?;
            }
            if let Some(conn) = &mut prepared.endpoint {
                conn.watch()?;
            }
            if let Some(stream) = &mut prepared.places
                && !self.tokens.contains_key(&stream.token())
            {
                self.watch_places(&child, stream)?;
            }
            if let Some(tail) = &mut prepared.stderr
                && tail.token().is_none_or(|t| !self.tokens.contains_key(&t))
                && let Some(token) = tail.arm()?
            {
                self.tokens
                    .insert(token, WatchTarget::Stderr(child.clone()));
            }
            Ok(())
        })();
        if let Err(error) = ready {
            if let Some(running) = running {
                self.refuse_started(&child, error, running, notices);
                return Ok(());
            }
            let _ = self.dec_active(&child);
            return Err(error);
        }
        if let Some(conn) = &prepared.endpoint {
            self.tokens
                .insert(conn.watch.token(), WatchTarget::Endpoint(child.clone()));
        }
        let places = prepared.places.take();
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
            handover: prepared.handover.take(),
            _opener: prepared.opener.take(),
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
            telemetry: prepared.telemetry.take(),
            stderr: prepared.stderr.take(),
        };
        self.children.insert(
            child.clone(),
            Kept {
                process: Some(process),
                install_reply: None,
                owed: None,
                mailbox_depth: None,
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
        let slot = if let Some(starting) = super::packed::starting_in(&mut self.named_packs, child)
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

    pub(in crate::launcher) fn signal(&mut self, child: &Child, signal: i32) {
        if matches!(child.role, Role::Reader(_)) {
            self.front_ended(child);
        }
        if self.deliver_signal(child, signal) && signal == libc::SIGTERM {
            self.note_ordered_stop(child);
        }
    }

    fn note_ordered_stop(&mut self, child: &Child) {
        if matches!(child.role, Role::Serving(_)) {
            self.ordered_stops.insert(child.clone());
        }
    }

    pub(in crate::launcher) fn drain(&mut self, child: &Child) {
        // A child without an endpoint cannot flush a report. Its forced end still follows
        // the drain order, as does a kill after a delivered drain or TERM.
        if self.send_command(child, &HostCommand::Drain)
            || self.deliver_signal(child, libc::SIGKILL)
        {
            self.note_ordered_stop(child);
        }
    }

    fn deliver_signal(&mut self, child: &Child, signal: i32) -> bool {
        if self.signal_packed(child, signal) {
            return true;
        }
        if let Some(kept) = self.children.get(child)
            && let Some(process) = &kept.process
            && let Some(running) = &process.child
        {
            return running.signal(signal).is_ok() && running.status.is_none();
        }
        if let Some(child) = self.draining.get(child) {
            return child.running.signal(signal).is_ok() && child.running.status.is_none();
        }
        if let Some(entry) = self.pending.get(child) {
            return if let Some(control::Effect::Signal(sig)) = self.control.dispatch_until(
                entry.op,
                control::Input::Signalled(control::Signal::requested(signal)),
                cgroup::drain_deadline(),
            ) {
                let delivered = sig.number();
                entry
                    .spawn
                    .as_ref()
                    .is_none_or(|spawn| spawn.signal(delivered.expect("signal effect")).is_ok())
                    && delivered == Some(signal)
            } else {
                false
            };
        }
        if self.start_queue.contains_key(child) {
            return self
                .control
                .dispatch_until(
                    0,
                    control::Input::SignalQueued(child, control::Signal::requested(signal)),
                    cgroup::drain_deadline(),
                )
                .is_some();
        }
        false
    }

    /// A child has exited: relay its endpoint's last frames, read its report and answer,
    /// sample its listener, emit its end, and only then re-arm the listener watch.
    pub(super) fn ended(
        &mut self,
        child: &Child,
        status: Status,
        oom_kills: Option<u64>,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        self.drain_endpoint(child, notices);
        self.drop_places(child);
        let mut process = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.take())
            .expect("a live child");
        if let Some(conn) = process.endpoint.take() {
            self.tokens.remove(&conn.watch.token());
            drop(conn);
        }
        process.drain_dev_trace(true);
        self.end_stderr(child, process.stderr.take(), status);
        let report = process.report.ended(status);
        let (saved_install, output_events) = read_child_outputs(
            child,
            status,
            process.answer.take(),
            process.install_target,
            process.triggers.take(),
        )?;
        if let Some(reply) = saved_install
            && let Some(kept) = self.children.get_mut(child)
        {
            kept.install_reply = Some(reply);
        }
        for event in output_events {
            notices.push(ChildNotice::Event(event));
        }
        let mut sample = false;
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_))
            && let Some(listener) = self.listener_mut(&child.group)
        {
            sample = listener.readable();
            listener.reported = sample;
        }
        let end = End {
            status,
            report,
            readable: sample,
            oom_kills,
            ordered_stop: self.ordered_stops.contains(child),
        };
        self.log_certs_exit(child, &end);
        self.control.record(control::Change::Ended(child, &end));
        self.dec_active(child)?;
        self.front_ended(child);
        notices.push(ChildNotice::Exited(child.clone()));
        notices.push(ChildNotice::ClaimReleased(child.clone()));
        notices.push(ChildNotice::Event(Event::Ended(child.clone(), end)));
        self.check_retired(&child.group, notices);
        Ok(())
    }
}

impl Drop for ChildSupervisor {
    fn drop(&mut self) {
        self.tokens.clear();
        self.start_queue.clear();
        let deadline = cgroup::drain_deadline();
        for (_, mut entry) in self.pending.drain() {
            entry.error_watch.take();
            entry.pidfd_watch.take();
            if let Some(group) = entry.prepared.cgroup.take() {
                pending::Cleanup::pending(group, entry.spawn.take()).teardown(deadline);
            } else if let Some(spawn) = entry.spawn.take() {
                spawn.kill_and_reap();
            }
        }
        for (_, cleanup) in self.failed_cleanup.drain() {
            cleanup.teardown(deadline);
        }
        for (_, entry) in self.draining.drain() {
            drop(entry.watch);
            let _ = entry.running.terminate(deadline);
        }
        for (_, mut kept) in self.children.drain() {
            if let Some(mut process) = kept.process.take()
                && let Some(child) = process.child.take()
            {
                process.watch.take();
                let _ = child.terminate(deadline);
            }
        }
    }
}
