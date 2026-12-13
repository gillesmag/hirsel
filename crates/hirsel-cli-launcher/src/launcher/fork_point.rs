use super::super::{
    journal::Journal,
    secret_rights::SecretDelivery,
    session::{BucketFounderRequest, Child, CutFounderRequest, ForkPointRequest, Seat, Writer},
    spawn::layout::{BucketFounder, Destination, ForkReader},
};
use super::*;
use hirsel_core_driver::code_store::{CodeStore, ObjectKind};
use hirsel_core_ids::{ContentHash, hex};
use hirsel_core_net::secret_rights::{
    FLEET_SEAT, FORK_CODE_LINK, FORK_PLACE_LINK, SecretRight, label,
};
use sha2::{Digest, Sha256};
use std::os::unix::net::UnixStream;

pub(super) struct Reading {
    pub(super) delivery: Option<SecretDelivery>,
    pub(super) digest: [u8; 32],
    pub(super) founding: Option<u64>,
}

pub(super) enum FounderSource {
    Place(u64),
    Cut(String),
}

pub(super) struct FounderTask {
    source: FounderSource,
    attempt: Attempt,
    generation: u64,
    place: u64,
    tenant: String,
    image: Vec<u8>,
    job: Vec<u8>,
    pool: String,
}

pub(super) enum Dispatch {
    Read(ForkPointRequest),
    Found(FounderTask),
}

impl Dispatch {
    fn attempt(&self) -> Attempt {
        match self {
            Self::Read(job) => job.attempt,
            Self::Found(job) => job.attempt,
        }
    }

    fn generation(&self) -> u64 {
        match self {
            Self::Read(job) => job.generation,
            Self::Found(job) => job.generation,
        }
    }

    fn place(&self) -> u64 {
        match self {
            Self::Read(job) => job.place,
            Self::Found(job) => job.place,
        }
    }

    fn tenant(&self) -> &str {
        match self {
            Self::Read(job) => &job.tenant,
            Self::Found(job) => &job.tenant,
        }
    }

    fn job(&self) -> &[u8] {
        match self {
            Self::Read(job) => &job.selection,
            Self::Found(job) => &job.job,
        }
    }

    fn reads_code(&self) -> bool {
        matches!(self, Self::Read(_)) || matches!(self, Self::Found(job) if job.place == 0)
    }

    fn answer(&self, answer: Vec<u8>) -> Event {
        match self {
            Self::Read(job) => Event::ForkPointRead(job.attempt, job.generation, answer),
            Self::Found(job) => {
                Event::BucketForkFounded(job.attempt, job.generation, job.place, answer)
            }
        }
    }
}

pub(super) struct Pending {
    transfer: u64,
    home: Seat,
    links: Vec<UnixStream>,
    dispatch: Dispatch,
}

fn unsupported(dispatch: &[u8]) -> Vec<u8> {
    Sha256::digest(dispatch).to_vec()
}

// The first 24 bytes of runner.BucketFounderJob are the attempt and the job generation.
fn names_job(job: &[u8], attempt: &Attempt, target: &Group) -> bool {
    job.starts_with(&attempt.bytes())
        && job.get(16..24) == Some(target.incarnation.to_le_bytes().as_slice())
}

fn closure(state: &Path, image: &[u8]) -> io::Result<Vec<String>> {
    let identity = ContentHash(
        image
            .try_into()
            .map_err(|_| malformed("fork source assembly"))?,
    );
    let record =
        super::super::objects::Records::read_only(&state.join("objects"))?.assembly(identity)?;
    let recipe = record.read_recipe(&CodeStore::new(state.join("code")))?;
    let mut keys = vec![format!("recipe/{}", hex::encode(&record.recipe.0))];
    for (kind, member) in super::super::code_job::members(&recipe) {
        let name = match kind {
            ObjectKind::Body => "body",
            ObjectKind::Group => "group",
            ObjectKind::Annex => "annex",
            ObjectKind::Value => "value",
            ObjectKind::ForeignArchive => "archive",
            ObjectKind::Recipe => "recipe",
        };
        keys.push(format!("{name}/{}", hex::encode(&member.hash.0)));
    }
    Ok(keys)
}

