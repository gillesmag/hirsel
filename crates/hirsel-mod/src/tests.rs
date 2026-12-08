use crate::{
    BLOCK, Backend, Density, Entry, Fixup, Header, Image, Kind, Malformed, Module, ModuleFile,
    NO_DESCRIPTOR, ROWS, SLOTS, Span,
};
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::Target;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

mod assemble;
mod merkle;

fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

// The hand layout of `sample` from the v2 tables: the 136-byte head, eighteen geometry
// words, eight block digests, then each section padded to eight bytes.
const GEOMETRY: usize = 136;
const TABLE: usize = GEOMETRY + 18 * 4;
const TEXT: usize = TABLE + 8 * 32;
const DATA: usize = TEXT + 16;
const IMPORTS: usize = DATA + SLOTS + 8;
const TEXT_FIXUPS: usize = IMPORTS + 8;
const DATA_FIXUPS: usize = TEXT_FIXUPS + 16;
const ENTRIES: usize = DATA_FIXUPS + 16;
const SPANS: usize = ENTRIES + 80;
const NAMES: usize = SPANS + 16;
const END: usize = NAMES + 8;

/// The digest of one block, restated from the format.
fn block(section: u32, offset: usize, bytes: &[u8]) -> [u8; 32] {
    ContentHash::of_parts(
        "hirsel.mod.v2.block",
        [
            &section.to_le_bytes()[..],
            &0u32.to_le_bytes(),
            &(offset as u64).to_le_bytes(),
            &(bytes.len() as u32).to_le_bytes(),
            bytes,
        ],
    )
    .0
}

/// Write the block table of a module with `sample`'s layout.
fn seal(b: &mut [u8]) {
    let blocks = [
        (0, TEXT, DATA),
        (1, DATA, IMPORTS),
        (2, IMPORTS, TEXT_FIXUPS),
        (3, TEXT_FIXUPS, DATA_FIXUPS),
        (4, DATA_FIXUPS, ENTRIES),
        (5, ENTRIES, SPANS),
        (6, SPANS, NAMES),
        (7, NAMES, END),
    ];
    for (i, (section, from, to)) in blocks.into_iter().enumerate() {
        let digest = block(section, from, &b[from..to]);
        b[TABLE + 32 * i..TABLE + 32 * (i + 1)].copy_from_slice(&digest);
    }
}

/// One packed x86-64 Linux module laid out by hand: 16 bytes of text, the import
/// slots and one data word, row 7 imported, one fixup each way, one entry named `f`.
fn sample() -> Vec<u8> {
    let mut b = vec![0u8; END];
    b[..8].copy_from_slice(b"HIRMOD\0\x03");
    b[13] = Density::Packed as u8;
    b[16] = 1;
    b[24..56].fill(0xa1);
    b[56..88].fill(0xa2);
    b[88..120].fill(0xa3);
    put(&mut b, 120, 64);
    put(&mut b, 124, 64);
    put(&mut b, 128, 72);
    put(&mut b, 132, 8);
    // text, data; imports, entries, cfi and sites; text block 0's fixups, spans and
    // names; data block 0's fixups. Packed, each capacity is its count.
    let words = [
        16,
        SLOTS as u32 + 8,
        1,
        1,
        1,
        1,
        0,
        0,
        0,
        0,
        1,
        1,
        1,
        1,
        1,
        1,
        1,
        1,
    ];
    for (i, word) in words.into_iter().enumerate() {
        put(&mut b, GEOMETRY + 4 * i, word);
    }
    b[TEXT..DATA].fill(0x90);
    put(&mut b, IMPORTS, 7);
    put(&mut b, TEXT_FIXUPS, 9);
    b[TEXT_FIXUPS + 4] = 3;
    b[TEXT_FIXUPS + 5] = 4;
    put(&mut b, TEXT_FIXUPS + 8, SLOTS as u32);
    put(&mut b, DATA_FIXUPS, SLOTS as u32);
    b[DATA_FIXUPS + 4] = 1;
    b[ENTRIES..ENTRIES + 32].fill(0x11);
    b[ENTRIES + 32..ENTRIES + 64].fill(0x22);
    put(&mut b, ENTRIES + 68, NO_DESCRIPTOR);
    put(&mut b, SPANS + 4, 16);
    put(&mut b, SPANS + 8, 1);
    b[NAMES] = b'f';
    seal(&mut b);
    b
}

