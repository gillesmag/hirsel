use object::{Object, ObjectSymbol};
use std::path::Path;

/// RL1/L6: the symbol fragments of every `cfg(feature = "record")` runtime module:
/// the mangled module paths of kernel `recording`, core-rt `law`, `law_reach` and
/// `tape` and of the tape format, plus their unmangled exports. A release
/// executable defines none of them. (`hirsel_core_law_timing_init` is not
/// record-only, so the law exports are named, not matched by `hirsel_core_law_`.)
const RECORD_ONLY_SYMBOLS: [&str; 9] = [
    "16hirsel_rt_kernel9recording",
    "14hirsel_core_rt3law",
    "14hirsel_core_rt9law_reach",
    "hirsel_core_law_observe",
    "hirsel_core_law_witness",
    "hirsel_core_law_reach",
    "14hirsel_core_rt4tape",
    "hirsel_core_os_replay",
    "18hirsel_tape_format",
];

/// The record-only symbols of a delivered program.
pub(super) fn delivered_record_only_symbols(executable: &Path) -> Vec<String> {
    delivered_symbols(executable)
        .into_iter()
        .filter(|name| record_only_symbol(name))
        .collect()
}

/// The symbol names a delivered program carries. A slab script (Gavel CS-3)
/// carries its image's imports and runs on its host, an ELF image linked from
/// the runtime archive, so the host's symbols are the program's too.
fn delivered_symbols(executable: &Path) -> Vec<String> {
    let symbols = |bytes: &[u8]| -> Vec<String> {
        object::File::parse(bytes)
            .unwrap()
            .symbols()
            .filter_map(|s| s.name().ok().map(str::to_owned))
            .collect()
    };
    let bytes = std::fs::read(executable).unwrap();
    let Some(start) = hirsel_mod::slab::image_start(&bytes) else {
        return symbols(&bytes);
    };
    let image = hirsel_mod::slab::Image::parse(&bytes[start..]).unwrap();
    // The launcher's command is `exec 'HOST' "$0" "$@"`; a store path has no quote.
    let prefix = std::str::from_utf8(&bytes[..start]).unwrap();
    let host = prefix.split_once("exec '").unwrap().1;
    let host = host.split_once("' \"$0\"").unwrap().0;
    let host = symbols(&std::fs::read(host).unwrap());
    assert!(
        host.iter().any(|name| name.starts_with("hirsel_")),
        "{executable:?}: the slab host keeps its runtime symbols"
    );
    image.imports.into_iter().chain(host).collect()
}

pub(super) fn record_only_symbol(name: &str) -> bool {
    RECORD_ONLY_SYMBOLS
        .iter()
        .any(|fragment| name.contains(fragment))
}

/// Keeps `RECORD_ONLY_SYMBOLS` from rotting: the record archive defines each fragment.
pub(super) fn assert_record_archive_defines_record_only_symbols(archive: &Path) {
    let bytes = std::fs::read(archive).unwrap();
    let parsed = object::read::archive::ArchiveFile::parse(bytes.as_slice()).unwrap();
    let mut missing = RECORD_ONLY_SYMBOLS.to_vec();
    for member in parsed.members() {
        let data = member.unwrap().data(bytes.as_slice()).unwrap();
        let Ok(file) = object::File::parse(data) else {
            continue;
        };
        for symbol in file.symbols().filter(|symbol| symbol.is_definition()) {
            let name = symbol.name().unwrap_or_default();
            missing.retain(|fragment| !name.contains(fragment));
        }
    }
    assert!(
        missing.is_empty(),
        "record archive {archive:?} defines no {missing:?}"
    );
}
