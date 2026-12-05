//! Running a built Hirsel executable with the host services its launch section
//! declares. The compiler writes the section; this crate reads it and holds no
//! compiler, evaluator or package code.
#[cfg(test)]
hirsel_guard::install!();

use object::{Object as _, ObjectSection as _, read::ReadCache};
use std::{
    ffi::OsString,
    io,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Command, ExitStatus},
};

pub mod places;
pub mod resolver;
mod signals;

pub const ELF_SECTION: &str = ".hirsel_launch";
pub const MACHO_SEGMENT_SECTION: &str = "__TEXT,__hirsel_launch";
const MACHO_SECTION: &str = "__hirsel_launch";

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Services {
    pub resolver: resolver::Ceiling,
    pub compiler: bool,
    /// The run's `places` stream: present when it has a `Places` or `places.Seed`
    /// parameter, with each `Places` parameter's position among the entry parameters and
    /// its name, which names the parameter's class on a platform host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<Vec<(u64, String)>>,
}

impl Services {
    /// The running executable, when the image designates a compiler worker.
    /// Only a process that is the compiler may answer for one.
    pub fn compiler_worker(&self) -> io::Result<Option<std::path::PathBuf>> {
        self.compiler
            .then(hirsel_host_tools::compiler_executable)
            .transpose()
    }

    pub fn designate(&self, command: &mut Command) -> io::Result<()> {
        let key = hirsel_core_ids::launch::COMPILER_WORKER_ENV;
        if let Some(worker) = self.compiler_worker()? {
            command.env(key, worker);
        } else {
            command.env_remove(key);
        }
        Ok(())
    }

    /// Whether the run needs the `places` stream.
    pub fn needs_places(&self) -> bool {
        self.places.is_some()
    }

    /// The name of the run's `Places` parameter at `position`.
    pub fn places_param(&self, position: u64) -> Option<&str> {
        self.places
            .iter()
            .flatten()
            .find(|(at, _)| *at == position)
            .map(|(_, name)| name.as_str())
    }

    pub fn direct(&self, command: &mut Command) -> io::Result<()> {
        self.designate(command)?;
        self.resolver.direct(command)
    }
}

pub fn is_executable(executable: &std::fs::File) -> bool {
    place_word(executable).is_some()
}

pub fn is_place(executable: &std::fs::File) -> bool {
    place_word(executable).is_some_and(|word| word != 0)
}

pub fn allowance(path: &Path) -> Option<u64> {
    let word = place_word(&std::fs::File::open(path).ok()?)?;
    (word > 1).then(|| word - 1)
}

fn place_word(executable: &std::fs::File) -> Option<u64> {
    launch_data(executable, |data| {
        Some(u64::from_le_bytes(data.get(..8)?.try_into().ok()?))
    })
    .ok()
    .flatten()
}

pub fn services(path: &Path) -> io::Result<Services> {
    read_services(&std::fs::File::open(path)?)
}

pub fn read_services(file: &std::fs::File) -> io::Result<Services> {
    launch_data(file, |data| data.get(8..).map(<[u8]>::to_vec))?
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
        .transpose()
        .map(Option::unwrap_or_default)
}

/// The command that starts the program at `path`, for every program Hirsel starts.
/// A development slab script runs as `HOST SCRIPT`, the command its `/bin/sh` line
/// would exec, so the program sees the caller's environment and working directory
/// unchanged, as an executable does: sh would replace a `PWD` that names another
/// directory and drop variables whose names are not shell names (`A.B`). Anything
/// else (an executable, or a bare name a command looks up on `PATH`) runs as itself.
pub fn command(path: &Path) -> io::Result<Command> {
    Ok(match slab_host(path)? {
        Some(host) => {
            let mut command = Command::new(host);
            command.arg(path);
            command
        }
        None => Command::new(path),
    })
}