fn image() -> Image {
    Image {
        header: Header {
            target: Target::X86_64Linux,
            backend: Backend::Cranelift,
            policy: 1,
            abi: ContentHash([0xa1; 32]),
            compiler: ContentHash([0xa2; 32]),
            coreir: ContentHash([0xa3; 32]),
            text_align: 64,
            data_align: 64,
            density: Density::Packed,
        },
        text: vec![0x90; 16],
        data: vec![0; 8],
        imports: vec![7],
        text_fixups: vec![Fixup {
            site: 9,
            kind: Kind::Rel32Data,
            bias: 4,
            addend: SLOTS as i64,
        }],
        data_fixups: vec![Fixup {
            site: SLOTS as u32,
            kind: Kind::Abs64Text,
            bias: 0,
            addend: 0,
        }],
        entries: vec![Entry {
            role: crate::EntryRole::Callable,
            identity: ContentHash([0x11; 32]),
            signature: ContentHash([0x22; 32]),
            text: 0,
            descriptor: NO_DESCRIPTOR,
            waits: false,
        }],
        spans: vec![Span {
            start: 0,
            length: 16,
        }],
        cfi: Vec::new(),
        sites: Vec::new(),
        names: vec!["f".into()],
    }
}

#[test]
fn the_writer_and_reader_agree_with_the_specified_layout() {
    let bytes = sample();
    assert_eq!(image().encode(), bytes);
    let module = Module::parse(&bytes).unwrap();
    let image = image();
    assert_eq!(module.header, image.header);
    assert_eq!(module.text(), &image.text[..]);
    assert_eq!(module.data(), &[0; SLOTS + 8][..]);
    assert_eq!(module.imports().collect::<Vec<_>>(), image.imports);
    assert_eq!(module.text_fixups().collect::<Vec<_>>(), image.text_fixups);
    assert_eq!(module.data_fixups().collect::<Vec<_>>(), image.data_fixups);
    assert_eq!(
        module.entry(&ContentHash([0x11; 32])),
        Some(image.entries[0])
    );
    assert_eq!(module.entry(&ContentHash([0x12; 32])), None);
    assert_eq!(module.spans().collect::<Vec<_>>(), [(image.spans[0], "f")]);
    // The module digest composes the head, the geometry and the block table's Merkle root.
    let root = crate::merkle::merkle_root(&bytes[TABLE..TEXT]);
    let composed = ContentHash::of_parts("hirsel.mod.v2", [&bytes[..TABLE], &root.0]);
    assert_eq!(crate::digest(&bytes), composed);
    assert_eq!(crate::named(&bytes[..]).unwrap().1, composed);
}

/// Edit density leaves every table at least half free: capacities are the powers
/// of two at least twice each count and at least each section's floor, partitioned
/// sections give each partition up to its primary capacity a fixed slot and place
/// overflow partitions in per-capacity Robin Hood tables, and side-table sections
/// and the table-to-text boundary are quantized to powers of two.
#[test]
fn an_edit_density_module_has_the_capacities_its_counts_give() {
    let mut edit = image();
    edit.header.density = Density::Edit;
    let bytes = edit.encode();
    // Front 208 and ten blocks (table ends at 528 -> text starts at 2048);
    // text 16, data SLOTS + 8, imports 32, text fixups 2048, data fixups 1024,
    // entries 640->1024, spans 4096, names 4096, cfi 256, sites 256.
    let text = 2048;
    let fixups = text + 16 + SLOTS + 8 + 32;
    assert_eq!(
        bytes.len(),
        fixups + 2048 + 1024 + 1024 + 4096 + 4096 + 256 + 256
    );
    let parsed = Module::parse(&bytes).unwrap();
    let file = parsed.geometry().file();
    assert_eq!(file.sections[0].0, text);
    assert_eq!(
        file.sections[crate::SectionId::TextFixups as usize].0,
        fixups
    );
    // A record past its partition's count, inside its primary slot.
    let mut padded = bytes.clone();
    padded[fixups + 16 + 4] = Kind::Rel32Data as u8;
    assert_eq!(Module::parse(&padded).err(), Some(Malformed::TextFixups));
    // Nonzero byte in the table-to-text gap is refused by both parse and digest.
    let mut gap = bytes.clone();
    gap[file.front + 32 * file.blocks] = 1;
    assert_eq!(Module::parse(&gap).err(), Some(Malformed::Sections));
    assert_eq!(
        crate::digest(&gap),
        ContentHash::of_parts("hirsel.mod.v2.malformed", [&gap[..]])
    );
    // Nonzero byte in a quantized section's tail (Entries 640..1024).
    let entries_off = file.sections[crate::SectionId::Entries as usize].0;
    let mut tail = bytes.clone();
    tail[entries_off + 900] = 1;
    assert_eq!(Module::parse(&tail).err(), Some(Malformed::Entries));
    // A count over its capacity, and a capacity the count does not give.
    for (word, value) in [(11, 17), (10, 32), (2, 16)] {
        let mut geometry = bytes.clone();
        put(&mut geometry, GEOMETRY + 4 * word, value);
        assert_eq!(
            Module::parse(&geometry).err(),
            Some(Malformed::Geometry),
            "{word}"
        );
    }
}

