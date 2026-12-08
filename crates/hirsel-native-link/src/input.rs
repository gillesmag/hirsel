use object::read::archive::ArchiveFile;
use object::read::elf::{ElfFile64, SectionHeader, Sym};
use object::{LittleEndian, elf};

const AR: &[u8] = b"!<arch>\n";
const TBD: &[u8] = b"--- !tapi-tbd";

/// Visit each global or weak symbol `bytes` defines: an ELF object or shared
/// object, a Mach-O object, an `ar` archive of objects, or a TBD text stub.
/// `None` when the bytes are none of these.
pub fn input_definitions<E>(
    bytes: &[u8],
    defined: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Option<Result<(), E>> {
    let bytes = crate::link_closure::arm64_slice(bytes)?;
    if bytes.starts_with(AR) {
        let archive = ArchiveFile::parse(bytes).ok()?;
        for member in archive.members() {
            let data = member.ok()?.data(bytes).ok()?;
            if let Err(error) = input_definitions(data, defined)? {
                return Some(Err(error));
            }
        }
        return Some(Ok(()));
    }
    if bytes.starts_with(TBD) {
        return tbd_definitions(std::str::from_utf8(bytes).ok()?, defined);
    }
    if bytes.starts_with(&object::macho::MH_MAGIC_64.to_le_bytes()) {
        return crate::macho_input::definitions(bytes, defined);
    }
    let file = ElfFile64::<LittleEndian>::parse(bytes).ok()?;
    let sections = file.elf_section_table();
    let endian = LittleEndian;
    for (index, section) in sections.enumerate() {
        if !matches!(section.sh_type(endian), elf::SHT_SYMTAB | elf::SHT_DYNSYM) {
            continue;
        }
        let table = sections.symbol_table_by_index(endian, bytes, index).ok()?;
        for symbol in table.iter() {
            if !matches!(
                symbol.st_bind(),
                elf::STB_GLOBAL | elf::STB_WEAK | elf::STB_GNU_UNIQUE
            ) || symbol.st_shndx(endian) == elf::SHN_UNDEF
            {
                continue;
            }
            if let Err(error) = defined(table.symbol_name(endian, symbol).ok()?) {
                return Some(Err(error));
            }
        }
    }
    Some(Ok(()))
}

/// The symbols a TBD stub exports: each `symbols`, `weak-symbols` and
/// `thread-local-symbols` list in its `exports` and `reexports`.
fn tbd_definitions<E>(
    text: &str,
    defined: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Option<Result<(), E>> {
    // A top-level key starts a line; `undefineds` lists what the stub imports.
    let mut blocks = Vec::new();
    let mut start = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if !line.starts_with([' ', '\t', '-']) && !line.trim().is_empty() {
            if let Some(start) = start.take() {
                blocks.push(&text[start..offset]);
            }
            if line.starts_with("exports:") || line.starts_with("reexports:") {
                start = Some(offset);
            }
        }
        offset += line.len();
    }
    blocks.extend(start.map(|start| &text[start..]));
    for block in blocks {
        if let Err(error) = tbd_block(block, defined)? {
            return Some(Err(error));
        }
    }
    Some(Ok(()))
}

fn tbd_block<E>(
    text: &str,
    defined: &mut dyn FnMut(&[u8]) -> Result<(), E>,
) -> Option<Result<(), E>> {
    let mut rest = text;
    while let Some(at) = rest.find("symbols:") {
        let key_start = rest[..at]
            .rfind(|c: char| c.is_whitespace())
            .map_or(0, |at| at + 1);
        let key = &rest[key_start..at];
        rest = rest[at + "symbols:".len()..].trim_start();
        if !matches!(key, "" | "weak-" | "thread-local-") {
            continue;
        }
        // Generated kit stubs use JSON flow arrays (valid YAML). Parse the array
        // boundary and escaping rather than splitting an export name at `,` or `]`.
        if rest.strip_prefix('[')?.trim_start().starts_with('"') {
            let mut lists = serde_json::Deserializer::from_str(rest).into_iter::<Vec<String>>();
            for name in lists.next()?.ok()? {
                if let Err(error) = defined(name.as_bytes()) {
                    return Some(Err(error));
                }
            }
            rest = &rest[lists.byte_offset()..];
            continue;
        }
        let list = rest.strip_prefix('[')?;
        let end = list.find(']')?;
        for name in list[..end].split(',') {
            let name = name.trim().trim_matches('\'');
            if !name.is_empty() {
                if let Err(error) = defined(name.as_bytes()) {
                    return Some(Err(error));
                }
            }
        }
        rest = &list[end + 1..];
    }
    Some(Ok(()))
}

#[test]
fn kit_stub_exports_preserve_punctuation_and_binding_groups() {
    let tbd = br#"--- !tapi-tbd
exports:
  - targets: [ arm64-macos ]
    symbols: ["_literal,bracket]", "_quote\"mark"]
    weak-symbols: ["_weak"]
    thread-local-symbols: ["_tls"]
undefineds:
  - targets: [ arm64-macos ]
    symbols: ["_import"]
"#;
    let mut names = Vec::new();
    input_definitions(tbd, &mut |name| {
        names.push(std::str::from_utf8(name).unwrap().to_owned());
        Ok::<_, ()>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        names,
        ["_literal,bracket]", "_quote\"mark", "_weak", "_tls"]
    );
}
