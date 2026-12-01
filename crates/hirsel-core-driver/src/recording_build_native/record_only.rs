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
