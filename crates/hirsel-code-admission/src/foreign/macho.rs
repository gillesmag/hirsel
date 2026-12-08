//! FFI-3 admission of a Mach-O archive member.
use super::{Import, Member, Symbol, c_name};
use hirsel_core_ir::decode::{Debit, DecodeResult};
use hirsel_core_layout::AppleRecord;
use hirsel_native_link::macho_input::{MachO, MachSection, u32_at};
use object::macho::{LC_SEGMENT_64, LC_SYMTAB, N_EXT, N_SECT, N_TYPE};

// Mach-O, as LLVM's `BinaryFormat/MachO.h` names it.
const MH_OBJECT: u32 = 0x1;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
const LC_BUILD_VERSION: u32 = 0x32;
const S_REGULAR: u32 = 0x0;
const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x400;
const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const N_SYMBOL_RESOLVER: u16 = 0x100;

/// The load commands FFI-3 admits, and the names of those it refuses.
const LOAD_COMMANDS: &[(u32, &str, bool)] = &[
    (0x1, "LC_SEGMENT", false),
    (LC_SYMTAB.0, "LC_SYMTAB", true),
    (0x3, "LC_SYMSEG", false),
    (0x4, "LC_THREAD", false),
    (0x5, "LC_UNIXTHREAD", false),
    (0x6, "LC_LOADFVMLIB", false),
    (0x7, "LC_IDFVMLIB", false),
    (0x8, "LC_IDENT", false),
    (0x9, "LC_FVMFILE", false),
    (0xa, "LC_PREPAGE", false),
    (0xb, "LC_DYSYMTAB", true),
    (0xc, "LC_LOAD_DYLIB", false),
    (0xd, "LC_ID_DYLIB", false),
    (0xe, "LC_LOAD_DYLINKER", false),
    (0xf, "LC_ID_DYLINKER", false),
    (0x10, "LC_PREBOUND_DYLIB", false),
    (0x11, "LC_ROUTINES", false),
    (0x12, "LC_SUB_FRAMEWORK", false),
    (0x13, "LC_SUB_UMBRELLA", false),
    (0x14, "LC_SUB_CLIENT", false),
    (0x15, "LC_SUB_LIBRARY", false),
    (0x16, "LC_TWOLEVEL_HINTS", false),
    (0x17, "LC_PREBIND_CKSUM", false),
    (0x8000_0018, "LC_LOAD_WEAK_DYLIB", false),
    (LC_SEGMENT_64.0, "LC_SEGMENT_64", true),
    (0x1a, "LC_ROUTINES_64", false),
    (0x1b, "LC_UUID", false),
    (0x8000_001c, "LC_RPATH", false),
    (0x1d, "LC_CODE_SIGNATURE", false),
    (0x1e, "LC_SEGMENT_SPLIT_INFO", false),
    (0x8000_001f, "LC_REEXPORT_DYLIB", false),
    (0x20, "LC_LAZY_LOAD_DYLIB", false),
    (0x21, "LC_ENCRYPTION_INFO", false),
    (0x22, "LC_DYLD_INFO", false),
    (0x8000_0022, "LC_DYLD_INFO_ONLY", false),
    (0x8000_0023, "LC_LOAD_UPWARD_DYLIB", false),
    (0x24, "LC_VERSION_MIN_MACOSX", false),
    (0x25, "LC_VERSION_MIN_IPHONEOS", false),
    (0x26, "LC_FUNCTION_STARTS", false),
    (0x27, "LC_DYLD_ENVIRONMENT", false),
    (0x8000_0028, "LC_MAIN", false),
    (0x29, "LC_DATA_IN_CODE", true),
    (0x2a, "LC_SOURCE_VERSION", false),
    (0x2b, "LC_DYLIB_CODE_SIGN_DRS", false),
    (0x2c, "LC_ENCRYPTION_INFO_64", false),
    (0x2d, "LC_LINKER_OPTION", false),
    (0x2e, "LC_LINKER_OPTIMIZATION_HINT", true),
    (0x2f, "LC_VERSION_MIN_TVOS", false),
    (0x30, "LC_VERSION_MIN_WATCHOS", false),
    (0x31, "LC_NOTE", false),
    (LC_BUILD_VERSION, "LC_BUILD_VERSION", true),
    (0x8000_0033, "LC_DYLD_EXPORTS_TRIE", false),
    (0x8000_0034, "LC_DYLD_CHAINED_FIXUPS", false),
    (0x35, "LC_FILESET_ENTRY", false),
    (0x36, "LC_ATOM_INFO", false),
];

/// The section types (the low byte of a section's flags), and whether FFI-3 admits each.
const SECTION_TYPES: &[(&str, bool)] = &[
    ("S_REGULAR", true),
    ("S_ZEROFILL", true),
    ("S_CSTRING_LITERALS", true),
    ("S_4BYTE_LITERALS", true),
    ("S_8BYTE_LITERALS", true),
    ("S_LITERAL_POINTERS", true),
    ("S_NON_LAZY_SYMBOL_POINTERS", false),
    ("S_LAZY_SYMBOL_POINTERS", false),
    ("S_SYMBOL_STUBS", false),
    ("S_MOD_INIT_FUNC_POINTERS", false),
    ("S_MOD_TERM_FUNC_POINTERS", false),
    ("S_COALESCED", true),
    ("S_GB_ZEROFILL", false),
    ("S_INTERPOSING", false),
    ("S_16BYTE_LITERALS", true),
    ("S_DTRACE_DOF", false),
    ("S_LAZY_DYLIB_SYMBOL_POINTERS", false),
    ("S_THREAD_LOCAL_REGULAR", true),
    ("S_THREAD_LOCAL_ZEROFILL", true),
    ("S_THREAD_LOCAL_VARIABLES", true),
    ("S_THREAD_LOCAL_VARIABLE_POINTERS", true),
    ("S_THREAD_LOCAL_INIT_FUNCTION_POINTERS", false),
    ("S_INIT_FUNC_OFFSETS", false),
];