impl<I: super::super::Images> super::super::Launcher<I> {
    pub(in crate::launcher) fn drain_fork_reader(
        &mut self,
        source: Option<Child>,
        target: Group,
        attempt: Attempt,
        generation: u64,
    ) {
        if generation != 0
            && class_tag(&target).is_ok()
            && source.as_ref().is_none_or(|holder| {
                matches!(holder.role, super::super::session::Role::Serving(_))
                    && holder.group.name != target.name
                    && class_tag(&holder.group).ok() == class_tag(&target).ok()
            })
            && birth_attempt(&target) == attempt.bytes()
            && !self.forks.busy()
            && let Ok((forks, _lease)) = worker_lease(&self.forks.state)
            && remove_founder_scratch(&forks, &attempt).is_ok()
        {
            self.emit(Event::ForkReaped(source, target, attempt, generation));
        }
    }

    pub(in crate::launcher) fn found_bucket_fork(&mut self, job: BucketFounderRequest) {
        let scoped = matches!(job.source.role, super::super::session::Role::Serving(_))
            && job.source.group.name != job.target.name
            && class_tag(&job.source.group)
                .is_ok_and(|tag| class_tag(&job.target).ok() == Some(tag))
            && job.generation != 0
            && job.parent != 0
            && birth_attempt(&job.target) == job.attempt.bytes()
            && names_job(&job.job, &job.attempt, &job.target)
            && if job.place == 0 {
                job.keys.is_empty() && self.supervisor.serves_fork_source(&job.source, job.parent)
            } else {
                job.place != job.parent && !job.keys.is_empty()
            };
        let task = FounderTask {
            source: FounderSource::Place(job.parent),
            attempt: job.attempt,
            generation: job.generation,
            place: job.place,
            tenant: job.tenant,
            image: job.image,
            job: job.job,
            pool: job.pool,
        };
        self.offer_fork(Dispatch::Found(task), scoped);
    }

    pub(in crate::launcher) fn found_cut_fork(&mut self, job: CutFounderRequest) {
        let scoped = job.generation != 0
            && class_tag(&job.target).is_ok()
            && birth_attempt(&job.target) == job.attempt.bytes()
            && names_job(&job.job, &job.attempt, &job.target)
            && if job.place == 0 {
                job.keys.is_empty() && !job.pool.is_empty() && !job.cut.is_empty()
            } else {
                !job.keys.is_empty() && job.pool.is_empty() && job.cut.is_empty()
            };
        let task = FounderTask {
            source: FounderSource::Cut(job.cut),
            attempt: job.attempt,
            generation: job.generation,
            place: job.place,
            tenant: job.tenant,
            image: job.image,
            job: job.job,
            pool: job.pool,
        };
        self.offer_fork(Dispatch::Found(task), scoped);
    }

    pub(in crate::launcher) fn read_fork_point(&mut self, job: ForkPointRequest) {
        let scoped = self.supervisor.serves_fork_source(&job.source, job.place)
            && job.source.group.name != job.target.name
            && class_tag(&job.source.group)
                .is_ok_and(|tag| class_tag(&job.target).ok() == Some(tag))
            && job.generation != 0
            && birth_attempt(&job.target) == job.attempt.bytes()
            && job.selection.starts_with(&job.attempt.bytes())
            && job.selection.get(16..24) == Some(job.target.incarnation.to_le_bytes().as_slice());
        self.offer_fork(Dispatch::Read(job), scoped);
    }

    fn offer_fork(&mut self, dispatch: Dispatch, scoped: bool) {
        if !scoped {
            return self.emit(dispatch.answer(Vec::new()));
        }
        if crate::operator_cli::store_process::is_recording_or_replaying()
            || self.supervisor.bucket.is_none()
            || !self.journal.enabled()
            || self.forks.foreign_custody(dispatch.tenant())
        {
            return self.emit(dispatch.answer(unsupported(dispatch.job())));
        }
        match self.forks.offer(&mut self.journal, dispatch) {
            Ok(offered) => self.emit(offered),
            Err(dispatch) => self.emit(dispatch.answer(Vec::new())),
        }
    }

    pub(in crate::launcher) fn fork_link_decision(
        &mut self,
        transfer: u64,
        attempt: Attempt,
        generation: u64,
        refused: Option<String>,
    ) {
        let Some(pending) = self.forks.pending.take_if(|p| {
            p.transfer == transfer
                && p.dispatch.attempt() == attempt
                && p.dispatch.generation() == generation
        }) else {
            return;
        };
        if refused.is_none() && self.forks.start_linked(&self.poll, &pending).is_ok() {
            return;
        }
        self.emit(pending.dispatch.answer(Vec::new()));
    }

