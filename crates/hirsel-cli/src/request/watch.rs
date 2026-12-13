use super::launch::dev::{
    self,
    notifications::{Wake, Watch},
};
use hirsel_cli_args::{Action, CompilerOption as Opt, Invocation, Request};
use hirsel_core_ids::{
    ContentHash,
    input_watch::{self, Kind, Record, Stamp},
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::os::unix::{
    ffi::OsStringExt,
    fs::{MetadataExt, OpenOptionsExt},
    process::CommandExt,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const WORKER: &str = "--internal-watch-request";
const JOURNAL: &str = "HIRSEL_INTERNAL_WATCH_JOURNAL";
const TEMP_ROOT: &str = "HIRSEL_INTERNAL_WATCH_TEMP_ROOT";

/// A resident compiler can outlive the watch session that first starts it.
pub(crate) fn resident_scratch(command: &mut Command) {
    if let Some(root) = std::env::var_os(TEMP_ROOT) {
        command
            .env("TMPDIR", root)
            .env_remove(TEMP_ROOT)
            .env_remove(JOURNAL);
    }
}
const WAIT: Duration = Duration::from_millis(40);

pub(super) fn entry(args: &mut Vec<String>) {
    if args.first().is_some_and(|arg| arg == WORKER) {
        args.remove(0);
        return;
    }
    let Some(request) = requested(args) else {
        return;
    };
    let status = match run(args, &request) {
        Ok(status) => status,
        Err(error) if request.options.contains(&Opt::Json) => {
            super::envelope::error_to_envelope(request.command.name.into(), args, error)
                .render(true)
        }
        Err(error) => super::launch::report_request_error(error.as_ref()),
    };
    std::process::exit(status);
}

pub(in crate::request) fn read_input(path: &Path) -> std::io::Result<Vec<u8>> {
    let read = std::fs::read(path);
    input_watch::record(path, Kind::File, || match &read {
        Ok(bytes) => Stamp::Content(ContentHash::of_bytes(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Stamp::Missing,
        Err(_) => Stamp::Unreadable,
    });
    read
}

fn requested(args: &[String]) -> Option<Request<Opt>> {
    if !args.iter().any(|arg| arg == "--watch") {
        return None;
    }
    let leading_json = usize::from(args.first().is_some_and(|arg| arg == "--json"));
    let parse = args[leading_json..]
        .iter()
        .chain(&args[..leading_json])
        .cloned();
    let Action::Invoke(Invocation::Compiler(request)) =
        hirsel_cli_args::parse_detailed(parse).ok()?
    else {
        return None;
    };
    request.options.contains(&Opt::Watch).then_some(request)
}

pub(super) fn capture() -> io::Result<input_watch::Scope> {
    let path = std::env::var_os(JOURNAL)
        .ok_or_else(|| io::Error::other("watch worker input journal was not supplied"))?;
    let mut file = OpenOptions::new()
        .append(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "watch worker input journal is not a regular file",
        ));
    }
    Ok(input_watch::Scope::start(move |record| {
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        file.write_all(&line)
    }))
}

struct Cycle(Child);

impl Cycle {
    fn start(
        args: &[String],
        journal: &Path,
        scratch: &Path,
        temp_root: &Path,
    ) -> io::Result<Self> {
        #[expect(
            clippy::disallowed_methods,
            reason = "a watched CLI request uses the invoker's own compiler settings"
        )]
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg(WORKER)
            .args(args)
            .env(JOURNAL, journal)
            .env("TMPDIR", scratch)
            .env(TEMP_ROOT, temp_root)
            .stdin(Stdio::null())
            .process_group(0);
        hirsel_host_tools::die_with_parent(&mut command, libc::SIGKILL);
        command.spawn().map(Self)
    }

    fn running(&mut self) -> io::Result<bool> {
        self.0.try_wait().map(|status| status.is_none())
    }
}

impl Drop for Cycle {
    fn drop(&mut self) {
        if self.running().unwrap_or(false) {
            // SAFETY: start put this live child in its own process group.
            unsafe { libc::kill(-(self.0.id() as libc::pid_t), libc::SIGKILL) };
            let _ = self.0.wait();
        }
    }
}

#[derive(PartialEq, Eq)]
struct Version {
    device: u64,
    inode: u64,
    length: u64,
    change: (i64, i64),
    modification: (i64, i64),
    mode: u32,
}

impl Version {
    fn of(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        Some(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            change: (metadata.ctime(), metadata.ctime_nsec()),
            modification: (metadata.mtime(), metadata.mtime_nsec()),
            mode: metadata.mode(),
        })
    }
}