fn section_feature(section: &MachSection<'_>) -> Option<String> {
    let kind = section.kind();
    let named_kind = SECTION_TYPES.get(kind as usize);
    let segment = || String::from_utf8_lossy(section.segment);
    let name = || String::from_utf8_lossy(section.name);
    if named_kind.is_none_or(|(_, admitted)| !admitted) || section.segment == b"__LLVM" {
        let kind = named_kind.map_or_else(|| format!("{kind:#x}"), |(name, _)| (*name).to_owned());
        return Some(format!("section {},{} of type {kind}", segment(), name()));
    }
    matches!(
        section.name,
        b"__objc_classlist"
            | b"__objc_nlclslist"
            | b"__objc_catlist"
            | b"__objc_catlist2"
            | b"__objc_nlcatlist"
            | b"__objc_protolist"
    )
    .then(|| {
        format!(
            "section {},{}, which defines Objective-C metadata",
            segment(),
            name()
        )
    })
}

/// A relocatable arm64 Mach-O member for this Apple platform and floor.
pub(super) fn parse_member(
    bytes: &[u8],
    name: &str,
    apple: &AppleRecord,
    budget: &Debit<'_>,
) -> DecodeResult<Option<Member>> {
    let Some(file) = MachO::parse(bytes) else {
        return Ok(None);
    };
    let (Some(commands), Some(sections), Some(symbols)) =
        (file.commands(), file.sections(), file.symbols())
    else {
        return Ok(None);
    };
    let mut builds = commands
        .iter()
        .filter(|(kind, _)| *kind == LC_BUILD_VERSION)
        .map(|(_, command)| (u32_at(command, 8), u32_at(command, 12)));
    let build = match (builds.next(), builds.next()) {
        (Some((Some(platform), Some(minos))), None) => {
            platform == apple.macho_platform && minos <= apple.macho_minos
        }
        _ => false,
    };
    if file.header(4) != CPU_TYPE_ARM64
        || file.header(8) != CPU_SUBTYPE_ARM64_ALL
        || file.header(12) != MH_OBJECT
        || !build
    {
        return Ok(None);
    }
    budget.charge_bytes(name.len())?;
    let mut member = Member {
        name: name.into(),
        symbols: vec![],
        imports: vec![],
        abi: vec![],
        bad_feature: None,
    };
    // Load commands in order, a segment's sections where it stands.
    let mut section_start = 0;
    for (kind, command) in &commands {
        if member.bad_feature.is_some() {
            break;
        }
        match LOAD_COMMANDS.iter().find(|(code, _, _)| code == kind) {
            Some((_, _, true)) => {}
            Some((_, name, false)) => member.bad_feature = Some(format!("load command {name}")),
            None => member.bad_feature = Some(format!("load command {kind:#x}")),
        }
        if *kind == LC_SEGMENT_64.0 && member.bad_feature.is_none() {
            // MachO::sections read these counts in the same command order.
            let count = u32_at(command, 64).expect("section count was parsed") as usize;
            let section_end = section_start + count;
            member.bad_feature = sections[section_start..section_end]
                .iter()
                .find_map(section_feature);
            section_start = section_end;
        }
    }
    for section in &sections {
        if section.segment == b"__TEXT" && section.name == b"__hirsel_abi" {
            // A zero-fill or literal section cannot supply ABI text.
            let text = if section.kind() == S_REGULAR {
                let Some(content) = section.content(bytes) else {
                    return Ok(None);
                };
                Some(content.to_vec())
            } else {
                None
            };
            budget.charge_bytes(text.as_ref().map_or(0, Vec::len))?;
            budget.reserve(&mut member.abi, 1)?;
            member.abi.push(text);
        }
    }
    let mut first_bad_symbol = None;
    for symbol in symbols {
        let Some(symbol) = symbol else {
            return Ok(None);
        };
        if symbol.debug() {
            continue;
        }
        let in_section = symbol.kind & N_TYPE == N_SECT.0;
        let section = in_section
            .then(|| sections.get(usize::from(symbol.section).checked_sub(1)?))
            .flatten();
        if in_section && section.is_none() {
            return Ok(None);
        }
        if first_bad_symbol.is_none() && in_section && symbol.desc & N_SYMBOL_RESOLVER != 0 {
            first_bad_symbol = Some(format!("symbol resolver {}", c_name(symbol.name, true)));
        }
        if symbol.imports() && !symbol.name.is_empty() {
            budget.charge_bytes(symbol.name.len())?;
            budget.reserve(&mut member.imports, 1)?;
            member.imports.push(Import {
                name: symbol.name.to_vec(),
                kind: None,
            });
        }
        if !symbol.defines() {
            continue;
        }
        let strong_function = symbol.kind & N_EXT.0 != 0
            && section.is_some_and(|section| {
                section.flags & (S_ATTR_SOME_INSTRUCTIONS | S_ATTR_PURE_INSTRUCTIONS) != 0
            });
        budget.charge_bytes(symbol.name.len())?;
        budget.reserve(&mut member.symbols, 1)?;
        member.symbols.push(Symbol {
            name: symbol.name.to_vec(),
            strong_function,
            // An external N_UNDF that defines rather than imports is common (has a size).
            macho_common: symbol.kind & N_TYPE == object::macho::N_UNDF.0,
        });
    }
    member.bad_feature = member.bad_feature.or(first_bad_symbol);
    budget.charge_bytes(member.bad_feature.as_ref().map_or(0, String::len))?;
    Ok(Some(member))
}