/// Growing one partition across a power of two moves no later section and touches
/// only its own partition's block inside the primary cap (1 block), or its vacated
/// primary slot and overflow slot when crossing past `primary_cap` (<= 2 blocks).
#[test]
fn growing_a_partition_across_a_power_of_two_moves_no_later_section_or_other_class() {
    use crate::SectionId;
    use std::collections::BTreeMap;

    let build = |extra_spans: usize, extra_fixups: usize| {
        let blocks = 64usize;
        let mut img = image();
        img.header.density = Density::Edit;
        img.text = vec![0x90; blocks * BLOCK];
        img.spans.clear();
        img.names.clear();
        img.text_fixups.clear();
        for b in 0..blocks {
            let base = (b * BLOCK) as u32;
            let n_spans = if b == 0 {
                6
            } else if b == 5 {
                4 + extra_spans
            } else {
                3
            };
            for i in 0..n_spans {
                img.spans.push(Span {
                    start: base + (i as u32) * 32,
                    length: 16,
                });
                img.names.push(format!("fn_{b}_{i}"));
            }
            // Partition 7 crosses primary_cap (128 -> 256, 64 -> 65 fixups) to test
            // the primary-to-overflow transition as well as vacated-slot zero checking.
            let n_fixups = if b == 0 {
                70
            } else if b == 7 {
                64 + extra_fixups
            } else {
                4
            };
            for i in 0..n_fixups {
                img.text_fixups.push(Fixup {
                    site: base + 1024 + (i as u32) * 16,
                    kind: Kind::Rel32Data,
                    bias: 4,
                    addend: SLOTS as i64,
                });
            }
        }
        img.encode()
    };

    let diff_by_section = |before: &[u8], after: &[u8]| {
        let old: BTreeMap<_, _> = Module::parse(before)
            .unwrap()
            .blocks()
            .map(|b| ((b.section, b.index), b.digest))
            .collect();
        let mut changed: BTreeMap<SectionId, usize> = BTreeMap::new();
        for b in Module::parse(after).unwrap().blocks() {
            if old.get(&(b.section, b.index)) != Some(&b.digest) {
                *changed.entry(b.section).or_default() += 1;
            }
        }
        changed
    };

    let base = build(0, 0);
    // Partition 5 crosses Spans cap 8 -> 16 (4 -> 5 spans) inside primary_cap: 1 block.
    let grown_spans = build(1, 0);
    let m_base = Module::parse(&base).unwrap();
    let m_spans = Module::parse(&grown_spans).unwrap();
    assert_eq!(m_base.geometry().file(), m_spans.geometry().file());
    let span_diff = diff_by_section(&base, &grown_spans);
    assert_eq!(
        span_diff.get(&SectionId::Spans).copied().unwrap_or(0),
        1,
        "{span_diff:?}"
    );
    assert_eq!(
        span_diff.get(&SectionId::Names).copied().unwrap_or(0),
        1,
        "{span_diff:?}"
    );
    for untouched in [
        SectionId::Text,
        SectionId::Data,
        SectionId::Imports,
        SectionId::TextFixups,
        SectionId::DataFixups,
        SectionId::Entries,
        SectionId::Cfi,
        SectionId::Sites,
    ] {
        assert_eq!(
            span_diff.get(&untouched).copied().unwrap_or(0),
            0,
            "{untouched:?}: {span_diff:?}"
        );
    }

    // Partition 7 crosses TextFixups primary_cap 128 -> 256 (64 -> 65 fixups), leaving
    // all later sections untouched and refusing any nonzero byte in its vacated primary slot.
    let grown_fixups = build(0, 1);
    let m_fixups = Module::parse(&grown_fixups).unwrap();
    assert_eq!(m_base.geometry().file(), m_fixups.geometry().file());
    let fixup_diff = diff_by_section(&base, &grown_fixups);
    assert!(
        fixup_diff.get(&SectionId::TextFixups).copied().unwrap_or(0) <= 2,
        "{fixup_diff:?}"
    );
    let tf_sec = m_fixups.geometry().file().sections[SectionId::TextFixups as usize].0;
    let mut dirty_vacated = grown_fixups.clone();
    dirty_vacated[tf_sec + 7 * 2048] = 1;
    assert_eq!(
        Module::parse(&dirty_vacated).err(),
        Some(Malformed::TextFixups)
    );
    for untouched in [
        SectionId::Text,
        SectionId::Data,
        SectionId::Imports,
        SectionId::DataFixups,
        SectionId::Entries,
        SectionId::Spans,
        SectionId::Names,
        SectionId::Cfi,
        SectionId::Sites,
    ] {
        assert_eq!(
            fixup_diff.get(&untouched).copied().unwrap_or(0),
            0,
            "{untouched:?}: {fixup_diff:?}"
        );
    }
}

