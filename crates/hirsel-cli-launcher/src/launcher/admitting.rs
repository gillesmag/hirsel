use super::admit::{self, Admission};
use super::code_publication::Publish;
use super::pipe;
use super::ready::{READ, Readiness, Watch};
use super::session::{self, Approvals, Attempt, CodePrefix, Event, Failure, Group, Input};
use super::supervision::GroupAdmitState;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::{Arc, mpsc};
use std::time::Instant;

const ADMISSIONS: usize = hirsel_config_schema::host_v1::LAUNCHER_ADMISSION_SLOTS as usize;

pub(super) struct Notes {
    pub(super) events: Vec<Event>,
    pub(super) reserved: Vec<(Attempt, [u8; 32])>,
    pub(super) held: Vec<(Attempt, Event, Publish)>,
}

pub(super) struct Admissions {
    admission: Arc<Admission>,
    workers: BTreeMap<Attempt, admit::Worker>,
    next: u64,
    notes: mpsc::Receiver<admit::Note>,
    sender: mpsc::Sender<admit::Note>,
    wake: File,
    waker: Arc<File>,
    _watch: Watch,
}

pub(super) fn invalid(attempt: Attempt, why: impl Into<String>) -> Event {
    Event::AdmissionFailed(attempt, Failure::Invalid(why.into()))
}

impl Admissions {
    pub(super) fn new(poll: &Readiness, admission: Admission) -> io::Result<Self> {
        let (wake, write) = pipe()?;
        let watch = poll.watch(wake.as_raw_fd(), READ)?;
        let (sender, notes) = mpsc::channel();
        Ok(Self {
            admission: Arc::new(admission),
            workers: BTreeMap::new(),
            next: 0,
            notes,
            sender,
            wake,
            waker: admit::waker(write)?,
            _watch: watch,
        })
    }

    pub(super) fn admission(&self) -> Arc<Admission> {
        self.admission.clone()
    }

    pub(super) fn cancel(&mut self, attempt: Attempt) {
        self.workers.remove(&attempt);
    }

    pub(super) fn hold(&mut self, attempt: Attempt) {
        if self
            .workers
            .get_mut(&attempt)
            .is_some_and(|worker| !worker.hold())
        {
            self.cancel(attempt);
        }
    }

    pub(super) fn clear(&mut self) {
        self.workers.clear();
    }

    fn failed(&mut self, attempt: Attempt, why: impl Into<String>) -> Event {
        self.workers.remove(&attempt);
        invalid(attempt, why)
    }

