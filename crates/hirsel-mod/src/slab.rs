//! A development slab image (Gavel CS-1/CS-3): one program's atoms, linked by
//! `module_link` for a slab host instead of a link editor. It holds the same two
//! bands and closed fixups as a `.hirsel-mod`, but its imports are host symbols by
//! name, which the slab host resolves against itself. A pack loader never reads one.
//!
//! Layout, all integers little-endian:
//! `MAGIC`, then the words target, text alignment, data alignment, entry text
//! offset, and the lengths of text, data, the import name table, import words,
//! text fixups, data fixups, the launch section and the symbol table; then each
//! of those in order.

use crate::{FIXUP, Fixup, Kind};
use hirsel_core_layout::Target;

pub const MAGIC: [u8; 8] = *b"HIRSLAB\x02";
pub const HEADER: usize = 8 + 4 * 12;
/// The bytes of one import word: site, import, addend.
const WORD: usize = 4 + 4 + 8;

const LAUNCHER: &[u8] = b"#!/bin/sh\n# hirsel slab ";
const OFFSET_LEN: usize = 8;
pub const SCRIPT_HEADER: usize = LAUNCHER.len() + OFFSET_LEN + 1;

/// A shell launcher for an absolute host path. The path is one literal word
/// even when it contains spaces, quotes or newlines. Only the fixed interpreter
/// path goes on the kernel's shebang line.
///
/// Every slab Hirsel starts runs as `HOST SCRIPT ARGS...` itself
/// (`hirsel_launch::command`), with the environment and working directory untouched.
/// A Place release launch execs its verified image by descriptor and is never a slab.
/// A person who runs the script directly gets `/bin/sh` semantics instead: sh may
/// replace an inherited `PWD` that names a directory other than the working one, and
/// may drop inherited variables whose names are not shell names (`A.B`, `X-Y`), as
/// dash does. The prefix stays a shell line because this image is development-only.
pub fn script_prefix(host: &[u8]) -> Vec<u8> {
    let mut command = b"exec '".to_vec();
    for &byte in host {
        if byte == b'\'' {
            command.extend_from_slice(b"'\\''");
        } else {
            command.push(byte);
        }
    }
    command.extend_from_slice(b"' \"$0\" \"$@\"\n");
    let offset = SCRIPT_HEADER + command.len();
    let mut prefix = LAUNCHER.to_vec();
    prefix.extend_from_slice(format!("{offset:08x}\n").as_bytes());
    prefix.extend_from_slice(&command);
    prefix
}

/// The host path a [`script_prefix`] names, so a launcher can run
/// `HOST SCRIPT ARGS...` itself instead of through `/bin/sh`.
pub fn script_host(script: &[u8]) -> Option<Vec<u8>> {
    let command = script.get(SCRIPT_HEADER..script_offset(script)?)?;
    let quoted = command
        .strip_prefix(b"exec '")?
        .strip_suffix(b"' \"$0\" \"$@\"\n")?;
    let mut host = Vec::with_capacity(quoted.len());
    let mut rest = quoted;
    loop {
        let next = rest.windows(4).position(|w| w == b"'\\''");
        let piece = &rest[..next.unwrap_or(rest.len())];
        if piece.contains(&b'\'') {
            return None;
        }
        host.extend_from_slice(piece);
        let Some(at) = next else { break };
        host.push(b'\'');
        rest = &rest[at + 4..];
    }
    Some(host)
}

/// The slab host a development slab script at `path` names. None when `path` is
/// not a slab script (or cannot be opened, as for a bare name on `PATH`).
#[cfg(unix)]
pub fn script_host_of(path: &std::path::Path) -> std::io::Result<Option<std::path::PathBuf>> {
    use std::io;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::FileExt as _;

    let Ok(file) = std::fs::File::open(path) else {
        return Ok(None);
    };
    let mut head = [0; SCRIPT_HEADER];
    let got = file.read_at(&mut head, 0)?;
    let Some(offset) = script_offset(&head[..got]) else {
        return Ok(None);
    };
    let mut prefix = vec![0; offset];
    file.read_exact_at(&mut prefix, 0)?;
    let host = script_host(&prefix).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is a slab script with no host", path.display()),
        )
    })?;
    Ok(Some(std::ffi::OsStr::from_bytes(&host).into()))
}