/// Each fixup, span and name lives in the partition of the band block its offset
/// falls in. Moving a record into the neighbouring partition keeps every byte in
/// place and changes only the geometry's counts.
#[test]
fn a_record_in_the_wrong_partition_is_refused() {
    let moved = |image: Image, words: &[(usize, u32)]| {
        let mut bytes = image.encode();
        Module::parse(&bytes).unwrap();
        for &(word, value) in words {
            put(&mut bytes, GEOMETRY + 4 * word, value);
        }
        Module::parse(&bytes).err()
    };
    let wide = || {
        let mut wide = image();
        wide.text = vec![0x90; BLOCK + 16];
        wide.spans[0].length = BLOCK as u32 + 16;
        wide
    };

    // Text block 1's fixup counted in block 0: words 10-11 and 16-17.
    let mut text = wide();
    text.text_fixups[0].site = BLOCK as u32 + 9;
    let words = [(10, 1), (11, 1), (16, 0), (17, 0)];
    assert_eq!(moved(text, &words), Some(Malformed::TextFixups));

    // Block 1's span and name counted in block 0: words 12-15 and 18-21.
    let mut spans = wide();
    spans.spans = vec![
        Span {
            start: 0,
            length: 16,
        },
        Span {
            start: BLOCK as u32,
            length: 16,
        },
    ];
    spans.names = vec!["f".into(), "g".into()];
    let words = [
        (12, 2),
        (13, 2),
        (14, 2),
        (15, 2),
        (18, 0),
        (19, 0),
        (20, 0),
        (21, 0),
    ];
    assert_eq!(moved(spans, &words), Some(Malformed::Spans));

    // Data block 1's fixup counted in block 0: words 16-19 (one text block).
    let mut data = image();
    data.data = vec![0; BLOCK];
    data.data_fixups[0].site = BLOCK as u32 + 8;
    let words = [(16, 1), (17, 1), (18, 0), (19, 0)];
    assert_eq!(moved(data, &words), Some(Malformed::DataFixups));
}

#[test]
fn an_entry_descriptor_is_three_whole_words_of_data_past_the_import_slots() {
    // 40 bytes past the slots: a descriptor's three words fit at the slots' end and
    // 8 and 16 past it, and nowhere else.
    let described = |descriptor| {
        let mut image = image();
        image.data = vec![0; 40];
        image.entries[0].descriptor = descriptor;
        Module::parse(&image.encode()).map(|_| ())
    };
    let slots = SLOTS as u32;
    for fits in [slots, slots + 8, slots + 16] {
        assert_eq!(described(fits), Ok(()), "{fits}");
    }
    for refused in [
        slots - 8,
        slots + 4,
        slots + 12,
        slots + 24,
        slots + 32,
        slots + 40,
    ] {
        assert_eq!(described(refused), Err(Malformed::Entries), "{refused}");
    }
}