    pub(in crate::launcher) fn end_fork_offer(&mut self) {
        if let Some(pending) = self.forks.pending.take() {
            self.emit(pending.dispatch.answer(Vec::new()));
        }
    }
}

fn remove_founder_scratch(forks: &File, attempt: &Attempt) -> io::Result<()> {
    use std::ffi::OsStr;
    let key = hex::encode(&attempt.bytes());
    super::super::group_dir::remove_entry(forks.as_fd(), OsStr::new(&format!("bucket-{key}")))?;
    forks.sync_all()
}

impl DirectoryForks {
    fn foreign_custody(&self, tenant: &str) -> bool {
        crate::operator_cli::store_custody::read_custody_record(&self.state)
            .is_ok_and(|custody| custody.tenant != tenant)
    }

    fn offer(&mut self, journal: &mut Journal, dispatch: Dispatch) -> Result<Event, Dispatch> {
        if self.busy() {
            return Err(dispatch);
        }
        let closure = if dispatch.reads_code() {
            let image = match &dispatch {
                Dispatch::Read(job) => &job.image,
                Dispatch::Found(job) => &job.image,
            };
            match closure(&self.state, image) {
                Ok(names) if !names.is_empty() => names,
                _ => return Err(dispatch),
            }
        } else {
            Vec::new()
        };
        let links = if closure.is_empty() { 1 } else { 2 };
        let Ok((home, transfer, links)) = journal.offer_fork(links) else {
            return Err(dispatch);
        };
        let offered = Event::ForkLinkOffered(
            transfer,
            dispatch.attempt(),
            dispatch.generation(),
            dispatch.place(),
            closure,
        );
        self.pending = Some(Pending {
            transfer,
            home,
            links,
            dispatch,
        });
        Ok(offered)
    }

    fn start_linked(&mut self, poll: &Readiness, pending: &Pending) -> io::Result<()> {
        match &pending.dispatch {
            Dispatch::Read(job) => self.start_reader(poll, &pending.home, &pending.links, job),
            Dispatch::Found(job) => self.start_founder(poll, &pending.home, &pending.links, job),
        }
    }

