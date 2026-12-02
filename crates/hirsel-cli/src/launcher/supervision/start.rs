use super::{
    Child, ChildNotice, ChildReport, ChildState, ChildSupervisor, Event, Image, Kept, Mode,
    PreparedChild, Process, Refusal, Role, RunningChild, Watch, WatchTarget, front,
};
use crate::launcher::{
    Images,
    lifecycle::ObjectLifecycle,
    ready::WRITE,
    session::{HostReply, InstallKind, Launch, Phase},
};
use hirsel_core_ids::ContentHash;
use std::io;

pub(in crate::launcher) enum StartCheck {
    Existing(Phase, Option<HostReply>),
    Pending,
    Refused(Refusal),
    Ready(Image),
}

impl ChildSupervisor {
    pub(in crate::launcher) fn check_start(
        &self,
        launch: &Launch,
        objects: &mut ObjectLifecycle<impl Images>,
    ) -> StartCheck {
        let child = launch.child();
        if let Some(kept) = self.children.get(&child) {
            return StartCheck::Existing(kept.state.phase.clone(), kept.install_reply.clone());
        }
        if self.pending.contains_key(&child)
            || self.queued_signals.contains_key(&child)
            || self.pack.as_ref().is_some_and(|pack| pack.starting(&child))
        {
            return StartCheck::Pending;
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
        match objects.claim_image(launch) {
            Some(Ok(image))
                if image.recording
                    && matches!(launch.mode, Mode::Serving(..))
                    && launch.recording.is_none() =>
            {
                objects.release_claim(&child);
                let assembly = ContentHash(launch.assembly.as_slice().try_into().unwrap());
                StartCheck::Refused(Refusal::Image(format!(
                    "assembly {assembly}: a recording image serves only while recording"
                )))
            }
            None => StartCheck::Refused(Refusal::Held),
            Some(Err(why)) => StartCheck::Refused(Refusal::Image(why)),
            Some(Ok(image)) => StartCheck::Ready(image),
        }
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
            Some((conn, params)) => {
                let mut stream = super::places::PlacesStream::new(conn, params);
                if let Err(error) = self.watch_places(&child, &mut stream) {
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
        if matches!(child.role, Role::Serving(_))
            && let Some(listener) = self.listener_mut(&child.group)
        {
            listener.reported = false;
        }
        let process = Process {
            secret_delivery: prepared.secret_delivery.take(),
            watch,
            child: running,
            endpoint: prepared.endpoint.take(),
            front: match prepared.front.take() {
                Some(stream) => front::FrontEnd::Held(stream),
                None => front::FrontEnd::Absent,
            },
            opened: None,
            opening: prepared.opening.take(),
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
                state: ChildState {
                    child: child.clone(),
                    phase: Phase::Started,
                    selection: prepared.selection.take(),
                    store_accepted: false,
                    answer: None,
                },
                process: Some(process),
                install_reply: None,
            },
        );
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
}
