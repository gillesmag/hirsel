//! Queries over the canonical library member map inside the confined compiler worker.
use crate::package_content::{Content, Source};
use crate::package_dir::path_rule;
use hirsel_compiler::read_source::*;
use hirsel_core_resolve::{DefinitionKind, Visibility};
use hirsel_core_syntax::{ParseMode, Symbols, parse};
use std::io::{self, Write};

struct Reply {
    data: Vec<u8>,
    limit: usize,
}

impl Reply {
    fn append(&mut self, bytes: &[u8]) -> Result<(), i32> {
        if bytes.len() > self.limit - self.data.len() {
            return Err(OUTPUT_LIMIT);
        }
        self.data.extend_from_slice(bytes);
        Ok(())
    }

    fn count(&mut self, value: usize) -> Result<(), i32> {
        self.append(
            &u32::try_from(value)
                .map_err(|_| OUTPUT_LIMIT)?
                .to_le_bytes(),
        )
    }

    fn bytes(&mut self, bytes: &[u8]) -> Result<(), i32> {
        self.count(bytes.len())?;
        self.append(bytes)
    }
}

struct Budget {
    files: u64,
    bytes: u64,
    file_bytes: u64,
    lines: u64,
    line_bytes: u64,
    exports: u64,
}

fn word(input: &mut &[u8]) -> Result<u64, i32> {
    let (bytes, tail) = input.split_first_chunk::<8>().ok_or(INVALID_PATH)?;
    *input = tail;
    Ok(u64::from_le_bytes(*bytes))
}

fn charge(remaining: &mut u64, amount: usize, refusal: i32) -> Result<(), i32> {
    *remaining = remaining.checked_sub(amount as u64).ok_or(refusal)?;
    Ok(())
}

fn path(raw: &[u8]) -> Result<&str, i32> {
    let path = std::str::from_utf8(raw).map_err(|_| INVALID_PATH)?;
    path_rule(path, ".hirsel").map_err(|_| INVALID_PATH)?;
    Ok(path)
}

fn source(file: &Source) -> Result<&str, i32> {
    std::str::from_utf8(&file.bytes).map_err(|_| MALFORMED_ARCHIVE)
}

fn metadata(out: &mut Reply, ordinal: usize, name: &str, file: &Source) -> Result<(), i32> {
    out.count(ordinal)?;
    out.bytes(name.as_bytes())?;
    out.count(file.module.len())?;
    for component in &file.module {
        out.bytes(component.as_bytes())?;
    }
    out.count(file.bytes.len())?;
    out.count(source(file)?.split_terminator('\n').count())
}

fn index(archive: &Content, mut bounds: Budget, out: &mut Reply) -> Result<(), i32> {
    charge(&mut bounds.files, archive.files.len(), INDEX_FILES)?;
    out.count(archive.files.len())?;
    for (ordinal, (name, file)) in archive.files.iter().enumerate() {
        charge(&mut bounds.bytes, file.bytes.len(), INDEX_BYTES)?;
        if file.bytes.len() as u64 > bounds.file_bytes {
            return Err(INDEX_FILE_BYTES);
        }
        let text = source(file)?;
        for line in text.split_inclusive('\n') {
            let physical = line
                .strip_suffix("\r\n")
                .or_else(|| line.strip_suffix('\n'))
                .unwrap_or(line);
            if physical.len() as u64 > bounds.line_bytes {
                return Err(INDEX_LINE_BYTES);
            }
            charge(&mut bounds.lines, 1, INDEX_LINES)?;
        }
        metadata(out, ordinal, name, file)?;
        out.bytes(text.as_bytes())?;
        let mut symbols = Symbols::default();
        // A foreign module's interface is bodiless signatures, as the compiler reads it.
        let mode = if archive.foreign.contains_key(&file.module) {
            ParseMode::Foreign
        } else {
            ParseMode::Source
        };
        let parsed = parse(text, mode, &mut symbols);
        if !parsed.diagnostics.is_empty() || parsed.resource_refusal.is_some() {
            return Err(MALFORMED_ARCHIVE);
        }
        let mark = out.data.len();
        out.count(0)?;
        let mut count = 0u32;
        for item in parsed.syntax.items() {
            let root = item.tree.node(item.root);
            let Some(token) = root.token else { continue };
            let kind = match DefinitionKind::of_node(root.kind) {
                Some(DefinitionKind::Function) => 0,
                Some(DefinitionKind::Constant) => 1,
                Some(DefinitionKind::Type) => 2,
                _ => continue,
            };
            if !Visibility::of_item(item).is_public() {
                continue;
            }
            charge(&mut bounds.exports, 1, INDEX_EXPORTS)?;
            count += 1;
            out.append(&[kind])?;
            out.bytes(symbols.text(item.symbol(token)).as_bytes())?;
            out.count(item.file_offset as usize)?;
        }
        out.data[mark..mark + 4].copy_from_slice(&count.to_le_bytes());
    }
    Ok(())
}

fn sidebar(out: &mut Reply, archive: &Content, start: usize) -> Result<(), i32> {
    if start > archive.files.len() {
        return Err(INVALID_PATH);
    }
    out.count(archive.files.len())?;
    out.count((archive.files.len() - start).min(20))?;
    for (ordinal, (name, file)) in archive.files.iter().enumerate().skip(start).take(20) {
        metadata(out, ordinal, name, file)?;
    }
    Ok(())
}

