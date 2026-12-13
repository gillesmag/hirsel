use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::admitting;
use super::objects::Records;
use super::ready::{Readiness, ReadyEvent, Watch};
use super::seat::Credentials;
use super::secret_rights::SecretDelivery;
use super::session::{Attempt, CodePrefix, Event, Failure, Seat};
use super::spawn::layout::Publisher;
use super::supervision::Collection;
use super::{Images, Launcher, above_launch_slots, spawn, wait_pid};
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_driver::code_store::CodeStore;

const WHY_BYTES: u64 = 4096;

pub(super) struct Publish {
    seat: Seat,
    recipe: Vec<u8>,
    job: Result<Vec<u8>, String>,
    deadline: Instant,
}

pub(super) fn publication(
    records: &Records,
    code: &CodeStore,
    prefix: Option<&CodePrefix>,
    record: &AssemblyRecord,
    deadline: Instant,
) -> Option<Publish> {
    let prefix = prefix?;
    let left = deadline
        .saturating_duration_since(Instant::now())
        .as_millis();
    let job = super::code_job::job(
        records,
        code,
        record,
        &prefix.prior,
        u64::try_from(left).unwrap_or(u64::MAX),
    )
    .map_err(|e| format!("the code job: {e}"));
    Some(Publish {
        seat: prefix.seat.clone(),
        recipe: record.recipe.0.to_vec(),
        job,
        deadline,
    })
}

impl<I: Images> Launcher<I> {
    pub(super) fn notes(&mut self) {
        let events = self.apply_admission_notes();
        self.session.extend(events);
    }

    pub(super) fn apply_admission_notes(&mut self) -> Vec<Event> {
        let Some(admitting) = &mut self.admitting else {
            return Vec::new();
        };
        let admitting::Notes {
            mut events,
            reserved,
            held,
        } = admitting.notes();
        for (attempt, key) in reserved {
            self.objects.reserve(attempt, BTreeSet::from([key]));
        }
        for (attempt, answer, publish) in held {
            let started = self.publications.start(
                &self.poll,
                attempt,
                answer,
                publish,
                self.supervisor.bucket.as_ref(),
            );
            if let Err(failed) = started {
                events.push(failed);
                self.collection(Collection::Release(attempt));
            }
        }
        events
    }

    pub(super) fn turn_publications(&mut self, events: &[ReadyEvent]) {
        let (answers, failed) = self.publications.turn(events);
        for attempt in failed {
            self.collection(Collection::Release(attempt));
        }
        self.session.extend(answers);
    }
}

struct Running {
    recipe: Vec<u8>,
    held: Event,
    deadline: Instant,
    process: spawn::Spawned,
    exit: Watch,
    delivery: Option<SecretDelivery>,
    out: File,
}

impl Running {
    fn kill(&self) {
        let _ = self.process.signal(libc::SIGKILL);
        let _ = wait_pid(self.process.pid());
    }
}

pub(super) struct Publications {
    state: PathBuf,
    running: BTreeMap<Attempt, Running>,
}

fn missing(a: Attempt, recipe: Vec<u8>, why: String) -> Event {
    Event::AdmissionFailed(a, Failure::CodeMissing(recipe, why))
}