#[test]
fn a_module_that_breaks_one_rule_is_refused() {
    use Malformed::*;
    let rows = ROWS.len() as u32;
    let slots = SLOTS as u32;
    let (tf, df) = (TEXT_FIXUPS, DATA_FIXUPS);
    let cases: &[(&str, usize, u32, Malformed)] = &[
        ("version", 4, u32::from_le_bytes(*b"OD\0\x02"), Magic),
        ("target", 8, 5, Header),
        ("backend", 12, 0x0102, Header),
        ("density", 12, 0x0200, Header),
        ("reserved header byte", 12, 0x1_0100, Header),
        ("undefined policy bit", 16, 2, Header),
        ("text alignment", 120, 48, Header),
        ("data alignment", 124, 32, Header),
        ("geometry length", 128, 64, Geometry),
        ("block count", 132, 9, Geometry),
        ("data shorter than its slots", GEOMETRY + 4, 8, Geometry),
        ("capacity past its count", GEOMETRY + 8, 2, Geometry),
        ("count past its capacity", GEOMETRY + 12, 2, Geometry),
        ("text length", GEOMETRY, 24, Sections),
        ("import row", IMPORTS, rows, Imports),
        ("import padding", IMPORTS + 4, 1, Sections),
        ("import slot content", DATA, 1, Imports),
        ("aarch64 kind in x86-64 text", tf + 4, 0x0004, TextFixups),
        ("data kind in text", tf + 4, 0x0002, TextFixups),
        ("bias", tf + 4, 0x0903, TextFixups),
        ("fixup record padding", tf + 4, 0x1_0403, TextFixups),
        ("text site past text", tf, 13, TextFixups),
        ("instruction past text", tf + 4, 0x0803, TextFixups),
        ("text addend past data", tf + 8, slots + 9, TextFixups),
        ("negative addend", tf + 12, u32::MAX, TextFixups),
        ("data site in an import slot", df, slots - 8, DataFixups),
        ("data site past data", df, slots + 1, DataFixups),
        ("text kind in data", df + 4, 0x0403, DataFixups),
        ("data addend past text", df + 8, 17, DataFixups),
        ("entry off a span start", ENTRIES + 64, 4, Entries),
        ("descriptor past data", ENTRIES + 68, slots, Entries),
        ("descriptor in an import slot", ENTRIES + 68, 0, Entries),
        ("waits", ENTRIES + 72, 2, Entries),
        ("unknown entry role", ENTRIES + 76, 7, Entries),
        ("span past text", SPANS + 4, 17, Spans),
        ("empty span", SPANS + 4, 0, Spans),
        ("name past the names", SPANS + 8, 2, Names),
        ("unnamed bytes", SPANS + 8, 0, Names),
    ];
    for (name, at, value, error) in cases {
        let mut bytes = sample();
        put(&mut bytes, *at, *value);
        assert_eq!(Module::parse(&bytes).err(), Some(*error), "{name}");
    }

    let mut utf8 = sample();
    utf8[NAMES] = 0xff;
    assert_eq!(Module::parse(&utf8).err(), Some(Names));
    let mut padding = sample();
    padding[NAMES + 2] = 1;
    assert_eq!(Module::parse(&padding).err(), Some(Sections));
    let mut trailing = sample();
    trailing.extend_from_slice(&[0; 8]);
    assert_eq!(Module::parse(&trailing).err(), Some(Sections));

    // Two fixups on one field, and two entries with one identity.
    let mut twice = image();
    twice.text_fixups.push(Fixup {
        site: 11,
        ..twice.text_fixups[0]
    });
    assert_eq!(Module::parse(&twice.encode()).err(), Some(TextFixups));
    let mut twice = image();
    twice.entries.push(twice.entries[0]);
    assert_eq!(Module::parse(&twice.encode()).err(), Some(Entries));

    // AArch64 text: an instruction field is a whole aligned instruction word.
    let mut arm = image();
    arm.header.target = Target::Aarch64Linux;
    arm.text_fixups[0] = Fixup {
        site: 4,
        kind: Kind::PageData,
        bias: 0,
        addend: SLOTS as i64,
    };
    assert!(Module::parse(&arm.clone().encode()).is_ok());
    arm.text_fixups[0].site = 6;
    assert_eq!(Module::parse(&arm.clone().encode()).err(), Some(TextFixups));
    arm.text_fixups[0] = image().text_fixups[0];
    assert_eq!(Module::parse(&arm.encode()).err(), Some(TextFixups));
}