    pub(super) fn admit(
        &mut self,
        poll: &Readiness,
        state: GroupAdmitState,
        group: Group,
        attempt: Attempt,
        input: Input,
        approvals: Approvals,
        policy_dir: admit::PolicyDir,
        deadline_ms: u64,
    ) -> Option<Event> {
        let refusal = match state {
            GroupAdmitState::Unknown => Some("unknown group"),
            GroupAdmitState::Retiring => Some("the group is retiring"),
            _ if self.workers.contains_key(&attempt) => Some("the attempt is admitting"),
            _ => None,
        };
        if let Some(why) = refusal {
            return Some(invalid(attempt, why));
        }
        let Some(deadline) = admit::deadline_from_wall_ms(deadline_ms) else {
            return Some(self.failed(attempt, "the admission deadline passed before Admit"));
        };
        let root = |r: &[u8]| {
            <[u8; 32]>::try_from(r)
                .ok()
                .map(hirsel_core_ids::ContentHash)
        };
        let (input, policy_dir) = match input {
            Input::ApprovedPublication(bytes, previous) => {
                let Some(recipe) = root(&bytes) else {
                    return Some(invalid(attempt, "the recipe root is not 32 bytes"));
                };
                if let Some(worker) = self.workers.get(&previous) {
                    if !worker.matches_approval(&group, recipe, &approvals) {
                        return Some(Event::AdmissionFailed(
                            attempt,
                            Failure::Denied(
                                "the held admission has a different recipe or authority".into(),
                            ),
                        ));
                    }
                    let mut worker = self.workers.remove(&previous).expect("matched worker");
                    if Instant::now() < worker.deadline {
                        if !worker.resume(attempt, policy_dir, deadline) {
                            return Some(invalid(attempt, "the held admission expired"));
                        }
                        self.workers.insert(attempt, worker);
                        return None;
                    }
                }
                (Input::Publication(bytes), policy_dir)
            }
            input => (input, policy_dir),
        };
        if self.workers.len() >= ADMISSIONS
            && let Some(previous) = self
                .workers
                .iter()
                .find_map(|(&it, worker)| worker.held.then_some(it))
        {
            self.cancel(previous);
        }
        if self.workers.len() >= ADMISSIONS {
            return Some(
                if matches!(input, Input::HubSource(..) | Input::RecordingOf(_)) {
                    Event::AdmissionFailed(attempt, Failure::AdmissionBusy)
                } else {
                    invalid(attempt, "busy: every admission slot runs")
                },
            );
        }
        let source = match input {
            Input::ApprovedPublication(..) => unreachable!("approval was resolved"),
            Input::RecordingOf(assembly) => {
                if !approvals.recording || approvals.old.as_ref() != Some(&assembly) {
                    return Some(invalid(
                        attempt,
                        "capture requires the selected ordinary assembly",
                    ));
                }
                match self.admission.recording_source(&assembly) {
                    Ok(recipe) => Some(admit::Source::Publication(recipe)),
                    Err(why) => return Some(Event::AdmissionFailed(attempt, why)),
                }
            }
            Input::Recovered(bytes) => match super::recovery::decode(&bytes) {
                Ok(plan) => Some(admit::Source::Recovered(plan)),
                Err(why) => return Some(invalid(attempt, why.to_string())),
            },
            Input::Attested(r, recipe) => {
                if recipe.len() > self.admission.recipe_limit() {
                    return Some(invalid(
                        attempt,
                        "the offered recipe exceeds the admission limit",
                    ));
                }
                root(&r).map(|key| admit::Source::Attested(key, recipe))
            }
            Input::Publication(r) => root(&r).map(admit::Source::Publication),
            Input::HubSource(bytes, image_bytes, supplied) => {
                let hub = Some(admit::HubSource {
                    image_bytes,
                    supplied,
                });
                match admit::source(&bytes, true, hub, self.admission.tree_limits) {
                    Ok(source) => Some(source),
                    Err(why) => return Some(Event::AdmissionFailed(attempt, why)),
                }
            }
            Input::Source(bytes, gated) => {
                match admit::source(&bytes, gated, None, self.admission.tree_limits) {
                    Ok(source) => Some(source),
                    Err(why) => return Some(Event::AdmissionFailed(attempt, why)),
                }
            }
        };
        let Some(source) = source else {
            return Some(invalid(attempt, "the recipe root is not 32 bytes"));
        };
        let id = self.next;
        self.next += 1;
        let (sender, waker) = (self.sender.clone(), self.waker.clone());
        let worker = admit::Worker::spawn(
            self.admission.clone(),
            poll,
            id,
            attempt,
            group,
            source,
            approvals,
            policy_dir,
            deadline,
            move |note| {
                let _ = sender.send(note);
                admit::wake(&waker);
            },
        );
        match worker {
            Ok(worker) => {
                self.workers.insert(attempt, worker);
                None
            }
            Err(e) => Some(self.failed(attempt, format!("admission worker: {e}"))),
        }
    }

    pub(super) fn data(&mut self, attempt: Attempt, bytes: &[u8]) -> Option<Event> {
        let bound = self.admission.input_bound();
        let why = match self.workers.get_mut(&attempt) {
            None => "unknown attempt",
            Some(worker) if worker.ending => "input after AdmitEnd",
            Some(worker) => match &mut worker.conn {
                None => "a publication takes no input",
                Some(_) if worker.received.saturating_add(bytes.len() as u64) > bound => {
                    "admission input exceeds its bound"
                }
                Some(conn) => {
                    worker.received += bytes.len() as u64;
                    conn.output.extend_from_slice(bytes);
                    return None;
                }
            },
        };
        Some(self.failed(attempt, why))
    }

    pub(super) fn end(&mut self, attempt: Attempt) -> Option<Event> {
        match self.workers.get_mut(&attempt) {
            Some(worker) => {
                worker.ending = true;
                None
            }
            None => Some(self.failed(attempt, "unknown attempt")),
        }
    }

    pub(super) fn assemble(
        &mut self,
        attempt: Attempt,
        prefix: Option<CodePrefix>,
        describe: bool,
    ) -> Option<Event> {
        match self.workers.get_mut(&attempt) {
            Some(worker) if worker.admitted && !worker.held => {
                worker.assemble(prefix, describe);
                None
            }
            _ => Some(self.failed(attempt, "the attempt is not admitted")),
        }
    }