/// The slab host a development slab script at `path` names. None when `path` is
/// not a slab script (or cannot be opened, as for a bare name on `PATH`).
fn slab_host(path: &Path) -> io::Result<Option<std::path::PathBuf>> {
    use hirsel_mod::slab;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::FileExt as _;

    let Ok(file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut head = [0; slab::SCRIPT_HEADER];
    let got = file.read_at(&mut head, 0)?;
    let Some(offset) = slab::script_offset(&head[..got]) else {
        return Ok(None);
    };
    let mut prefix = vec![0; offset];
    file.read_exact_at(&mut prefix, 0)?;
    let host = slab::script_host(&prefix).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is a slab script with no host", path.display()),
        )
    })?;
    Ok(Some(std::ffi::OsStr::from_bytes(&host).into()))
}

fn launch_data<T>(
    executable: &std::fs::File,
    read: impl FnOnce(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    use hirsel_mod::slab;
    use std::os::unix::fs::FileExt as _;

    // A development slab script carries the launch section in its image.
    let mut prefix = [0; slab::SCRIPT_HEADER];
    let got = executable.read_at(&mut prefix, 0)?;
    if let Some(offset) = slab::script_offset(&prefix[..got]) {
        let mut header = [0; slab::HEADER];
        executable.read_exact_at(&mut header, offset as u64)?;
        let Some(range) = slab::launch_range(&header, offset as u64) else {
            return Ok(None);
        };
        if range.end > executable.metadata()?.len() {
            return Err(io::Error::other(
                "slab launch section extends past the image",
            ));
        }
        let mut data = vec![0; (range.end - range.start) as usize];
        executable.read_exact_at(&mut data, range.start)?;
        return Ok(read(&data));
    }
    let cache = ReadCache::new(executable);
    let Ok(image) = object::File::parse(&cache) else {
        return Ok(None);
    };
    let section = match image.format() {
        object::BinaryFormat::Elf => ELF_SECTION,
        object::BinaryFormat::MachO => MACHO_SECTION,
        _ => return Ok(None),
    };
    let Some(section) = image.section_by_name(section) else {
        return Ok(None);
    };
    Ok(read(section.data().map_err(io::Error::other)?))
}

/// What a run's nonzero exit status means (PROG-3), for the driver's line on
/// a run or test that did not succeed, after any line the run wrote for it.
pub fn outcome_text(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code @ 1..=100), _) => format!("returned an error, exit status {code}"),
        (Some(101), _) => "failed, exit status 101".into(),
        (Some(102), _) => "stopped, exit status 102".into(),
        (Some(103), _) => "did not start, exit status 103".into(),
        (Some(code), _) => format!("ended with exit status {code}"),
        (None, Some(signal)) => format!("was terminated by signal {signal}"),
        (None, None) => "ended without an exit status".into(),
    }
}

/// The entry's exit status, or 128 plus the signal number that ended it.
pub fn guest_exit(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap())
}

/// Start `command`, which runs `image`, with the services `image` declares,
/// and wait for it as the owner of this terminal's signals.
pub fn execute(command: &mut Command, image: &Path) -> io::Result<ExitStatus> {
    services(image)?.direct(command)?;
    signals::status(command)
}

/// Wait for `command` as the owner of this terminal's signals.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    signals::status(command)
}

/// `launcher run IMAGE [-- arguments...]`: the request's exit status.
pub fn run(image: &Path, arguments: impl IntoIterator<Item = OsString>) -> io::Result<i32> {
    let image = std::fs::canonicalize(image)?;
    if !is_executable(&std::fs::File::open(&image)?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "launcher run requires a built Hirsel executable",
        ));
    }
    let mut command = self::command(&image)?;
    command.args(arguments);
    let status = execute(&mut command, &image)
        .map_err(|e| io::Error::new(e.kind(), format!("run execution {image:?}: {e}")))?;
    if !status.success() {
        eprintln!("hirsel: main {}", outcome_text(status));
    }
    Ok(guest_exit(status))
}