/// The block table binds every byte: a changed table entry, or a changed block
/// under its old entry, gives no module's digest, and a changed block with a
/// table to match gives another digest.
#[test]
fn a_tampered_block_table_fails_the_composed_digest() {
    let bytes = sample();
    let good = crate::digest(&bytes);
    let malformed = |b: &[u8]| ContentHash::of_parts("hirsel.mod.v2.malformed", [b]);
    let streamed = |b: &[u8]| crate::assemble(b, good, None).map(|a| a.module.digest());

    let mut entry = bytes.clone();
    entry[TABLE + 3 * 32] ^= 1;
    assert!(Module::parse(&entry).is_ok());
    assert_eq!(crate::digest(&entry), malformed(&entry));
    assert!(streamed(&entry).is_err());

    let mut body = bytes.clone();
    body[TEXT + 3] = 0xcc;
    assert!(Module::parse(&body).is_ok());
    assert_eq!(crate::digest(&body), malformed(&body));
    assert!(streamed(&body).is_err());

    seal(&mut body);
    assert_ne!(crate::digest(&body), good);
    assert_eq!(crate::named(&body[..]).unwrap().1, crate::digest(&body));
    assert!(streamed(&body).is_err());
}

/// A file that refuses every write after the first at `cut`: a writer killed
/// part way through.
struct Cut {
    file: Cursor<Vec<u8>>,
    cut: u64,
    reached: bool,
}

impl Read for Cut {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}
impl Seek for Cut {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.file.seek(to)
    }
}
impl Write for Cut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.reached {
            return Err(io::Error::other("cut"));
        }
        self.reached = self.file.position() == self.cut;
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl ModuleFile for Cut {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }
}

/// Written over a module of the same geometry, a module stores only the blocks
/// that changed and ends with the bytes a fresh write gives, even over a write
/// that was cut short.
#[test]
fn a_write_over_a_module_stores_only_the_changed_blocks() {
    let mut edited = image();
    edited.text[3] = 0xcc;
    let mut file = Cursor::new(sample());
    let written = edited.clone().write_and_digest(&mut file).unwrap();
    assert_eq!(file.get_ref(), &edited.clone().encode());
    assert_eq!((written.blocks, written.stored), (8, 1));
    assert_eq!(written.digest, crate::digest(file.get_ref()));

    // A new geometry rewrites the file.
    let mut grown = edited.clone();
    grown.imports.push(9);
    let written = grown.clone().write_and_digest(&mut file).unwrap();
    assert_eq!(file.get_ref(), &grown.encode());
    assert_eq!(written.stored, written.blocks);

    // At edit density a new record within its capacity changes a count in the
    // geometry but moves no block, so only the imports block is stored again.
    let mut spaced = image();
    spaced.header.density = Density::Edit;
    let mut file = Cursor::new(spaced.clone().encode());
    spaced.imports.push(9);
    let written = spaced.clone().write_and_digest(&mut file).unwrap();
    assert_eq!(file.get_ref(), &spaced.encode());
    assert_eq!(written.stored, 1);

    // Killed after storing the text block, before the table: the next write may
    // not trust the old table.
    let mut cut = Cut {
        file: Cursor::new(sample()),
        cut: TEXT as u64,
        reached: false,
    };
    assert!(edited.write_and_digest(&mut cut).is_err());
    let mut file = cut.file;
    image().write_and_digest(&mut file).unwrap();
    assert_eq!(file.into_inner(), sample());
}

/// A module comes off a socket: no prefix and no corrupted word may panic the reader.
#[test]
fn truncated_and_corrupted_modules_are_refused_without_a_panic() {
    let bytes = sample();
    for length in 0..bytes.len() {
        assert!(Module::parse(&bytes[..length]).is_err(), "prefix {length}");
    }
    let unread = |at: usize| (24..120).contains(&at) || (TABLE..TEXT).contains(&at);
    for at in (0..bytes.len() - 3).filter(|&at| !unread(at)) {
        for value in [0, 1, 7, 8, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
            let mut bytes = bytes.clone();
            put(&mut bytes, at, value);
            if let Ok(module) = Module::parse(&bytes) {
                let _ = (module.spans().count(), module.blocks().count());
                let _ = (module.imports().count(), module.entries().count());
                let _ = (module.text_fixups().count(), module.data_fixups().count());
            }
            let _ = crate::digest(&bytes);
        }
    }
}

