use super::{
    CHANGE, Child, ChildNotice, ChildSupervisor, End, Event, Kept, PendingChild, PreparedChild,
    READ, Readiness, Refusal, Role, RunningChild, Status, Unconfirmed, WatchTarget, cgroup,
    control, io, spawn,
};

use std::time::{Duration, Instant};

const CLEANUP_RETRY: Duration = Duration::from_millis(100);

pub(super) struct Cleanup {
    group: cgroup::Group,
    leader: Option<CleanupLeader>,
}

enum CleanupLeader {
    Pending(spawn::PendingSpawn),
    Running(RunningChild),
}

impl Cleanup {
    pub(super) fn pending(group: cgroup::Group, spawn: Option<spawn::PendingSpawn>) -> Self {
        Self {
            group,
            leader: spawn.map(CleanupLeader::Pending),
        }
    }

    fn finish(&mut self, deadline: Instant) -> io::Result<()> {
        self.group.kill_and_wait_empty(deadline)?;
        match &mut self.leader {
            Some(CleanupLeader::Running(running)) => running.wait_leader(Some(deadline))?,
            Some(CleanupLeader::Pending(spawn)) => spawn.reap_until(deadline)?,
            None => {}
        }
        self.leader = None;
        self.group.reap_and_remove(Some(deadline))
    }

    pub(super) fn teardown(mut self, deadline: Instant) {
        if let Err(error) = self.finish(deadline) {
            if let Some(CleanupLeader::Pending(spawn)) = self.leader.take() {
                spawn.leave_for_recovery();
            }
            eprintln!("hirsel launcher: child cleanup during teardown: {error}");
        }
    }
}

