//! A development slab image (Gavel CS-1/CS-3): one program's atoms, linked by
//! `module_link` for a slab host instead of a link editor. It holds the same two
//! bands and closed fixups as a `.hirsel-mod`, but its imports are host symbols by
//! name, which the slab host resolves against itself. A pack loader never reads one.
//!
//! Layout, all integers little-endian:
//! `MAGIC`, then the words target, text alignment, data alignment, entry text
//! offset, and the lengths of text, data, the import name table, import words,
//! text fixups, data fixups and the launch section; then each of those in order.

use crate::{FIXUP, Fixup, Kind};
use hirsel_core_layout::Target;

pub const MAGIC: [u8; 8] = *b"HIRSLAB\x01";
pub const HEADER: usize = 8 + 4 * 11;
/// The bytes of one import word: site, import, addend.
const WORD: usize = 4 + 4 + 8;

/// The longest `#!` line Linux reads (`BINPRM_BUF_SIZE`), its newline included.
pub const LINE: usize = 256;

/// The `#!` line that makes a delivered image a script of the slab host at `host`:
/// executing the file runs `host <file> <arguments>`. None when the line would be
/// longer than [`LINE`], which the kernel refuses to run.
pub fn script_line(host: &[u8]) -> Option<Vec<u8>> {
    let mut line = b"#!".to_vec();
    line.extend_from_slice(host);
    line.push(b'\n');
    (line.len() <= LINE && !host.contains(&b'\n') && !host.contains(&b' ')).then_some(line)
}

/// Where the image of a delivered script whose first bytes are `prefix` starts:
/// after its `#!` line, when the image there is a slab image.
pub fn image_start(prefix: &[u8]) -> Option<usize> {
    let line = prefix.strip_prefix(b"#!")?;
    let end = 2 + line.iter().take(LINE - 2).position(|&b| b == b'\n')? + 1;
    (prefix.get(end..end + 8)? == MAGIC).then_some(end)
}

/// Where the launch section lies in a delivered script whose first
/// `LINE + HEADER` bytes (or all, when it is shorter) are `prefix`; None when it
/// is not a slab script.
pub fn launch_range(prefix: &[u8]) -> Option<std::ops::Range<u64>> {
    let start = image_start(prefix)?;
    let header = prefix.get(start..start + HEADER)?;
    let word = |i: usize| {
        let at = 8 + 4 * i;
        u64::from(u32::from_le_bytes(header[at..at + 4].try_into().unwrap()))
    };
    let at = (start + HEADER) as u64 + (4..10).map(word).sum::<u64>();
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
}

impl Image {
    /// The bytes of the data band, import slots included.
    pub fn data_len(&self) -> usize {
        8 * self.imports.len() + self.data.len()
    }

    pub fn encode(&self) -> Vec<u8> {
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
        let sections: [&[u8]; 7] = [
            &self.text,
            &self.data,
            &names,
            &words,
            &text_fixups,
            &data_fixups,
            &self.launch,
        ];
        let mut out = Vec::with_capacity(HEADER + sections.iter().map(|s| s.len()).sum::<usize>());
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