fn window(out: &mut Reply, text: &str, start: usize) -> Result<(), i32> {
    let mut first = 1;
    let mut previous = 0;
    let mut next = 0;
    let mut size = 0;
    let mut slice = None;
    if start == 1 {
        slice = Some((0, 0));
    }
    let mut offset = 0;
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if line.len() > 49152 && i + 1 == start {
            return Err(INDEX_LINE_BYTES);
        }
        if i + 1 - first == 160 || size + line.len() > 49152 {
            let prior = first;
            first = i + 1;
            size = 0;
            if prior == start && first != start {
                next = first;
                break;
            }
            if first == start {
                previous = prior;
                slice = Some((offset, offset));
            }
        }
        size += line.len();
        offset += line.len();
        if first == start {
            let (_, end) = slice.as_mut().ok_or(INVALID_PATH)?;
            *end = offset;
        }
    }
    let (lo, hi) = slice.ok_or(INVALID_PATH)?;
    out.count(previous)?;
    out.count(next)?;
    out.bytes(&text.as_bytes()[lo..hi])
}

fn query(archive: &Content, request: &[u8], limit: u64) -> Result<Vec<u8>, i32> {
    let (&operation, mut args) = request.split_first().ok_or(INVALID_PATH)?;
    let ceiling = match operation {
        0 => limit,
        1 => limit.min(16 << 20),
        2 | 3 => limit.min(256 << 10),
        _ => return Err(INVALID_PATH),
    };
    let mut out = Reply {
        data: Vec::new(),
        limit: usize::try_from(ceiling).unwrap_or(usize::MAX),
    };
    match operation {
        0 => {
            let file = archive.files.get(path(args)?).ok_or(MISSING_PATH)?;
            out.append(source(file)?.as_bytes())?;
        }
        1 => {
            let bounds = Budget {
                files: word(&mut args)?,
                bytes: word(&mut args)?,
                file_bytes: word(&mut args)?,
                lines: word(&mut args)?,
                line_bytes: word(&mut args)?,
                exports: word(&mut args)?,
            };
            if !args.is_empty() {
                return Err(INVALID_PATH);
            }
            index(archive, bounds, &mut out)?;
        }
        2 | 3 => {
            let first = usize::try_from(word(&mut args)?).map_err(|_| INVALID_PATH)?;
            sidebar(&mut out, archive, first)?;
            if operation == 3 {
                let start = usize::try_from(word(&mut args)?).map_err(|_| INVALID_PATH)?;
                let selected = path(args)?;
                let (ordinal, (name, file)) = archive
                    .files
                    .iter()
                    .enumerate()
                    .find(|(_, (k, _))| k.as_str() == selected)
                    .ok_or(MISSING_PATH)?;
                metadata(&mut out, ordinal, name, file)?;
                window(&mut out, source(file)?, start)?;
            } else if !args.is_empty() {
                return Err(INVALID_PATH);
            }
        }
        _ => unreachable!(),
    }
    Ok(out.data)
}

pub(super) fn write(archive: &Content, request: &[u8], limit: u64) -> io::Result<i32> {
    match query(archive, request, limit) {
        Ok(bytes) => {
            hirsel_guard::output::stdout().lock().write_all(&bytes)?;
            Ok(0)
        }
        Err(code) => Ok(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_content::{ForeignCode, ForeignModule, Id};
    use crate::package_manifest::name::Version;
    use bytes::Bytes;
    use std::collections::BTreeMap;

    fn source(module: &str, text: &str) -> Source {
        Source {
            module: vec![module.to_owned()],
            bytes: Bytes::copy_from_slice(text.as_bytes()),
        }
    }

    /// A published native-codec library declares its foreign module with bodiless
    /// signatures. Discovery must index it as the compiler reads it, not refuse the root.
    #[test]
    fn foreign_module_members_index_with_their_declarations() {
        let mut files = BTreeMap::new();
        files.insert(
            "codec.hirsel".to_owned(),
            source("codec", "pub fn open() -> u64 {\n    1\n}\n"),
        );
        files.insert(
            "native.hirsel".to_owned(),
            source("native", "pub fn create(rate: i32) -> i32\n"),
        );
        let mut foreign = BTreeMap::new();
        foreign.insert(
            vec!["native".to_owned()],
            ForeignModule {
                symbols: "codec_".to_owned(),
                code: ForeignCode::Native {
                    thread: hirsel_core_ids::ForeignThread::Any,
                    archives: BTreeMap::new(),
                },
            },
        );
        let archive = Content {
            assets: Default::default(),
            comptime: Default::default(),
            id: Id {
                name: "acme.dev/codec".to_owned(),
                major: 1,
            },
            version: Version {
                major: 1,
                minor: 0,
                patch: 0,
                pre: String::new(),
            },
            min_hirsel: hirsel_core_ids::hirsel_version::Core::minimum_base(),
            bindings: BTreeMap::new(),
            files,
            foreign,
        };
        let bounds = Budget {
            files: 8,
            bytes: 1 << 20,
            file_bytes: 1 << 20,
            lines: 1 << 10,
            line_bytes: 1 << 10,
            exports: 8,
        };
        let mut out = Reply {
            data: Vec::new(),
            limit: 1 << 20,
        };
        assert_eq!(index(&archive, bounds, &mut out), Ok(()));
        let tail = &out.data[out.data.len() - 4 - "create".len() - 4..];
        assert_eq!(
            &tail[..4],
            &6u32.to_le_bytes(),
            "foreign export name length"
        );
        assert_eq!(&tail[4..10], b"create");
    }
}