    fn start_founder(
        &mut self,
        poll: &Readiness,
        home: &Seat,
        links: &[UnixStream],
        job: &FounderTask,
    ) -> io::Result<()> {
        let custody = crate::operator_cli::store_custody::read_custody_record(&self.state)?;
        if custody.tenant != job.tenant {
            return Err(malformed("fork founder custody tenant"));
        }
        let signer =
            hex::decode(&custody.signer).ok_or_else(|| malformed("fork checkpoint signer"))?;
        let (forks, lease) = worker_lease(&self.state)?;
        let key = hex::encode(&job.attempt.bytes());
        let scratch = private_child(&forks, &format!("bucket-{key}"))?;
        let program = crate::operator_cli::installed("found_fork_bucket")
            .map_err(|e| io::Error::other(e.to_string()))?;
        let services = hirsel_launch::services(&program)?;
        let parent = match &job.source {
            FounderSource::Place(place) => format!("{}place/{place}/", home.prefix),
            FounderSource::Cut(root) => root.clone(),
        };
        let seated = if job.place == 0 {
            parent.clone()
        } else {
            format!("{}place/{}/", home.prefix, job.place)
        };
        let mut command = super::super::seat_erasure::command(&program, &services)?;
        let mut header = Writer::default();
        for field in [
            signer.as_slice(),
            custody.deployment.as_bytes(),
            job.tenant.as_bytes(),
            parent.as_bytes(),
            format!("{}code/", home.prefix).as_bytes(),
            job.pool.as_bytes(),
        ] {
            header.bytes(field)
        }
        let mut input = tempfile::tempfile()?;
        input.write_all(&header.0)?;
        input.write_all(&job.job)?;
        input.rewind()?;
        let out = tempfile::tempfile()?;
        let null = File::options().write(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(input.as_raw_fd())?, BucketFounder::Stdin),
            (above_launch_slots(out.as_raw_fd())?, BucketFounder::Stdout),
            (above_launch_slots(null.as_raw_fd())?, BucketFounder::Stderr),
            (
                above_launch_slots(scratch.as_raw_fd())?,
                BucketFounder::Scratch,
            ),
            (above_launch_slots(lease.as_raw_fd())?, BucketFounder::Lease),
        ];
        let mut rights = super::super::seat::fork_coordinates(home, &seated);
        let targets = if job.place == 0 {
            vec![BucketFounder::Place, BucketFounder::Code]
        } else {
            vec![BucketFounder::Place]
        };
        push_links(links, &targets, &mut slots, &mut rights)?;
        let mut delivery = SecretDelivery::prepare(
            poll,
            &mut command,
            &mut slots,
            BucketFounder::Secrets,
            &rights,
        )?;
        delivery.watch.set(super::super::ready::WRITE)?;
        let child = spawn::start(&command, &self.state, slots, None, false)?;
        let exit = match poll.watch_exit(&child) {
            Ok(exit) => exit,
            Err(e) => {
                let _ = child.signal(libc::SIGKILL);
                let _ = wait_pid(child.pid());
                return Err(e);
            }
        };
        self.running = Some(Running {
            target: None,
            _lease: lease,
            child,
            exit,
            out,
            attempt: job.attempt,
            generation: job.generation,
            reading: Some(Reading {
                delivery: Some(delivery),
                digest: Sha256::digest(&job.job).into(),
                founding: Some(job.place),
            }),
        });
        Ok(())
    }

    fn start_reader(
        &mut self,
        poll: &Readiness,
        home: &Seat,
        links: &[UnixStream],
        job: &ForkPointRequest,
    ) -> io::Result<()> {
        let custody = crate::operator_cli::store_custody::read_custody_record(&self.state)?;
        if custody.tenant != job.tenant {
            return Err(malformed("fork source custody tenant"));
        }
        let signer =
            hex::decode(&custody.signer).ok_or_else(|| malformed("fork checkpoint signer"))?;
        let (_, lease) = worker_lease(&self.state)?;
        let program = crate::operator_cli::installed("read_fork_point")
            .map_err(|e| io::Error::other(e.to_string()))?;
        let services = hirsel_launch::services(&program)?;
        let prefix = format!("{}place/{}/", home.prefix, job.place);
        let mut command = super::super::seat_erasure::command(&program, &services)?;
        let mut header = Writer::default();
        for field in [
            signer.as_slice(),
            custody.deployment.as_bytes(),
            job.tenant.as_bytes(),
            format!("{}code/", home.prefix).as_bytes(),
            job.pool.as_bytes(),
        ] {
            header.bytes(field)
        }
        let mut input = tempfile::tempfile()?;
        input.write_all(&header.0)?;
        input.write_all(&job.selection)?;
        input.rewind()?;
        let out = tempfile::tempfile()?;
        let null = File::options().write(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(input.as_raw_fd())?, ForkReader::Stdin),
            (above_launch_slots(out.as_raw_fd())?, ForkReader::Stdout),
            (above_launch_slots(null.as_raw_fd())?, ForkReader::Stderr),
            (above_launch_slots(lease.as_raw_fd())?, ForkReader::Lease),
        ];
        let mut rights = super::super::seat::fork_coordinates(home, &prefix);
        push_links(
            links,
            &[ForkReader::Place, ForkReader::Code],
            &mut slots,
            &mut rights,
        )?;
        let mut delivery =
            SecretDelivery::prepare(poll, &mut command, &mut slots, ForkReader::Secrets, &rights)?;
        delivery.watch.set(super::super::ready::WRITE)?;
        let child = spawn::start(&command, &self.state, slots, None, false)?;
        let exit = match poll.watch_exit(&child) {
            Ok(exit) => exit,
            Err(e) => {
                let _ = child.signal(libc::SIGKILL);
                let _ = wait_pid(child.pid());
                return Err(e);
            }
        };
        self.running = Some(Running {
            target: None,
            _lease: lease,
            child,
            exit,
            out,
            attempt: job.attempt,
            generation: job.generation,
            reading: Some(Reading {
                delivery: Some(delivery),
                digest: Sha256::digest(&job.selection).into(),
                founding: None,
            }),
        });
        Ok(())
    }
}

fn push_links<D: Destination>(
    links: &[UnixStream],
    targets: &[D],
    slots: &mut Vec<(std::os::fd::OwnedFd, D)>,
    rights: &mut Vec<SecretRight>,
) -> io::Result<()> {
    if links.len() != targets.len() {
        return Err(malformed("fork link count"));
    }
    for ((link, target), field) in links
        .iter()
        .zip(targets)
        .zip([FORK_PLACE_LINK, FORK_CODE_LINK])
    {
        slots.push((above_launch_slots(link.as_raw_fd())?, *target));
        rights.push(SecretRight {
            label: label(FLEET_SEAT, field),
            policy: "fd".into(),
            material: target.number().to_string().into_bytes().into(),
        });
    }
    Ok(())
}
