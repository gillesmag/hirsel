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
    pub params: Vec<(u64, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub called: Vec<CalledSlot>,
    pub seed: bool,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Services {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<(u16, u16, bool)>,
    pub resolver: resolver::Ceiling,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<u32>,
    pub compiler: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<PlacesService>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
}

impl Services {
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

    pub fn needs_places(&self) -> bool {
        self.places.is_some()
    }

    pub fn has_places_grants(&self) -> bool {
        self.places.as_ref().is_some_and(|places| {
            !places.params.is_empty() || !places.called.is_empty() || places.seed
        })
    }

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

/// Runs slab scripts directly as `HOST SCRIPT` rather than via `/bin/sh`, which
/// would rewrite `PWD` and drop non-shell environment variable names.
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

pub fn guest_exit(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap())
}

pub fn execute(command: &mut Command, image: &Path) -> io::Result<ExitStatus> {
    services(image)?.direct(command)?;
    signals::status(command)
}

pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    signals::status(command)
}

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