#[test]
fn the_row_table_is_strictly_sorted_for_lookup() {
    assert!(ROWS.windows(2).all(|pair| pair[0].0 < pair[1].0));
}

#[test]
fn abi_revision_is_bumped_and_sites_section_is_validated() {
    use hirsel_core_layout::source_positions;

    assert_eq!(crate::ABI, 20);
    let limit = crate::row("hirsel_core_byte_grant").unwrap();
    assert_eq!(ROWS[limit as usize].1, crate::Class::Metered);
    let release = crate::row("hirsel_core_arc_decrement_for_replay").unwrap();
    assert_eq!(ROWS[release as usize].1, crate::Class::Metered);
    let owner_row = crate::row("hirsel_core_cause_owner").expect("cause owner row");
    assert_eq!(ROWS[owner_row as usize].1, crate::Class::Pure);
    for code_sym in [
        "hirsel_core_code_activate",
        "hirsel_core_code_bind",
        "hirsel_core_code_dispatch_begin",
        "hirsel_core_code_dispatch_end",
        "hirsel_core_code_drop",
        "hirsel_core_code_identity",
        "hirsel_core_code_load",
        "hirsel_core_code_revision",
        "hirsel_core_code_share",
        "hirsel_core_code_slot_drop",
        "hirsel_core_code_slot_new",
    ] {
        let idx = crate::row(code_sym).expect(code_sym);
        assert_eq!(ROWS[idx as usize].1, crate::Class::Metered);
    }

    // Valid sites table passes parsing.
    let encoded = source_positions::encode("line1\nline2\nfail");
    let sites = source_positions::encode_source_table(&[("app/main.hirsel", 1, &encoded, [0; 32])]);
    let mut good = image();
    good.sites = sites.clone();
    let raw = good.encode();
    let parsed = Module::parse(&raw).unwrap();
    assert_eq!(parsed.sites(), &sites[..]);

    // Malformed sites tables are refused with Malformed::Sites.
    for bad_sites in [
        vec![1, 2, 3], // truncated header
        {
            let mut v = 1u64.to_le_bytes().to_vec();
            v.extend_from_slice(&[0; 20]); // truncated row
            v
        },
        source_positions::encode_source_table(&[
            ("a.hirsel", 20, &encoded, [0; 32]),
            ("b.hirsel", 10, &encoded, [0; 32]), // unsorted starts
        ]),
        {
            let mut v =
                source_positions::encode_source_table(&[("a.hirsel", 1, &encoded, [0; 32])]);
            // Corrupt path bytes to invalid UTF-8.
            v[8 + source_positions::SOURCE_ROW_BYTES] = 0xff;
            v
        },
    ] {
        let mut bad = image();
        bad.sites = bad_sites;
        assert_eq!(Module::parse(&bad.encode()).err(), Some(Malformed::Sites));
    }
}

// tools/decoder-fuzz builds this crate's test configuration with the libFuzzer
// callback for nightly discovery. No other build compiles it.
#[cfg(fuzzing)]
#[path = "../../../tools/decoder-fuzz/host_target.rs"]
mod host_target;
#[derive(Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Facts {
    backend: String,
    target: u32,
    policy: u64,
    text_align: u32,
    data_align: u32,
    text: usize,
    data: usize,
    imports: usize,
    text_fixups: usize,
    data_fixups: usize,
    entries: usize,
    spans: usize,
    cfi: usize,
    sites: usize,
    names: Vec<String>,
}

#[derive(Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Observed {
    Parsed(Facts),
    Malformed(String),
}

