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

/// Which serving assignment can exercise an image's called slot. For a root
/// Hub the named manager must also be in its installed class table.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum CallSource {
    ClassChild,
    OwningHub { manager: String },
}

impl CallSource {
    pub fn direction(&self) -> hirsel_core_ids::launch::exchange::HostDirection {
        use hirsel_core_ids::launch::exchange::HostDirection;
        match self {
            Self::ClassChild => HostDirection::ToHub,
            Self::OwningHub { .. } => HostDirection::FromHub,
        }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CalledSlot {
    pub position: u64,
    pub name: String,
    pub source: CallSource,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PlacesService {
    /// Manager roots and installed called slots occupy disjoint parameter positions.
    pub params: Vec<(u64, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub called: Vec<CalledSlot>,
    pub seed: bool,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Services {
    /// Handover wire version, TCP option layout and mandatory Foreign exit fence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<(u16, u16, bool)>,
    pub resolver: resolver::Ceiling,
    /// Entry grant embedded in this executable. Placement is assigned at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
    pub compiler: bool,
    /// The run's `places` stream, present for link acceptance or Places grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<PlacesService>,
    /// Whether the image carries linked `Exec` bindings requiring `--hirsel-exec=` at launch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
}

impl Services {
    /// Only services actually delivered by the image appear here. Unbound
    /// parameters are handled by the serving plan before building the image.
    pub fn process_service(&self) -> Option<hirsel_core_ids::launch::GrantKind> {
        use hirsel_core_ids::launch::GrantKind::*;
        [
            (Handover, self.handover.is_some()),
            (Cores, self.cores.is_some()),
            (Compiler, self.compiler),
            (Exec, self.exec),
        ]
        .into_iter()
        .find_map(|(kind, present)| {
            (present && kind.process_parameter(self.cores.unwrap_or_default())).then_some(kind)
        })
    }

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

    /// Whether the image requests the `places` stream.
    pub fn needs_places(&self) -> bool {
        self.places.is_some()
    }

    /// Whether the run has manager, called or Seed grants on the `places` stream.
    pub fn has_places_grants(&self) -> bool {
        self.places.as_ref().is_some_and(|places| {
            !places.params.is_empty() || !places.called.is_empty() || places.seed
        })
    }

    /// The name of the run's `Places` parameter at `position`.
    pub fn places_param(&self, position: u64) -> Option<&str> {
        self.places
            .iter()
            .flat_map(|places| &places.params)
            .find(|(at, _)| *at == position)
            .map(|(_, name)| name.as_str())
    }

    pub fn require_unhosted_places(&self) -> io::Result<()> {
        if self.places.as_ref().is_some_and(|p| !p.called.is_empty()) {
            return Err(io::Error::other(
                "a called Places slot requires a serving class assignment",
            ));
        }
        Ok(())
    }

    pub fn direct(&self, command: &mut Command) -> io::Result<()> {
        self.require_unhosted_places()?;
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
    Ok(match hirsel_mod::slab::script_host_of(path)? {
        Some(host) => {
            let mut command = Command::new(host);
            command.arg(path);
            command
        }
        None => Command::new(path),
    })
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
        (None, Some(_)) => format!("was terminated by {status}"),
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
