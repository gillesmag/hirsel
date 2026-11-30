//! The launch word shared by native startup and the offline CLI check.
use super::*;
use hirsel_core_layout::ObjectFormat;
use object::{Object as _, ObjectSection as _, read::ReadCache};

const ELF_SECTION: &str = ".hirsel_launch";
const MACHO_SECTION: &str = "__hirsel_launch";

impl Plan<'_> {
    pub(super) fn designates_compiler(&self) -> bool {
        let compiler_kind = grant_kind("Compiler").unwrap();
        self.replay.is_none()
            && self.grant_mask & (1 << compiler_kind) != 0
            && self
                .parameters
                .iter()
                .any(|requirement| requirement.kind == compiler_kind)
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Services {
    pub resolver: super::resolver::Ceiling,
    pub compiler: bool,
}

impl Services {
    pub fn compiler_worker(&self) -> std::io::Result<Option<std::path::PathBuf>> {
        self.compiler
            .then(hirsel_host_tools::compiler_executable)
            .transpose()
    }

    pub fn designate(&self, command: &mut std::process::Command) -> std::io::Result<()> {
        let key = hirsel_core_ids::launch::COMPILER_WORKER_ENV;
        if let Some(worker) = self.compiler_worker()? {
            command.env(key, worker);
        } else {
            command.env_remove(key);
        }
        Ok(())
    }

    pub fn direct(&self, command: &mut std::process::Command) -> std::io::Result<()> {
        self.designate(command)?;
        self.resolver.direct(command)
    }
}

pub(super) fn emit(
    object: &mut ObjectModule,
    format: ObjectFormat,
    plan: &Plan<'_>,
) -> Result<DataId> {
    let word = object.declare_anonymous_data(false, false).map_err(error)?;
    let mut data = DataDescription::new();
    let word_value = if plan.place {
        match plan.place_allowance {
            Some(bytes) => bytes
                .checked_add(1)
                .ok_or_else(|| error("place.n_place overflows the launch word"))?,
            None => 1,
        }
    } else {
        0
    };
    let mut bytes = word_value.to_le_bytes().to_vec();
    if plan.replay.is_none() {
        let ceiling = crate::native_entry::resolver::Ceiling::from_grants(
            plan.net_rules,
            plan.cred_grants.iter().flatten().copied(),
        );
        let services = Services {
            resolver: ceiling,
            compiler: plan.designates_compiler(),
        };
        if services.compiler || services.resolver.needed() {
            serde_json::to_writer(&mut bytes, &services).map_err(error)?;
        }
    }
    data.define(bytes.into_boxed_slice());
    data.set_align(8);
    data.set_custom_section(match format {
        ObjectFormat::Elf => ELF_SECTION,
        ObjectFormat::MachO => "__TEXT,__hirsel_launch",
    });
    object.define_data(word, &data).map_err(error)?;
    Ok(word)
}

pub fn is_executable(executable: &std::fs::File) -> bool {
    place_word(executable).is_some()
}

pub fn is_place(executable: &std::fs::File) -> bool {
    place_word(executable).is_some_and(|word| word != 0)
}

pub fn allowance(path: &std::path::Path) -> Option<u64> {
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

pub fn services(path: &std::path::Path) -> std::io::Result<Services> {
    read_services(&std::fs::File::open(path)?)
}

pub fn read_services(file: &std::fs::File) -> std::io::Result<Services> {
    launch_data(file, |data| data.get(8..).map(<[u8]>::to_vec))?
        .filter(|bytes| !bytes.is_empty())
        .map(|bytes| serde_json::from_slice(&bytes).map_err(std::io::Error::other))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn launch_data<T>(
    executable: &std::fs::File,
    read: impl FnOnce(&[u8]) -> Option<T>,
) -> std::io::Result<Option<T>> {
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
    Ok(read(section.data().map_err(std::io::Error::other)?))
}