    pub(super) fn notes(&mut self) -> Notes {
        let mut drained = [0; 64];
        while matches!((&self.wake).read(&mut drained), Ok(n) if n > 0) {}
        let mut events = Vec::new();
        let mut reserved = Vec::new();
        let mut held = Vec::new();
        while let Ok(note) = self.notes.try_recv() {
            let (id, attempt) = match &note {
                admit::Note::Admitted { id, attempt, .. }
                | admit::Note::Assembled { id, attempt, .. }
                | admit::Note::Failed(id, attempt, _) => (*id, *attempt),
            };
            let attempt = if self.workers.get(&attempt).is_some_and(|w| w.id == id) {
                attempt
            } else if matches!(note, admit::Note::Failed(..))
                && let Some((&current, _)) = self.workers.iter().find(|(_, w)| w.id == id)
            {
                current
            } else {
                continue;
            };
            match note {
                admit::Note::Admitted {
                    root,
                    summary,
                    display,
                    hub_evidence,
                    ..
                } => {
                    self.workers.get_mut(&attempt).unwrap().admitted = true;
                    events.push(match hub_evidence {
                        Some(evidence) => Event::PublishAdmitted(attempt, root, summary, evidence),
                        None => Event::Admitted(attempt, root, summary, display),
                    });
                }
                admit::Note::Assembled {
                    key,
                    digest,
                    fetch,
                    assembly,
                    recovered,
                    hub_image,
                    description,
                    publish,
                    ..
                } => {
                    self.workers.remove(&attempt);
                    reserved.push((attempt, key));
                    let event = if let Some((image_bytes, recipe_bytes, describe)) = hub_image {
                        Event::PublishAssembled(
                            attempt,
                            key.to_vec(),
                            image_bytes,
                            recipe_bytes,
                            describe,
                        )
                    } else if let Some(proof) = recovered {
                        Event::RecoveredAssembly(
                            attempt,
                            key.to_vec(),
                            digest,
                            fetch,
                            assembly,
                            proof,
                        )
                    } else if let Some(description) = description {
                        Event::DescribedAssembly(
                            attempt,
                            key.to_vec(),
                            digest,
                            fetch,
                            assembly,
                            description,
                        )
                    } else {
                        Event::Assembled(attempt, key.to_vec(), digest, fetch, assembly)
                    };
                    match publish {
                        Some(publish) => held.push((attempt, event, publish)),
                        None => events.push(event),
                    }
                }
                admit::Note::Failed(_, _, why) => {
                    let worker = self.workers.remove(&attempt).expect("active worker");
                    if !worker.held {
                        events.push(Event::AdmissionFailed(attempt, why));
                    }
                }
            }
        }
        Notes {
            events,
            reserved,
            held,
        }
    }

    pub(super) fn pump(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        for (&attempt, worker) in &mut self.workers {
            for (keys, last) in worker.pump() {
                events.push(Event::Need(attempt, keys, last));
            }
        }
        events
    }

    pub(super) fn backlogged(&self) -> bool {
        self.workers.values().any(|w| {
            w.conn
                .as_ref()
                .is_some_and(|c| c.output.len() > session::MAX_FRAME)
        })
    }

    pub(super) fn watch(&mut self) -> io::Result<()> {
        for worker in self.workers.values_mut() {
            if let Some(conn) = &mut worker.conn {
                conn.watch()?;
            }
        }
        Ok(())
    }
}

impl<I: super::Images> super::Launcher<I> {
    pub(crate) fn admit_with(&mut self, mut admission: Admission) -> io::Result<()> {
        admission.protected = self.supervisor.protected.clone();
        self.admitting = Some(Admissions::new(&self.poll, admission)?);
        Ok(())
    }
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn admit(
        &mut self,
        group: Group,
        attempt: Attempt,
        input: Input,
        approvals: Approvals,
        deadline_ms: u64,
    ) {
        let policy_dir = match self.groups.policy_dir(&group.name) {
            Ok(dir) => dir,
            Err(why) => {
                self.emit(invalid(attempt, why));
                return;
            }
        };
        let failed = match &mut self.admitting {
            None => Some(invalid(attempt, "the launcher has no code store")),
            Some(admitting) => admitting.admit(
                &self.poll,
                self.supervisor.group_admit_state(&group),
                group,
                attempt,
                input,
                approvals,
                policy_dir,
                deadline_ms,
            ),
        };
        self.session.extend(failed);
    }

    pub(super) fn admit_data(&mut self, attempt: Attempt, bytes: &[u8]) {
        let failed = match &mut self.admitting {
            None => Some(invalid(attempt, "the launcher has no code store")),
            Some(admitting) => admitting.data(attempt, bytes),
        };
        self.session.extend(failed);
    }

    pub(super) fn admit_end(&mut self, attempt: Attempt) {
        let failed = match &mut self.admitting {
            None => Some(invalid(attempt, "unknown attempt")),
            Some(admitting) => admitting.end(attempt),
        };
        self.session.extend(failed);
    }

    pub(super) fn assemble(
        &mut self,
        attempt: Attempt,
        prefix: Option<session::CodePrefix>,
        describe: bool,
    ) {
        let failed = match &mut self.admitting {
            None => Some(invalid(attempt, "the attempt is not admitted")),
            Some(admitting) => admitting.assemble(attempt, prefix, describe),
        };
        self.session.extend(failed);
    }
}