/// Read the payload offset without scanning the shell command or its path.
pub fn script_offset(prefix: &[u8]) -> Option<usize> {
    let field = prefix.strip_prefix(LAUNCHER)?.get(..OFFSET_LEN + 1)?;
    let digits = std::str::from_utf8(field.strip_suffix(b"\n")?).ok()?;
    let offset = usize::from_str_radix(digits, 16).ok()?;
    (offset >= SCRIPT_HEADER).then_some(offset)
}

/// Where the slab image inside the delivered script starts.
pub fn image_start(script: &[u8]) -> Option<usize> {
    let start = script_offset(script)?;
    script.get(start..)?.starts_with(&MAGIC).then_some(start)
}

/// Where the launch section lies, given the image header and file offset.
pub fn launch_range(header: &[u8; HEADER], start: u64) -> Option<std::ops::Range<u64>> {
    if !header.starts_with(&MAGIC) {
        return None;
    }
    let word = |i: usize| {
        let at = 8 + 4 * i;
        u64::from(u32::from_le_bytes(header[at..at + 4].try_into().unwrap()))
    };
    let at = start + HEADER as u64 + (4..10).map(word).sum::<u64>();
    Some(at..at + word(10))
}

/// A data word that holds the address of an import plus `addend`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Word {
    /// Offset in data, counting the import slots.
    pub site: u32,
    pub import: u32,
    pub addend: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Image {
    pub target: Target,
    pub text_align: u32,
    pub data_align: u32,
    /// The text offset of the program's `main(argc, argv)`.
    pub entry: u32,
    pub text: Vec<u8>,
    /// The data band after its import slots.
    pub data: Vec<u8>,
    /// The host symbol each import slot holds the address of, slot `i` at data
    /// offset `8 * i`.
    pub imports: Vec<String>,
    pub words: Vec<Word>,
    pub text_fixups: Vec<Fixup>,
    pub data_fixups: Vec<Fixup>,
    /// The program's launch section (`hirsel_launch`), which its launcher reads.
    pub launch: Vec<u8>,
    /// The text's functions by start, which a profiler names samples by: the
    /// host maps the text anonymously, so no file symbol table covers it.
    pub symbols: Vec<Symbol>,
}

/// One function in the text band.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Symbol {
    pub start: u32,
    pub len: u32,
    /// The link name.
    pub name: String,
    /// The Hirsel definition the function is an instance of; empty for runtime
    /// and generated code.
    pub definition: String,
}

fn symbol_table(symbols: &[Symbol]) -> Vec<u8> {
    let mut out = Vec::new();
    for symbol in symbols {
        out.extend_from_slice(&symbol.start.to_le_bytes());
        out.extend_from_slice(&symbol.len.to_le_bytes());
        for text in [&symbol.name, &symbol.definition] {
            out.extend_from_slice(text.as_bytes());
            out.push(0);
        }
    }
    out
}

fn parse_symbols(mut bytes: &[u8], text: usize) -> Result<Vec<Symbol>, &'static str> {
    let mut symbols = Vec::new();
    let mut previous = 0u64;
    while !bytes.is_empty() {
        let head = bytes.get(..8).ok_or("a slab symbol of a partial row")?;
        let start = u32::from_le_bytes(head[..4].try_into().unwrap());
        let len = u32::from_le_bytes(head[4..].try_into().unwrap());
        bytes = &bytes[8..];
        let mut string = || {
            let end = bytes
                .iter()
                .position(|&b| b == 0)
                .ok_or("an unterminated slab symbol name")?;
            let text = std::str::from_utf8(&bytes[..end])
                .map_err(|_| "a slab symbol name that is not UTF-8")?;
            bytes = &bytes[end + 1..];
            Ok::<_, &'static str>(text.to_owned())
        };
        let (name, definition) = (string()?, string()?);
        let end = u64::from(start) + u64::from(len);
        if len == 0 || u64::from(start) < previous || end > text as u64 {
            return Err("a slab symbol out of order or past the text");
        }
        previous = end;
        symbols.push(Symbol {
            start,
            len,
            name,
            definition,
        });
    }
    Ok(symbols)
}

