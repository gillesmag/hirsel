//! The launch word shared by native startup and the offline CLI check.
use super::*;
use hirsel_core_layout::ObjectFormat;
use object::{Object as _, ObjectSection as _, read::ReadCache};

const ELF_SECTION: &str = ".hirsel_launch";
const MACHO_SECTION: &str = "__hirsel_launch";

pub(super) fn emit(
    object: &mut ObjectModule,
    format: ObjectFormat,
    place: bool,
    allowance: Option<u64>,
) -> Result<DataId> {
    let word = object.declare_anonymous_data(false, false).map_err(error)?;
    let mut data = DataDescription::new();
    let word_value = if place {
        match allowance {
            Some(bytes) => bytes
                .checked_add(1)
                .ok_or_else(|| error("place.n_place overflows the launch word"))?,
            None => 1,
        }
    } else {
        0
    };
    data.define(word_value.to_le_bytes().into());
    data.set_align(8);
    data.set_custom_section(match format {
        ObjectFormat::Elf => ELF_SECTION,
        ObjectFormat::MachO => "__TEXT,__hirsel_launch",
    });
    object.define_data(word, &data).map_err(error)?;
    Ok(word)
}

pub(crate) fn is_place(executable: &std::fs::File) -> bool {
    place_word(executable).is_some_and(|word| word != 0)
}

pub(crate) fn allowance(path: &std::path::Path) -> Option<u64> {
    let word = place_word(&std::fs::File::open(path).ok()?)?;
    (word > 1).then(|| word - 1)
}

fn place_word(executable: &std::fs::File) -> Option<u64> {
    let cache = ReadCache::new(executable);
    let image = object::File::parse(&cache).ok()?;
    let section = match image.format() {
        object::BinaryFormat::Elf => ELF_SECTION,
        object::BinaryFormat::MachO => MACHO_SECTION,
        _ => return None,
    };
    let section = image.section_by_name(section)?;
    Some(u64::from_le_bytes(section.data().ok()?.try_into().ok()?))
}
