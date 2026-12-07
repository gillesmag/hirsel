//! The code publisher: on a host with a code prefix, the helper `code_publish` puts an
//! assembled release's closure at the prefix, and the launcher answers the assembly only
//! after it exits 0 (launch.md "Durable publication"). It holds the seat's bucket rights,
//! the job on standard input, and the code store read-only at descriptor 8.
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

/// The most of the helper's reason a `CodeMissing` carries.
const WHY_BYTES: u64 = 4096;

/// An assembled release's publish to the Fleet's code prefix: the seat, the recipe R, the
/// `code_publish` job or why it could not be built, and the attempt's deadline.
pub(super) struct Publish {
    seat: Seat,
    recipe: Vec<u8>,
    job: Result<Vec<u8>, String>,
    deadline: Instant,
}

/// With a code prefix, the publish of `record`'s closure that its answer waits on.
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
    /// Apply the workers' notes; an assembled record is its attempt's reservation.
    pub(super) fn notes(&mut self) {
        let events = self.apply_admission_notes();
        self.session.extend(events);
    }

    /// The workers' answers. One held for the code prefix waits on its publish; a publish
    /// that cannot start answers `CodeMissing` now and ends the attempt's reservation.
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

    /// The answers of the publishes that ended.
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

/// The publishes in flight, by attempt.
pub(super) struct Publications {
    state: PathBuf,
    running: BTreeMap<Attempt, Running>,
}

/// The publish of attempt `a` failed: its `CodeMissing` answer.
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

    /// Publish `publish`'s closure for `attempt` and hold its answer `held` until the helper
    /// exits. `Err` is the attempt's `CodeMissing` answer now.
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

    /// Until the first publish deadline.
    pub(super) fn timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        self.running
            .values()
            .map(|job| job.deadline.saturating_duration_since(now))
            .min()
    }

    /// The answers of the publishes that ended: each held answer after exit 0, otherwise
    /// `CodeMissing`, whose attempt's reservation the loop releases (the second list).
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

    /// End `attempt`'s publish without an answer: the Catalog released it.
    pub(super) fn cancel(&mut self, attempt: Attempt) {
        if let Some(job) = self.running.remove(&attempt) {
            job.kill();
        }
    }

    /// End every publish: a new session ends the old one's attempts.
    pub(super) fn clear(&mut self) {
        for job in std::mem::take(&mut self.running).into_values() {
            job.kill();
        }
    }
}

/// What the helper printed as its reason, if anything.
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

/// Run `code_publish` once to completion for `job` under `seat` and `material`
/// (used by `hirsel fleet bucket` while the launcher is stopped).
pub(crate) fn publish_once(
    state: &Path,
    seat: &Seat,
    material: hirsel_core_net::host_envelope::PrivateBytes,
    job: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    let poll = Readiness::new()?;
    let (process, exit, delivery, mut out) = spawn_with_rights(state, &poll, job, |resolver| {
        super::seat::seat_records(
            [&seat.endpoint, &seat.region, &seat.bucket, &seat.prefix],
            crate::sealed_store::FLEET_WORKER,
            material,
            resolver,
        )
    })?;
    let mut delivery = Some(delivery);
    let deadline = Instant::now() + timeout;
    let mut events = [ReadyEvent::EMPTY; 8];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let count = poll.wait(Some(left), &mut events)?;
        let fired = &events[..count];
        if let Some(d) = delivery.as_mut()
            && d.watch.fired(fired)
        {
            match d.send() {
                Ok(false) => {}
                Ok(true) => delivery = None,
                Err(error) => {
                    delivery = None;
                    let _ = process.signal(libc::SIGKILL);
                    let _ = wait_pid(process.pid());
                    return Err(error);
                }
            }
        }
        if exit.fired(fired) {
            let status = wait_pid(process.pid())?;
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(reason(&mut out).unwrap_or_else(|| {
                    format!("code_publish ended with {status}")
                })))
            };
        }
        if Instant::now() >= deadline {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "code_publish timed out while publishing the closure",
            ));
        }
    }
}

/// The publish timeout for `hirsel fleet bucket` cutover (same default as
/// `host.operator.admission_ms`).
const CUTOVER_PUBLISH_TIMEOUT_MS: u64 = 600_000;