/// The owner predicate of the module reader. Bytes the structural reader
/// accepts go on to every checked view, and the writer must give the same
/// bytes back for what the views hold.
fn observe(bytes: &[u8]) -> Observed {
    let module = match Module::parse(bytes) {
        Ok(module) => module,
        Err(malformed) => return Observed::Malformed(format!("{malformed:?}")),
    };
    let imports: Vec<u32> = module.imports().collect();
    let entries: Vec<Entry> = module.entry_records().collect();
    let (spans, names): (Vec<Span>, Vec<String>) = module
        .spans()
        .map(|(span, name)| (span, name.to_owned()))
        .unzip();
    for entry in module.entries() {
        assert_eq!(module.entry(&entry.identity), Some(entry));
    }
    let literals = module.literals();
    assert_eq!(literals.start, SLOTS);
    assert_eq!(literals.end, module.data().len());
    let image = Image {
        header: module.header,
        text: module.text().to_vec(),
        data: module.data()[literals.start..].to_vec(),
        imports,
        text_fixups: module.text_fixups().collect(),
        data_fixups: module.data_fixups().collect(),
        entries,
        spans,
        cfi: module.cfi().to_vec(),
        sites: module.sites().to_vec(),
        names,
    };
    let facts = Facts {
        backend: match image.header.backend {
            Backend::Cranelift => "cranelift".into(),
            Backend::Llvm => "llvm".into(),
        },
        target: image.header.target.index() as u32,
        policy: image.header.policy,
        text_align: image.header.text_align,
        data_align: image.header.data_align,
        text: image.text.len(),
        data: module.data().len(),
        imports: image.imports.len(),
        text_fixups: image.text_fixups.len(),
        data_fixups: image.data_fixups.len(),
        entries: image.entries.len(),
        spans: image.spans.len(),
        cfi: image.cfi.len(),
        sites: image.sites.len(),
        names: image.names.clone(),
    };
    assert!(
        image.encode() == bytes,
        "the writer does not give back an accepted module"
    );
    Observed::Parsed(facts)
}

/// Discovery's entry to the owner predicate. `expect` is a declared status
/// that the observation must also meet. Returns the observation.
#[cfg(fuzzing)]
fn discovered(input: &[u8], _schedule: usize, expect: Option<&str>) -> String {
    let observation = match observe(input) {
        Observed::Parsed(facts) => format!(
            "parsed {} text={} data={} imports={} entries={} spans={}",
            facts.backend, facts.text, facts.data, facts.imports, facts.entries, facts.spans
        ),
        Observed::Malformed(table) => format!("malformed {table}"),
    };
    if let Some(expect) = expect {
        let status = observation.split(' ').next().unwrap();
        assert_eq!(status, expect, "discovered: declared status");
    }
    observation
}

#[test]
fn reviewed_module() {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Limits {
        bytes: usize,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Setup {
        backend: String,
        product: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Schedule {
        kind: String,
    }
    type Case = hirsel_reviewed_corpus::Case<Limits, Setup, Observed, Schedule>;
    let cases: Vec<(Case, Vec<u8>)> = hirsel_reviewed_corpus::read(
        hirsel_reviewed_corpus::MODULE,
        "module",
        "reviewed_module",
        "hirsel-mod",
        "pack2-layout",
    )
    .unwrap();
    let mut products = Vec::new();
    let mut refused = 0;
    for (case, bytes) in cases {
        let id = &case.id;
        assert!(bytes.len() <= case.limits.bytes, "{id}");
        assert!(
            matches!(case.schedules.as_slice(), [one] if one.kind == "contiguous"),
            "{id}"
        );
        // Two replays, each over its own copy of the bytes.
        let first = observe(&bytes.clone());
        assert_eq!(observe(&bytes.clone()), first, "{id}: replay");
        assert_eq!(first, case.expected, "{id}");
        match &first {
            Observed::Parsed(facts) => {
                assert_eq!(case.setup.product, "compiler", "{id}");
                assert_eq!(facts.backend, case.setup.backend, "{id}");
                products.push(facts.backend.clone());
                eprintln!(
                    "{id}: parsed {} bytes twice, {} entries, {} spans, writer agrees",
                    bytes.len(),
                    facts.entries,
                    facts.spans
                );
            }
            Observed::Malformed(table) => {
                assert_eq!(case.setup.product, "edited", "{id}");
                refused += 1;
                eprintln!("{id}: malformed {table} twice");
            }
        }
    }
    // One trusted product of each backend, and refusals of the structural reader.
    assert_eq!(products, ["cranelift", "llvm"]);
    assert!(refused > 0);
}