impl ChildSupervisor {
    pub(in crate::launcher) fn cleanup_timeout(&self) -> Option<Duration> {
        self.cleanup_at
            .into_iter()
            .chain(self.broker.next_expiry())
            .min()
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    pub(super) fn retry_failed_cleanup(
        &mut self,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let now = Instant::now();
        self.broker.expire(now);
        if self.cleanup_at.is_none_or(|at| now < at) {
            return Ok(());
        }
        let finished: Vec<_> = self
            .failed_cleanup
            .extract_if(|_, cleanup| cleanup.finish(now).is_ok())
            .map(|(child, _)| child)
            .collect();
        self.cleanup_at = (!self.failed_cleanup.is_empty()).then(|| Instant::now() + CLEANUP_RETRY);
        for child in finished {
            self.dec_active(&child)?;
            notices.push(ChildNotice::ClaimReleased(child.clone()));
            self.check_retired(&child.group, notices);
        }
        Ok(())
    }

    fn refuse_with_cleanup(
        &mut self,
        child: &Child,
        refusal: Refusal,
        mut cleanup: Cleanup,
        notices: &mut Vec<ChildNotice>,
    ) {
        if let Err(error) = cleanup.finish(Instant::now()) {
            eprintln!("hirsel launcher: failed start cleanup for {child:?}: {error}");
            self.failed_cleanup.insert(child.clone(), cleanup);
            self.cleanup_at
                .get_or_insert_with(|| Instant::now() + CLEANUP_RETRY);
            Self::log_certs_refusal(child, &refusal);
            notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
        } else {
            self.fail_active_start(child, refusal, notices);
        }
    }

    pub(super) fn refuse_started(
        &mut self,
        child: &Child,
        error: io::Error,
        mut running: RunningChild,
        notices: &mut Vec<ChildNotice>,
    ) {
        let refusal = Refusal::Spawn(error.to_string());
        if let Some(group) = running.group.take() {
            self.refuse_with_cleanup(
                child,
                refusal,
                Cleanup {
                    group,
                    leader: Some(CleanupLeader::Running(running)),
                },
                notices,
            );
        } else {
            let _ = running.terminate(cgroup::drain_deadline());
            self.fail_active_start(child, refusal, notices);
        }
    }

    pub(super) fn install_pending(
        &mut self,
        poll: &Readiness,
        child: Child,
        pending_spawn: spawn::PendingSpawn,
        mut prepared: PreparedChild,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let watches = (|| {
            let error_watch = poll.watch(pending_spawn.error_fd(), READ)?;
            let (source, fd) = pending_spawn.exit_source();
            let exit_watch = poll.watch_exit_source(source, fd)?;
            Ok::<_, io::Error>((error_watch, exit_watch))
        })();
        let (error_watch, pidfd_watch) = match watches {
            Ok(watches) => watches,
            Err(error) => {
                let refusal = Refusal::Spawn(error.to_string());
                if let Some(group) = prepared.cgroup.take() {
                    let cleanup = Cleanup::pending(group, Some(pending_spawn));
                    self.refuse_with_cleanup(&child, refusal, cleanup, notices);
                } else {
                    pending_spawn.kill_and_reap();
                    self.fail_active_start(&child, refusal, notices);
                }
                return;
            }
        };
        let op = error_watch.token();
        let signal = pending_signal.map_or(control::Signal::None, control::Signal::requested);
        if let Some(control::Effect::Signal(signal)) = self
            .control
            .dispatch(op, control::Input::Pending(signal, pidfd_watch.is_exited()))
        {
            let _ = pending_spawn.signal(signal.number().expect("signal effect"));
        }
        self.tokens
            .insert(error_watch.token(), WatchTarget::ExecPipe(child.clone()));
        self.tokens
            .insert(pidfd_watch.token(), WatchTarget::PendingExit(child.clone()));
        self.pending.insert(
            child,
            PendingChild {
                error_watch: Some(error_watch),
                pidfd_watch: Some(pidfd_watch),
                spawn: Some(pending_spawn),
                prepared,
                op,
            },
        );
    }

    pub(super) fn poll_pending_exec(
        &mut self,
        child: &Child,
        exit_fired: bool,
        exits: &mut Vec<Child>,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(entry) = self.pending.get_mut(child) else {
            return Ok(());
        };
        let poll_result = entry.spawn.as_mut().expect("pending spawn").poll_exec();
        match poll_result {
            spawn::ExecPoll::Pending => {
                if exit_fired {
                    self.control.exchange(
                        entry.op,
                        control::Input::ExitSeen,
                        control::answer_deadline(),
                    )?;
                }
                Ok(())
            }
            spawn::ExecPoll::Ready(spawned) => {
                let exit_fired = exit_fired || spawned.exited();
                let mut entry = self.pending.remove(child).expect("checked above");
                if let Some(error_watch) = entry.error_watch.take() {
                    self.tokens.remove(&error_watch.token());
                    drop(error_watch);
                }
                drop(entry.spawn.take());
                let pidfd_watch = entry.pidfd_watch.take().expect("pending pidfd watch");
                let running = RunningChild {
                    process: spawned,
                    group: entry.prepared.cgroup.take(),
                    status: None,
                    oom_kills: None,
                };
                let outcome = self.control.exchange(
                    entry.op,
                    control::Input::PipeClosed(exit_fired),
                    control::answer_deadline(),
                );
                match outcome {
                    Ok(control::Effect::Promote) => {}
                    Ok(control::Effect::DrainUnconfirmed(signal)) => {
                        if let Some(sig) = signal.number() {
                            let _ = running.signal(sig);
                        }
                        self.tokens
                            .insert(pidfd_watch.token(), WatchTarget::ChildExit(child.clone()));
                        self.draining.insert(
                            child.clone(),
                            Unconfirmed {
                                group_watch: false,
                                watch: pidfd_watch,
                                running,
                                _prepared: entry.prepared,
                            },
                        );
                        if exit_fired {
                            exits.push(child.clone());
                        }
                        return Ok(());
                    }
                    other => {
                        drop(pidfd_watch);
                        let _ = running.terminate(cgroup::drain_deadline());
                        return Err(other
                            .err()
                            .unwrap_or_else(|| io::Error::other("unexpected EOF disposition")));
                    }
                }
                if let Err(error) = self.promote_started(
                    child.clone(),
                    Some((running, pidfd_watch)),
                    entry.prepared,
                    None,
                    false,
                    exits,
                    notices,
                ) {
                    let refusal = Refusal::Spawn(error.to_string());
                    Self::log_certs_refusal(child, &refusal);
                    notices.push(ChildNotice::ClaimReleased(child.clone()));
                    notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
                    self.check_retired(&child.group, notices);
                }
                Ok(())
            }
            spawn::ExecPoll::Failed(error) => {
                let mut entry = self.pending.remove(child).expect("checked above");
                if let Some(error_watch) = entry.error_watch.take() {
                    self.tokens.remove(&error_watch.token());
                    drop(error_watch);
                }
                if let Some(pidfd_watch) = entry.pidfd_watch.take() {
                    self.tokens.remove(&pidfd_watch.token());
                    drop(pidfd_watch);
                }
                if !matches!(
                    self.control.exchange(
                        entry.op,
                        control::Input::SpawnFailed,
                        control::answer_deadline()
                    )?,
                    control::Effect::RefuseSpawn
                ) {
                    return Err(io::Error::other("unexpected spawn failure disposition"));
                }
                let refusal = Refusal::Spawn(error.to_string());
                if let Some(group) = entry.prepared.cgroup.take() {
                    self.refuse_with_cleanup(
                        child,
                        refusal,
                        Cleanup::pending(group, entry.spawn.take()),
                        notices,
                    );
                } else {
                    drop(entry.spawn.take());
                    self.fail_active_start(child, refusal, notices);
                }
                Ok(())
            }
        }
    }

    pub(super) fn complete_unconfirmed(
        &mut self,
        poll: &Readiness,
        child: &Child,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let entry = self.draining.get_mut(child).expect("draining child");
        entry.running.reap_leader()?;
        if let Some(group) = &entry.running.group
            && !group.empty()?
        {
            if entry.group_watch {
                return Ok(());
            }
            let next = poll.watch(group.event_fd(), CHANGE)?;
            entry.group_watch = true;
            self.tokens.remove(&entry.watch.token());
            self.tokens
                .insert(next.token(), WatchTarget::ChildExit(child.clone()));
            entry.watch = next;
            return Ok(());
        }
        let entry = self.draining.remove(child).expect("draining child");
        self.tokens.remove(&entry.watch.token());
        drop(entry.watch);
        let oom_kills = entry.running.oom_kills;
        entry.running.finish()?;
        let readable = matches!(child.role, Role::Serving(_) | Role::StoreControl(_))
            && self.listener_mut(&child.group).is_some_and(|listener| {
                listener.reported = listener.readable();
                listener.reported
            });
        let end = End {
            status: Status::Unconfirmed,
            oom_kills,
            report: None,
            readable,
            ordered_stop: self.ordered_stops.contains(child),
        };
        self.children.insert(
            child.clone(),
            Kept {
                process: None,
                install_reply: None,
                owed: None,
                mailbox_depth: None,
            },
        );
        self.control.record(control::Change::Ended(child, &end));
        self.dec_active(child)?;
        notices.push(ChildNotice::Exited(child.clone()));
        notices.push(ChildNotice::ClaimReleased(child.clone()));
        notices.push(ChildNotice::Event(Event::Ended(child.clone(), end)));
        self.check_retired(&child.group, notices);
        Ok(())
    }
}