/// Every kept assembly (current, retained and the class templates a group hubs) across the
/// founder's Directory groups, once each, in inventory order.
fn kept_assemblies(rows: &[crate::operator::BucketSource]) -> io::Result<Vec<[u8; 32]>> {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    for row in rows {
        for raw in std::iter::once(&row.assembly)
            .chain(&row.retained)
            .chain(&row.templates)
        {
            let id: [u8; 32] = raw.as_slice().try_into().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid kept assembly identity for {}", row.group.name),
                )
            })?;
            if seen.insert(id) {
                ordered.push(id);
            }
        }
    }
    Ok(ordered)
}

/// Put the closure of every kept assembly and class template in `rows` at the Fleet code
/// prefix (`seat`) before `hirsel fleet bucket` commits the cutover; `fleet-commit` refuses
/// an inventory whose templates changed since. A failed publish stops before
/// `fleet-commit` and leaves the Directory groups authoritative.
pub(crate) fn publish_bucket_sources(
    state: &Path,
    seat: &Seat,
    material: &hirsel_core_net::host_envelope::PrivateBytes,
    rows: &[crate::operator::BucketSource],
) -> io::Result<()> {
    let assemblies = kept_assemblies(rows)?;
    if assemblies.is_empty() {
        return Ok(());
    }
    let records = Records::open(&state.join("objects"))?;
    let code = CodeStore::new(state.join("code"));
    let timeout = Duration::from_millis(CUTOVER_PUBLISH_TIMEOUT_MS);
    let mut prior: Vec<Vec<u8>> = Vec::new();
    for id in assemblies {
        let record = records.assembly(hirsel_core_ids::ContentHash(id))?;
        let job =
            super::code_job::job(&records, &code, &record, &prior, CUTOVER_PUBLISH_TIMEOUT_MS)?;
        publish_once(
            state,
            seat,
            hirsel_core_net::host_envelope::PrivateBytes::new(material.to_vec()),
            &job,
            timeout,
        )?;
        prior.push(id.to_vec());
        if prior.len() > 2 {
            prior.remove(0);
        }
    }
    Ok(())
}

impl Drop for Publications {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::kept_assemblies;

    fn source(
        name: &str,
        current: Vec<u8>,
        retained: Vec<Vec<u8>>,
        templates: Vec<Vec<u8>>,
    ) -> crate::operator::BucketSource {
        crate::operator::BucketSource {
            group: crate::launcher::session::Group {
                name: name.into(),
                incarnation: 1,
            },
            parent: crate::operator::CatalogStore { hi: 1, lo: 2 },
            activation: 1,
            assembly: current,
            retained,
            templates,
        }
    }

    /// bug: The cutover publish set held only group assemblies, so a class template no
    /// child runs yet was never put at the code prefix, and a child launched under the
    /// Bucket could not fetch it.
    /// oracle: fleet.md FLT-6: every release a host may launch after cutover is published
    /// before `fleet-commit`. A Hub row's fixed image `d` and open template `e` follow its
    /// own assembly, each once.
    #[test]
    fn kept_assemblies_include_class_templates() {
        let a = [1u8; 32];
        let d = [4u8; 32];
        let e = [5u8; 32];
        let rows = vec![source(
            "hub",
            a.to_vec(),
            vec![],
            vec![d.to_vec(), e.to_vec(), a.to_vec()],
        )];
        assert_eq!(kept_assemblies(&rows).unwrap(), vec![a, d, e]);
        let bad = vec![source("hub", a.to_vec(), vec![], vec![vec![9u8; 3]])];
        assert!(kept_assemblies(&bad).is_err());
    }

    #[test]
    fn kept_assemblies_collects_current_and_retained_once() {
        let row = |name: &str, current: Vec<u8>, retained: Vec<Vec<u8>>| {
            source(name, current, retained, vec![])
        };
        let a = [1u8; 32];
        let b = [2u8; 32];
        let c = [3u8; 32];
        let rows = vec![
            row("one", a.to_vec(), vec![b.to_vec()]),
            row("two", b.to_vec(), vec![c.to_vec(), a.to_vec()]),
        ];
        assert_eq!(kept_assemblies(&rows).unwrap(), vec![a, b, c]);
        let bad = vec![row("bad", vec![1, 2, 3], vec![])];
        assert!(kept_assemblies(&bad).is_err());
    }
}
