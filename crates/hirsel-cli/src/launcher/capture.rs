//! A targeted start owns its raw tape until exit. Only its sealed file crosses the session.
use super::ready::{READ, Readiness, ReadyEvent, Watch};
use super::session::{Attempt, Event, Launch, Mode, Recording, Refusal};
use super::{Images, Launcher, admit, pipe};
use crate::tape_cli;
use hirsel_core_ids::ContentHash;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

struct Raw {
    directory: tempfile::TempDir,
    id: Vec<u8>,
    assembly: ContentHash,
    image: ContentHash,
}

impl Raw {
    fn seal(self) -> io::Result<File> {
        let path = self.directory.path().join("run");
        let file = File::open(path)?;
        let (index, header) =
            hirsel_tape_format::Index::open(|at, buf: &mut [u8]| file.read_at(buf, at))
                .map_err(tape_cli::block_error)?;
        let (launch, managed, _) =
            hirsel_tape_format::launch::read_launch(&header.arg, header.revision)
                .map_err(|_| io::Error::other("invalid capture launch"))?;
        if !managed
            || !index.is_complete()
            || !matches!(header.kind, hirsel_tape_format::TapeKind::Run(_))
            || self.id != header.tape_id
            || launch.digest() != self.image.0
        {
            return Err(io::Error::other("incomplete or mismatched serving tape"));
        }
        let output = self.directory.path().join("sealed");
        tape_cli::portable::seal(file, &output, Some(self.assembly))?;
        File::open(output)
    }
}

enum State {
    Recording(Raw),
    Sealing(u64),
    Sending(File),
}

pub(super) struct Captures {
    session: u64,
    scratch: PathBuf,
    active: BTreeMap<Attempt, State>,
    sender: mpsc::Sender<(u64, Attempt, io::Result<File>)>,
    replies: mpsc::Receiver<(u64, Attempt, io::Result<File>)>,
    watch: Watch,
    wake: File,
    waker: Arc<File>,
}

impl Captures {
    pub(super) fn new(poll: &Readiness, scratch: PathBuf) -> io::Result<Self> {
        let (wake, write) = pipe()?;
        let watch = poll.watch(wake.as_raw_fd(), READ)?;
        let (sender, replies) = mpsc::channel();
        Ok(Self {
            session: 0,
            scratch,
            active: BTreeMap::new(),
            sender,
            replies,
            wake,
            waker: admit::waker(write)?,
            watch,
        })
    }

    pub(super) fn clear(&mut self) {
        self.session += 1;
        self.active.clear();
    }
    pub(super) fn forget(&mut self, a: Attempt) {
        self.active.remove(&a);
    }

    pub(super) fn read(&mut self, a: Attempt, offset: u64, limit: u64) -> Option<Event> {
        let failure = |why: io::Error| Event::CaptureFailed(a, why.to_string());
        if limit == 0 {
            return Some(failure(io::Error::other("empty capture window")));
        }
        match self.active.remove(&a) {
            Some(State::Recording(raw)) if offset == 0 => {
                let session = self.session;
                let (sender, wake) = (self.sender.clone(), self.waker.clone());
                match std::thread::Builder::new()
                    .name("hirsel-tape-export".into())
                    .spawn(move || {
                        let result = raw.seal();
                        let _ = sender.send((session, a, result));
                        admit::wake(&wake);
                    }) {
                    Ok(_) => {
                        self.active.insert(a, State::Sealing(limit));
                        None
                    }
                    Err(e) => Some(failure(e)),
                }
            }
            Some(State::Sending(file)) => {
                let result = (|| {
                    let length = file.metadata()?.len();
                    let room = length
                        .checked_sub(offset)
                        .ok_or_else(|| io::Error::other("capture offset past EOF"))?;
                    let mut part = vec![0; room.min(limit).min(64 * 1024) as usize];
                    file.read_exact_at(&mut part, offset)?;
                    let last = part.len() as u64 == room;
                    if !last {
                        self.active.insert(a, State::Sending(file));
                    }
                    Ok(Event::CapturePart(a, offset, part, last))
                })();
                Some(result.unwrap_or_else(failure))
            }
            _ => Some(Event::CaptureFailed(a, "capture is unavailable".into())),
        }
    }

    pub(super) fn completed(&mut self, events: &[ReadyEvent]) -> Vec<Event> {
        if !self.watch.fired(events) {
            return Vec::new();
        }
        let mut bytes = [0; 64];
        while matches!((&self.wake).read(&mut bytes), Ok(n) if n > 0) {}
        let mut events = Vec::new();
        while let Ok((session, a, result)) = self.replies.try_recv() {
            if session != self.session {
                continue;
            }
            let Some(State::Sealing(limit)) = self.active.get(&a) else {
                continue;
            };
            let limit = *limit;
            self.active.remove(&a);
            match result {
                Ok(file) => {
                    self.active.insert(a, State::Sending(file));
                    events.extend(self.read(a, 0, limit));
                }
                Err(e) => events.push(Event::CaptureFailed(a, e.to_string())),
            }
        }
        events
    }
}

impl<I: Images> Launcher<I> {
    pub(super) fn read_capture(&mut self, a: Attempt, offset: u64, room: u64) {
        if let Some(event) = self.captures.read(a, offset, room) {
            self.emit(event);
        }
    }

    pub(super) fn start_capture(&mut self, mut launch: Launch, a: Attempt, ordinary: &[u8]) {
        let child = launch.child();
        let prepare = || -> io::Result<Raw> {
            let Mode::Serving(generation, _) = &launch.mode else {
                return Err(io::Error::other("capture requires Serving"));
            };
            let key = |bytes: &[u8]| {
                bytes
                    .try_into()
                    .map(ContentHash)
                    .map_err(|_| io::Error::other("invalid assembly"))
            };
            let records = super::objects::Records::read_only(
                &self.captures.scratch.parent().unwrap().join("objects"),
            )?;
            let old = records.assembly(key(ordinary)?)?;
            let record = records.assembly(key(&launch.assembly)?)?;
            if old.recording
                || !record.recording
                || record.recipe != old.recipe
                || launch.recording.is_some()
            {
                return Err(io::Error::other(
                    "capture requires the recording build of the installed recipe",
                ));
            }
            let mut id = child.group.incarnation.to_le_bytes().to_vec();
            id.extend(generation.to_le_bytes());
            let directory = tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir_in(&self.captures.scratch)?;
            Ok(Raw {
                directory,
                id,
                assembly: record.identity,
                image: record.digest,
            })
        };
        match prepare() {
            Ok(raw) => {
                if self.captures.active.contains_key(&a) {
                    self.emit(Event::Refused(child, Refusal::Mismatch));
                    return;
                }
                launch.recording = Some(Recording {
                    id: raw.id.clone(),
                    destination: raw
                        .directory
                        .path()
                        .join("run")
                        .to_string_lossy()
                        .into_owned(),
                });
                self.captures.active.insert(a, State::Recording(raw));
                self.start(launch);
            }
            Err(e) => self.emit(Event::Refused(child, Refusal::Image(e.to_string()))),
        }
    }
}