impl Publications {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            state: state.into(),
            running: BTreeMap::new(),
        }
    }

    pub(super) fn start(
        &mut self,
        poll: &Readiness,
        attempt: Attempt,
        held: Event,
        publish: Publish,
        credentials: Option<&Credentials>,
    ) -> Result<(), Event> {
        let Publish {
            seat,
            recipe,
            job,
            deadline,
        } = publish;
        let started = job.and_then(|job| {
            if Instant::now() >= deadline {
                return Err("the attempt's deadline passed before the publish".into());
            }
            self.spawn(poll, &seat, &job, credentials)
                .map_err(|e| format!("cannot start code_publish: {e}"))
        });
        match started {
            Ok((process, exit, delivery, out)) => {
                self.running.insert(
                    attempt,
                    Running {
                        recipe,
                        held,
                        deadline,
                        process,
                        exit,
                        delivery: Some(delivery),
                        out,
                    },
                );
                Ok(())
            }
            Err(why) => Err(missing(attempt, recipe, why)),
        }
    }

    fn spawn(
        &self,
        poll: &Readiness,
        seat: &Seat,
        job: &[u8],
        credentials: Option<&Credentials>,
    ) -> io::Result<(spawn::Spawned, Watch, SecretDelivery, File)> {
        spawn_with_rights(&self.state, poll, job, |resolver| {
            super::seat::bucket_rights(seat, credentials, resolver, &self.state)
        })
    }

    pub(super) fn timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        self.running
            .values()
            .map(|job| job.deadline.saturating_duration_since(now))
            .min()
    }

    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> (Vec<Event>, Vec<Attempt>) {
        let now = Instant::now();
        let mut ended = Vec::new();
        for (&attempt, job) in &mut self.running {
            if let Some(delivery) = job.delivery.as_mut()
                && delivery.watch.fired(events)
            {
                match delivery.send() {
                    Ok(false) => {}
                    Ok(true) => job.delivery = None,
                    Err(_) => {
                        job.delivery = None;
                        let _ = job.process.signal(libc::SIGKILL);
                    }
                }
            }
            if job.exit.fired(events) {
                ended.push((
                    attempt,
                    match wait_pid(job.process.pid()) {
                        Ok(status) if status.success() => None,
                        Ok(status) => Some(
                            reason(&mut job.out)
                                .unwrap_or_else(|| format!("code_publish ended with {status}")),
                        ),
                        Err(error) => Some(format!("waiting for code_publish: {error}")),
                    },
                ));
            } else if now >= job.deadline {
                job.kill();
                ended.push((
                    attempt,
                    Some("the attempt's deadline passed while publishing the closure".into()),
                ));
            }
        }
        let mut answers = Vec::new();
        let mut failed = Vec::new();
        for (attempt, why) in ended {
            let Some(job) = self.running.remove(&attempt) else {
                continue;
            };
            match why {
                None => answers.push(job.held),
                Some(why) => {
                    answers.push(missing(attempt, job.recipe, why));
                    failed.push(attempt);
                }
            }
        }
        (answers, failed)
    }

    pub(super) fn cancel(&mut self, attempt: Attempt) {
        if let Some(job) = self.running.remove(&attempt) {
            job.kill();
        }
    }

    pub(super) fn clear(&mut self) {
        for job in std::mem::take(&mut self.running).into_values() {
            job.kill();
        }
    }
}

fn reason(out: &mut File) -> Option<String> {
    let mut bytes = Vec::new();
    out.rewind().ok()?;
    out.take(WHY_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn spawn_with_rights(
    state: &Path,
    poll: &Readiness,
    job: &[u8],
    rights: impl FnOnce(
        &mut hirsel_launch::resolver::Ceiling,
    ) -> io::Result<Vec<hirsel_core_net::secret_rights::SecretRight>>,
) -> io::Result<(spawn::Spawned, Watch, SecretDelivery, File)> {
    let program = crate::operator_cli::installed("code_publish")
        .map_err(|e| io::Error::other(e.to_string()))?;
    let mut services = hirsel_launch::services(&program)?;
    let records = rights(&mut services.resolver)?;
    let mut command = super::seat_erasure::command(&program, &services)?;
    let mut input = tempfile::tempfile()?;
    input.write_all(job)?;
    input.rewind()?;
    let out = tempfile::tempfile()?;
    let null = File::options().write(true).open("/dev/null")?;
    let code = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(state.join("code"))?;
    let mut slots = vec![
        (above_launch_slots(input.as_raw_fd())?, Publisher::Stdin),
        (above_launch_slots(out.as_raw_fd())?, Publisher::Stdout),
        (above_launch_slots(null.as_raw_fd())?, Publisher::Stderr),
        (above_launch_slots(code.as_raw_fd())?, Publisher::Code),
    ];
    if services.resolver.needed() {
        let channel = services.resolver.start(&mut command, None)?;
        slots.push((
            above_launch_slots(channel.as_raw_fd())?,
            Publisher::Resolver,
        ));
    }
    let mut delivery =
        SecretDelivery::prepare(poll, &mut command, &mut slots, Publisher::Secrets, &records)?;
    delivery.watch.set(super::ready::WRITE)?;
    let process = spawn::start(&command, state, slots, None, false)?;
    match poll.watch_exit(&process) {
        Ok(exit) => Ok((process, exit, delivery, out)),
        Err(error) => {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
            Err(error)
        }
    }
}