impl Image {
    /// The bytes of the data band, import slots included.
    pub fn data_len(&self) -> usize {
        8 * self.imports.len() + self.data.len()
    }

    pub fn encode(&self) -> Vec<u8> {
        self.encode_prefixed(&[])
    }

    /// Encode this slab image directly behind `prefix`, avoiding a second full
    /// copy of the image bytes when delivering a slab script.
    pub fn encode_with_prefix(self, prefix: &[u8]) -> Vec<u8> {
        let names: Vec<u8> = self
            .imports
            .into_iter()
            .flat_map(|name| name.into_bytes().into_iter().chain([0]))
            .collect();
        let mut words = Vec::with_capacity(WORD * self.words.len());
        for word in self.words {
            words.extend_from_slice(&word.site.to_le_bytes());
            words.extend_from_slice(&word.import.to_le_bytes());
            words.extend_from_slice(&word.addend.to_le_bytes());
        }
        let text_fixups = crate::write::fixups(&self.text_fixups);
        drop(self.text_fixups);
        let data_fixups = crate::write::fixups(&self.data_fixups);
        drop(self.data_fixups);
        let symbols = symbol_table(&self.symbols);
        drop(self.symbols);
        let lens = [
            self.text.len(),
            self.data.len(),
            names.len(),
            words.len(),
            text_fixups.len(),
            data_fixups.len(),
            self.launch.len(),
            symbols.len(),
        ];
        let mut out =
            Vec::with_capacity(prefix.len() + HEADER + lens.iter().copied().sum::<usize>());
        out.extend_from_slice(prefix);
        out.extend_from_slice(&MAGIC);
        for word in [
            self.target.index() as u32,
            self.text_align,
            self.data_align,
            self.entry,
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for len in lens {
            out.extend_from_slice(&(len as u32).to_le_bytes());
        }
        out.extend_from_slice(&self.text);
        drop(self.text);
        out.extend_from_slice(&self.data);
        drop(self.data);
        out.extend_from_slice(&names);
        drop(names);
        out.extend_from_slice(&words);
        drop(words);
        out.extend_from_slice(&text_fixups);
        drop(text_fixups);
        out.extend_from_slice(&data_fixups);
        drop(data_fixups);
        out.extend_from_slice(&self.launch);
        out.extend_from_slice(&symbols);
        out
    }

    fn encode_prefixed(&self, prefix: &[u8]) -> Vec<u8> {
        let names: Vec<u8> = self
            .imports
            .iter()
            .flat_map(|name| name.bytes().chain([0]))
            .collect();
        let mut words = Vec::with_capacity(WORD * self.words.len());
        for word in &self.words {
            words.extend_from_slice(&word.site.to_le_bytes());
            words.extend_from_slice(&word.import.to_le_bytes());
            words.extend_from_slice(&word.addend.to_le_bytes());
        }
        let text_fixups = crate::write::fixups(&self.text_fixups);
        let data_fixups = crate::write::fixups(&self.data_fixups);
        let symbols = symbol_table(&self.symbols);
        let sections: [&[u8]; 8] = [
            &self.text,
            &self.data,
            &names,
            &words,
            &text_fixups,
            &data_fixups,
            &self.launch,
            &symbols,
        ];
        let mut out = Vec::with_capacity(
            prefix.len() + HEADER + sections.iter().map(|s| s.len()).sum::<usize>(),
        );
        out.extend_from_slice(prefix);
        out.extend_from_slice(&MAGIC);
        for word in [
            self.target.index() as u32,
            self.text_align,
            self.data_align,
            self.entry,
        ] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        for section in sections {
            out.extend_from_slice(&(section.len() as u32).to_le_bytes());
        }
        for section in sections {
            out.extend_from_slice(section);
        }
        out
    }

    /// Read an image, checking every length, count, kind and name.
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        let header = bytes
            .get(..HEADER)
            .ok_or("a slab image shorter than its header")?;
        if header[..8] != MAGIC {
            return Err("not a slab image of this revision");
        }
        let word = |i: usize| u32::from_le_bytes(header[8 + 4 * i..12 + 4 * i].try_into().unwrap());
        let target = Target::ALL
            .get(word(0) as usize)
            .copied()
            .ok_or("a slab image for an unknown target")?;
        let mut rest = &bytes[HEADER..];
        let mut take = |n: u32| -> Result<&[u8], &'static str> {
            let n = n as usize;
            if rest.len() < n {
                return Err("a slab image section past its end");
            }
            let (head, tail) = rest.split_at(n);
            rest = tail;
            Ok(head)
        };
        let text = take(word(4))?.to_vec();
        let data = take(word(5))?.to_vec();
        let names = take(word(6))?;
        let words = take(word(7))?;
        let text_fixups = take(word(8))?;
        let data_fixups = take(word(9))?;
        let launch = take(word(10))?.to_vec();
        let symbols = parse_symbols(take(word(11))?, text.len())?;
        if !rest.is_empty() {
            return Err("bytes after a slab image");
        }
        let imports = match names.split_last() {
            None => Vec::new(),
            Some((0, names)) => names
                .split(|&b| b == 0)
                .map(|name| std::str::from_utf8(name).map(str::to_owned))
                .collect::<Result<_, _>>()
                .map_err(|_| "a slab import name that is not UTF-8")?,
            Some(_) => return Err("an unterminated slab import name"),
        };
        if words.len() % WORD != 0 {
            return Err("a slab import word table of partial rows");
        }
        let words = words
            .chunks_exact(WORD)
            .map(|row| Word {
                site: u32::from_le_bytes(row[..4].try_into().unwrap()),
                import: u32::from_le_bytes(row[4..8].try_into().unwrap()),
                addend: i64::from_le_bytes(row[8..].try_into().unwrap()),
            })
            .collect::<Vec<_>>();
        let image = Self {
            target,
            text_align: word(1),
            data_align: word(2),
            entry: word(3),
            text,
            data,
            imports,
            words,
            text_fixups: fixups(text_fixups)?,
            data_fixups: fixups(data_fixups)?,
            launch,
            symbols,
        };
        let data_len = image.data_len() as u64;
        let in_data = |site: u32| u64::from(site) + 8 <= data_len;
        if image.entry as usize >= image.text.len()
            || !image.text_align.is_power_of_two()
            || !image.data_align.is_power_of_two()
        {
            return Err("a slab image entry or alignment out of range");
        }
        if image
            .words
            .iter()
            .any(|w| !in_data(w.site) || w.import as usize >= image.imports.len())
        {
            return Err("a slab import word out of range");
        }
        Ok(image)
    }
}

fn fixups(bytes: &[u8]) -> Result<Vec<Fixup>, &'static str> {
    if bytes.len() % FIXUP != 0 {
        return Err("a slab fixup table of partial rows");
    }
    bytes
        .chunks_exact(FIXUP)
        .map(|row| {
            Ok(Fixup {
                site: u32::from_le_bytes(row[..4].try_into().unwrap()),
                kind: Kind::of(row[4]).ok_or("a slab fixup of unknown kind")?,
                bias: row[5],
                addend: i64::from_le_bytes(row[8..].try_into().unwrap()),
            })
        })
        .collect()
}