fn stamp(path: &Path, kind: Kind, version: Option<&Version>) -> Stamp {
    if let Kind::Directory { exclude_tests } = kind {
        return hirsel_core_resolve::source_directory_stamp(path, exclude_tests);
    }
    let read = || -> io::Result<ContentHash> {
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("watch input is not a regular file"));
        }
        if kind == Kind::Source {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            let raw = ContentHash::of_bytes(&bytes);
            Ok(hirsel_core_syntax::source_layout::lexed_layout(&bytes, raw))
        } else {
            let length = version.map_or(file.metadata()?.len(), |version| version.length);
            ContentHash::of_stream("hirsel.text.v1", length, |hasher| {
                io::copy(&mut file, hasher).map(|_| ())
            })
        }
    };
    match read() {
        Ok(hash) => Stamp::Content(hash),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Stamp::Missing
        }
        Err(_) => Stamp::Unreadable,
    }
}

struct Input {
    expected: Stamp,
    publication: Option<Stamp>,
    checked: Option<Option<Version>>,
}

type Graph = BTreeMap<(PathBuf, Kind), Input>;

fn capture_ready(reader: &mut BufReader<File>, inputs: &mut Graph) -> io::Result<bool> {
    let mut rearm = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let start = reader.stream_position()?;
        reader.read_until(b'\n', &mut line)?;
        if line.last() != Some(&b'\n') {
            reader.seek(io::SeekFrom::Start(start))?;
            return Ok(rearm);
        }
        let Record {
            path,
            kind,
            stamp,
            publishing,
        } = serde_json::from_slice(&line)?;
        let key = (PathBuf::from(std::ffi::OsString::from_vec(path)), kind);
        use std::collections::btree_map::Entry;
        match inputs.entry(key) {
            Entry::Vacant(input) => {
                let checked = (stamp == Stamp::Unreadable).then(|| Version::of(&input.key().0));
                input.insert(Input {
                    expected: stamp,
                    publication: None,
                    checked,
                });
                rearm = true;
            }
            Entry::Occupied(mut input) if publishing => input.get_mut().publication = Some(stamp),
            Entry::Occupied(mut input) => {
                let pending = input.get_mut();
                if stamp != pending.expected {
                    if pending.publication.take() == Some(stamp)
                        || pending.expected == Stamp::Unreadable
                    {
                        pending.expected = stamp;
                    }
                    pending.checked = None;
                    rearm = true;
                }
            }
        }
    }
}

fn changed(inputs: &mut Graph) -> bool {
    inputs.iter_mut().any(|((path, kind), input)| {
        let version = Version::of(path);
        if input.checked.as_ref() == Some(&version) {
            return false;
        }
        let current = stamp(path, *kind, version.as_ref());
        if current == input.expected || Some(current) == input.publication {
            input.checked = Some(version);
            false
        } else {
            true
        }
    })
}

fn watch(inputs: &Graph, journal: &PathBuf) -> io::Result<Watch> {
    let directories: BTreeSet<_> = inputs
        .keys()
        .filter(|(_, kind)| matches!(kind, Kind::Directory { .. }))
        .map(|(path, _)| path.clone())
        .collect();
    Watch::exact(
        inputs.keys().map(|(path, _)| path).chain([journal]),
        &directories,
    )
}

fn run(args: &[String], request: &Request<Opt>) -> Result<i32, Box<dyn std::error::Error>> {
    for option in &request.options {
        if matches!(
            option,
            Opt::ShowSettings
                | Opt::TestRemote(_)
                | Opt::TestSince(_)
                | Opt::CheckAgainst(_)
                | Opt::Tape(_)
        ) {
            return Err("--watch requires a local check or test of the current sources".into());
        }
    }
    dev::install_stop_signals()?;
    let temp_root = std::path::absolute(std::env::temp_dir())?;
    let temp = tempfile::tempdir_in(&temp_root)?;
    while !dev::stopped() {
        // A killed request cannot clean the private directories of its tests.
        let scratch = tempfile::tempdir_in(temp.path())?;
        let journal = tempfile::NamedTempFile::new_in(scratch.path())?;
        let path = journal.path().to_owned();
        let mut reader = BufReader::new(journal.reopen()?);
        let mut inputs = Graph::new();
        let mut notifications = watch(&inputs, &path)?;
        let mut cycle = Cycle::start(args, &path, scratch.path(), &temp_root)?;
        loop {
            let wake = notifications.wait(WAIT)?;
            if dev::stopped() {
                return Ok(130);
            }
            // Observe exit before draining the journal, so an input written
            // just before the worker exited is included in the final drain.
            let running = cycle.running()?;
            let rearm = capture_ready(&mut reader, &mut inputs)?;
            if rearm || wake == Wake::Reconcile {
                notifications = watch(&inputs, &path)?;
            }
            if (rearm || wake != Wake::Timeout) && changed(&mut inputs) {
                // Publication records precede a lock rename. Drain the journal
                // again in case the request published during reconciliation.
                if capture_ready(&mut reader, &mut inputs)? {
                    notifications = watch(&inputs, &path)?;
                }
                if changed(&mut inputs) {
                    break;
                }
            }
            if !running && inputs.is_empty() {
                return Err("the request did not discover any input files to watch".into());
            }
        }
    }
    Ok(130)
}
