use super::*;
use hirsel_core_layout::Target;
use hirsel_mod::{Backend, Module};
use object::write::{Object, Relocation, SectionId, Symbol, SymbolId, SymbolSection as Home};
use object::{
    Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
};

const ENTRY: &str = "haaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn header() -> Header {
    Header {
        target: Target::X86_64Linux,
        backend: Backend::Cranelift,
        policy: 0,
        abi: ContentHash([1; 32]),
        compiler: ContentHash([2; 32]),
        coreir: ContentHash([3; 32]),
        text_align: 0,
        data_align: 0,
        density: hirsel_mod::Density::Packed,
    }
}

fn section(
    object: &mut Object<'_>,
    name: &str,
    kind: SectionKind,
    bytes: &[u8],
    align: u64,
) -> SectionId {
    let segment = match object.format() {
        BinaryFormat::MachO => b"__TEXT".to_vec(),
        _ => Vec::new(),
    };
    let id = object.add_section(segment, name.as_bytes().to_vec(), kind);
    object.append_section_data(id, bytes, align);
    id
}

fn symbol(
    object: &mut Object<'_>,
    name: &str,
    home: Option<(SectionId, u64)>,
    global: bool,
) -> SymbolId {
    object.add_symbol(Symbol {
        name: name.as_bytes().to_vec(),
        value: 0,
        size: home.map_or(0, |(_, size)| size),
        kind: SymbolKind::Text,
        scope: if global {
            SymbolScope::Linkage
        } else {
            SymbolScope::Compilation
        },
        weak: false,
        section: home.map_or(Home::Undefined, |(id, _)| Home::Section(id)),
        flags: SymbolFlags::None,
    })
}

fn relocate(
    object: &mut Object<'_>,
    at: SectionId,
    offset: u64,
    symbol: SymbolId,
    r_type: elf::RelocationType,
    addend: i64,
) {
    let flags = RelocationFlags::Elf { r_type };
    object
        .add_relocation(
            at,
            Relocation {
                offset,
                symbol,
                addend,
                flags,
            },
        )
        .unwrap();
}

fn x86() -> Object<'static> {
    Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little)
}

fn root() -> [Root<'static>; 1] {
    [Root {
        role: hirsel_mod::EntryRole::Program,
        identity: None,
        symbol: ENTRY,
        descriptor: None,
        signature: ContentHash([9; 32]),
        waits: false,
    }]
}

#[test]
fn elf_function_size_must_fit_the_module_span() {
    let mut object = x86();
    let code = section(&mut object, ".text.a", SectionKind::Text, &[0xc3], 16);
    let entry = symbol(&mut object, ENTRY, Some((code, 1)), true);
    let bytes = object.write().unwrap();
    let image = link(header(), &[&bytes], &root(), vec![], None).unwrap();
    assert_eq!(image.spans[0].length, 1);

    for size in [u64::from(u32::MAX) + 1, u64::from(u32::MAX) + 2] {
        object.symbol_mut(entry).size = size;
        let bytes = object.write().unwrap();
        let Err(error) = link(header(), &[&bytes], &root(), vec![], None) else {
            panic!("accepted an ELF function declaring {size} bytes");
        };
        assert_eq!(error, "function symbol size exceeds a module's 4 GiB");
    }
}

/// An entry whose one pointer load reads `import`, or whose one address word is in a
/// section of `kind`.
fn reaching(import: &str, kind: SectionKind) -> Vec<u8> {
    let mut object = x86();
    let code = section(
        &mut object,
        ".text.a",
        SectionKind::Text,
        &[0x48, 0x8b, 0x05, 0, 0, 0, 0, 0xc3],
        16,
    );
    symbol(&mut object, ENTRY, Some((code, 8)), true);
    let target = if kind == SectionKind::Text {
        symbol(&mut object, import, None, true)
    } else {
        let cell = section(&mut object, ".cell", kind, &[0; 8], 8);
        symbol(&mut object, "cell", Some((cell, 8)), false)
    };
    relocate(
        &mut object,
        code,
        3,
        target,
        elf::R_X86_64_REX_GOTPCRELX,
        -4,
    );
    object.write().unwrap()
}

/// Calls, pointer loads and address words resolve to the values the layout fixes.
/// Every expected number is derived by hand from the layout rules of PACK-2: text
/// sections in order at their alignment with trap fill, import slots first in data.
#[test]
fn a_link_resolves_each_reference_kind_to_its_laid_out_target() {
    let mut object = x86();
    #[rustfmt::skip]
    let a = [
        0xe8, 0, 0, 0, 0,             // 0: call b
        0x48, 0x8b, 0x05, 0, 0, 0, 0, // 5: mov rax, [rip + alloc slot]
        0x48, 0x8b, 0x0d, 0, 0, 0, 0, // 12: mov rcx, [rip + &k], taken as lea
        0xc3,                         // 19
    ];
    let code = section(&mut object, ".text.a", SectionKind::Text, &a, 16);
    let other = section(&mut object, ".text.b", SectionKind::Text, &[0xc3], 16);
    let mut words = [0x11; 16];
    words[8..].fill(0);
    let constant = section(
        &mut object,
        ".rodata.k",
        SectionKind::ReadOnlyData,
        &words,
        8,
    );
    // Nothing reaches this section, so its unknown import is not a refusal.
    let dead = section(
        &mut object,
        ".text.dead",
        SectionKind::Text,
        &[0xe8, 0, 0, 0, 0],
        16,
    );
    symbol(&mut object, ENTRY, Some((code, 20)), true);
    let b = symbol(&mut object, "b", Some((other, 1)), false);
    let k = symbol(&mut object, "k", Some((constant, 16)), false);
    let alloc = symbol(&mut object, "hirsel_core_alloc", None, true);
    let unknown = symbol(&mut object, "not_a_row", None, true);
    relocate(&mut object, code, 1, b, elf::R_X86_64_PLT32, -4);
    relocate(&mut object, code, 8, alloc, elf::R_X86_64_REX_GOTPCRELX, -4);
    relocate(&mut object, code, 15, k, elf::R_X86_64_REX_GOTPCRELX, -4);
    relocate(&mut object, constant, 8, b, elf::R_X86_64_64, 0);
    relocate(&mut object, dead, 1, unknown, elf::R_X86_64_PLT32, -4);
    let bytes = object.write().unwrap();

    let image = link(header(), &[&bytes], &root(), vec![], None)
        .unwrap()
        .encode();
    let module = Module::parse(&image).unwrap();
    let text = module.text();
    // Derived by hand. The stub slots of the 395 rows (6320 bytes) round up to a
    // page, so the text cells start at 8192. Packed, each class has one slot per
    // cell, and the tables follow by size: `.text.b` (1 byte) takes the 16-byte
    // class at 8192, `.text.a` (20 bytes) the 32-byte class at 8208. The data cells
    // start at the page past the 3160 bytes of slots: `k` at 4096.
    let (a, b, k) = (8208usize, 8192usize, 4096usize);
    assert_eq!(text.len(), 8240);
    assert!(text[..b].iter().all(|byte| *byte == 0xcc));
    assert!(text[a + 20..].iter().all(|byte| *byte == 0xcc));
    assert_eq!(
        text[a + 1..a + 5],
        (b as i32 - (a as i32 + 5)).to_le_bytes()
    );
    assert_eq!(text[a + 13], 0x8d);
    let alloc = hirsel_mod::row("hirsel_core_alloc").unwrap();
    assert_eq!(module.imports().collect::<Vec<_>>(), [alloc]);
    assert_eq!(module.data().len(), k + 16);
    assert_eq!(module.data()[k..k + 8], [0x11; 8]);
    assert_eq!(
        module.text_fixups().collect::<Vec<_>>(),
        [
            Fixup {
                site: a as u32 + 8,
                kind: Kind::Rel32Data,
                bias: 4,
                addend: 8 * i64::from(alloc)
            },
            Fixup {
                site: a as u32 + 15,
                kind: Kind::Rel32Data,
                bias: 4,
                addend: k as i64
            },
        ]
    );
    assert_eq!(
        module.data_fixups().collect::<Vec<_>>(),
        [Fixup {
            site: k as u32 + 8,
            kind: Kind::Abs64Text,
            bias: 0,
            addend: b as i64
        }]
    );
    assert_eq!(
        module.entries().collect::<Vec<_>>(),
        [Entry {
            role: hirsel_mod::EntryRole::Program,
            identity: ContentHash([0xaa; 32]),
            signature: ContentHash([9; 32]),
            text: a as u32,
            descriptor: NO_DESCRIPTOR,
            waits: false,
        }]
    );
    assert_eq!(
        module.spans().collect::<Vec<_>>(),
        [
            (
                Span {
                    start: b as u32,
                    length: 1
                },
                "b"
            ),
            (
                Span {
                    start: a as u32,
                    length: 20
                },
                ENTRY
            ),
        ]
    );
}

/// The aarch64 forms: a `bl` is encoded in its 26-bit word field, and a GOT pair
/// becomes a page fixup and a load fixup against the slot it reads. Derived by hand:
/// the 4104 bytes of `.text.a` (aligned to 4) take the class of 4440 (16, 20, 28,
/// 36, ... each a quarter more, rounded to 4) at 8192, the first table; `.text.b`
/// takes the 16-byte class at the next multiple of 16 past it, 12640. The data
/// cells `k` and the pointer to it share the 8-byte class: two slots at 4096.
#[test]
fn a_link_resolves_the_aarch64_reference_forms() {
    for (format, target) in [
        (BinaryFormat::Elf, Target::Aarch64Linux),
        (BinaryFormat::MachO, Target::Aarch64Darwin),
    ] {
        let mut object = Object::new(format, Architecture::Aarch64, Endianness::Little);
        let words: [u32; 8] = [
            0x9400_0000, // 0: bl b
            0x9000_0000, // 4: adrp x0, slot of alloc
            0xf940_0000, // 8: ldr x0, [x0, low 12 of the slot]
            0x9000_0001, // 12: adrp x1, slot of &k
            0xf940_0021, // 16: ldr x1, [x1, low 12 of the slot]
            0xd65f_03c0, // 20: ret
            0x9000_0002, // 24: adrp x2, b
            0x9100_0042, // 28: add x2, x2, low 12 of b
        ];
        let mut a_bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        a_bytes.resize(4104, 0);
        let code = section(&mut object, ".text.a", SectionKind::Text, &a_bytes, 4);
        let other = section(
            &mut object,
            ".text.b",
            SectionKind::Text,
            &0xd65f_03c0u32.to_le_bytes(),
            16,
        );
        let constant = section(
            &mut object,
            ".rodata.k",
            SectionKind::ReadOnlyData,
            &[0x11; 8],
            8,
        );
        symbol(&mut object, ENTRY, Some((code, 32)), true);
        let b = symbol(&mut object, "b", Some((other, 4)), false);
        let k = symbol(&mut object, "k", Some((constant, 8)), false);
        let alloc = symbol(&mut object, "hirsel_core_alloc", None, true);
        for (at, symbol, elf_kind, mach_kind, pc_relative) in [
            (
                0,
                b,
                elf::R_AARCH64_CALL26,
                object::macho::ARM64_RELOC_BRANCH26,
                true,
            ),
            (
                4,
                alloc,
                elf::R_AARCH64_ADR_GOT_PAGE,
                object::macho::ARM64_RELOC_GOT_LOAD_PAGE21,
                true,
            ),
            (
                8,
                alloc,
                elf::R_AARCH64_LD64_GOT_LO12_NC,
                object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
                false,
            ),
            (
                12,
                k,
                elf::R_AARCH64_ADR_GOT_PAGE,
                object::macho::ARM64_RELOC_GOT_LOAD_PAGE21,
                true,
            ),
            (
                16,
                k,
                elf::R_AARCH64_LD64_GOT_LO12_NC,
                object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
                false,
            ),
            (
                24,
                b,
                elf::R_AARCH64_ADR_PREL_PG_HI21,
                object::macho::ARM64_RELOC_PAGE21,
                true,
            ),
            (
                28,
                b,
                elf::R_AARCH64_ADD_ABS_LO12_NC,
                object::macho::ARM64_RELOC_PAGEOFF12,
                false,
            ),
        ] {
            let flags = match target.object_format() {
                ObjectFormat::Elf => RelocationFlags::Elf { r_type: elf_kind },
                ObjectFormat::MachO => RelocationFlags::MachO {
                    r_type: mach_kind,
                    r_pcrel: pc_relative,
                    r_length: 2,
                },
            };
            object
                .add_relocation(
                    code,
                    Relocation {
                        offset: at,
                        symbol,
                        addend: 0,
                        flags,
                    },
                )
                .unwrap();
        }
        let bytes = object.write().unwrap();

        let header = Header { target, ..header() };
        let image = link(header, &[&bytes], &root(), vec![], None)
            .unwrap()
            .encode();
        let module = Module::parse(&image).unwrap();
        let text = module.text();
        let (a, b) = (8192usize, 12640usize);
        assert_eq!(text.len(), b + 16);
        // b is 4448 bytes ahead: 0x458 instructions.
        assert_eq!(text[a..a + 4], 0x9400_0458u32.to_le_bytes());
        assert_eq!(module.header.text_align, 4096);
        // One page from 0x2000 to 0x3000, then b's 0x160 within its page.
        assert_eq!(text[a + 24..a + 28], 0xb000_0002u32.to_le_bytes());
        assert_eq!(text[a + 28..a + 32], 0x9105_8042u32.to_le_bytes());
        // The pointer loads stay loads, and the rest of the cells trap.
        assert_eq!(text[a + 4..a + 24], a_bytes[4..24]);
        let brk = 0xd420_0000u32.to_le_bytes();
        for at in (a + 4104..b).step_by(4).chain((0..a).step_by(4)) {
            assert_eq!(text[at..at + 4], brk, "{at}");
        }
        let k_at = module.data()[4096..4112]
            .chunks(8)
            .position(|word| word == [0x11; 8])
            .map(|cell| 4096 + 8 * cell)
            .unwrap();
        let pointer = 4096 + 4104 - k_at;
        let alloc = 8 * i64::from(hirsel_mod::row("hirsel_core_alloc").unwrap());
        assert_eq!(
            module.text_fixups().collect::<Vec<_>>(),
            [
                Fixup {
                    site: a as u32 + 4,
                    kind: Kind::PageData,
                    bias: 0,
                    addend: alloc
                },
                Fixup {
                    site: a as u32 + 8,
                    kind: Kind::Low12LoadData,
                    bias: 0,
                    addend: alloc
                },
                Fixup {
                    site: a as u32 + 12,
                    kind: Kind::PageData,
                    bias: 0,
                    addend: pointer as i64
                },
                Fixup {
                    site: a as u32 + 16,
                    kind: Kind::Low12LoadData,
                    bias: 0,
                    addend: pointer as i64
                },
            ]
        );
        assert_eq!(module.data().len(), 4112);
        assert_eq!(
            module.data_fixups().collect::<Vec<_>>(),
            [Fixup {
                site: pointer as u32,
                kind: Kind::Abs64Data,
                bias: 0,
                addend: k_at as i64
            }]
        );
    }
}

/// A release that reaches outside the closed row table, into a foreign row, or into
/// writable static data has no module (PACK-2, PACK-7).
#[test]
fn a_link_refuses_what_a_module_cannot_hold() {
    let stop = |objects: &[&[u8]]| link(header(), objects, &root(), vec![], None).unwrap_err();
    let fine = reaching("hirsel_core_alloc", SectionKind::Text);
    link(header(), &[&fine], &root(), vec![], None).unwrap();
    assert_eq!(
        stop(&[&reaching("not_a_row", SectionKind::Text)]),
        "import not_a_row is not in the row table"
    );
    assert_eq!(
        stop(&[&reaching("hirsel_core_foreign_cleanup", SectionKind::Text)]),
        "the release reaches hirsel_core_foreign_cleanup"
    );
    assert_eq!(
        stop(&[&reaching("hirsel_core_alloc", SectionKind::Data)]),
        "object 0 has writable data section .cell"
    );
    assert_eq!(
        stop(&[&reaching("hirsel_core_alloc", SectionKind::Tls)]),
        "thread-local section .cell"
    );
    assert_eq!(stop(&[&fine, &fine]), format!("{ENTRY} is defined twice"));
    let mut arm = Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
    let code = section(
        &mut arm,
        ".text.a",
        SectionKind::Text,
        &[0xc0, 0x03, 0x5f, 0xd6],
        4,
    );
    symbol(&mut arm, ENTRY, Some((code, 4)), true);
    assert_eq!(
        stop(&[&arm.write().unwrap()]),
        "a Aarch64 object for x86_64-unknown-linux-gnu"
    );
}

#[test]
fn local_data_aarch64_relocations_keep_the_symbol_offset() {
    let mut obj = Object::new(BinaryFormat::Elf, Architecture::Aarch64, Endianness::Little);
    let forms = [
        (
            0x90000000u32,
            elf::R_AARCH64_ADR_PREL_PG_HI21,
            Kind::PageData,
        ),
        (
            0x91000000,
            elf::R_AARCH64_ADD_ABS_LO12_NC,
            Kind::Low12AddData,
        ),
        (
            0x39400000,
            elf::R_AARCH64_LDST8_ABS_LO12_NC,
            Kind::Low12LoadData,
        ),
        (
            0x79400000,
            elf::R_AARCH64_LDST16_ABS_LO12_NC,
            Kind::Low12LoadData,
        ),
        (
            0xb9400000,
            elf::R_AARCH64_LDST32_ABS_LO12_NC,
            Kind::Low12LoadData,
        ),
        (
            0xf9400000,
            elf::R_AARCH64_LDST64_ABS_LO12_NC,
            Kind::Low12LoadData,
        ),
        (
            0x3dc00000,
            elf::R_AARCH64_LDST128_ABS_LO12_NC,
            Kind::Low12LoadData,
        ),
    ];
    let bytes: Vec<_> = forms
        .iter()
        .flat_map(|(op, _, _)| op.to_le_bytes())
        .collect();
    let code = section(&mut obj, ".text", SectionKind::Text, &bytes, 4);
    symbol(&mut obj, ENTRY, Some((code, bytes.len() as u64)), true);
    let data = section(&mut obj, ".rodata", SectionKind::ReadOnlyData, &[0; 48], 16);
    let target = symbol(&mut obj, "bytes", Some((data, 48)), false);
    for (i, &(_, reloc, _)) in forms.iter().enumerate() {
        relocate(&mut obj, code, 4 * i as u64, target, reloc, 16);
    }
    let header = Header {
        target: Target::Aarch64Linux,
        ..header()
    };
    let image = link(header, &[&obj.write().unwrap()], &root(), vec![], None)
        .unwrap()
        .encode();
    let module = Module::parse(&image).unwrap();
    let expected: Vec<_> = forms
        .iter()
        .enumerate()
        // The text cell starts at 8192 and `.rodata` at 4096, past the slots.
        .map(|(i, &(_, _, kind))| Fixup {
            site: 8192 + 4 * i as u32,
            kind,
            bias: 0,
            addend: 4096 + 16,
        })
        .collect();
    assert_eq!(module.text_fixups().collect::<Vec<_>>(), expected);
}

#[test]
fn local_data_pc32_uses_instruction_end_and_checks_target() {
    // cmp byte ptr [rip+disp32], 7: the byte immediate follows its displacement.
    let link_cmp = |addend| {
        let mut obj = x86();
        let code = section(
            &mut obj,
            ".text",
            SectionKind::Text,
            &[0x80, 0x3d, 0, 0, 0, 0, 7, 0xc3],
            1,
        );
        symbol(&mut obj, ENTRY, Some((code, 8)), true);
        let data = section(&mut obj, ".rodata", SectionKind::ReadOnlyData, &[0; 16], 1);
        let k = symbol(&mut obj, "k", Some((data, 16)), false);
        relocate(&mut obj, code, 2, k, elf::R_X86_64_PC32, addend);
        link(header(), &[&obj.write().unwrap()], &root(), vec![], None)
    };
    for offset in [0, 1, 15, 16] {
        let bytes = link_cmp(offset - 5).unwrap().encode();
        let module = Module::parse(&bytes).unwrap();
        assert_eq!(
            module.text_fixups().next().unwrap(),
            Fixup {
                site: 8192 + 2,
                kind: Kind::Rel32Data,
                bias: 5,
                addend: 4096 + offset,
            }
        );
    }
    // `.rodata` (16 bytes aligned to 1) takes the 17-byte class at 4096, so data
    // ends at 4113.
    for addend in [-4096 - 6, 13, i64::MIN, i64::MAX] {
        assert!(link_cmp(addend).unwrap_err().contains("PC32"));
    }
}

#[test]
fn pc32_text_accepts_both_signed_limits_and_refuses_overflow() {
    let branch = |addend| {
        let mut obj = x86();
        let section = section(&mut obj, ".text", SectionKind::Text, &[0xe9, 0, 0, 0, 0], 1);
        let target = symbol(&mut obj, ENTRY, Some((section, 5)), true);
        relocate(&mut obj, section, 1, target, elf::R_X86_64_PC32, addend);
        link(header(), &[&obj.write().unwrap()], &root(), vec![], None)
    };
    // S = 8192, P = 8193: the displacement is A - 1.
    for limit in [i32::MIN, i32::MAX] {
        let image = branch(i64::from(limit) + 1).unwrap();
        assert_eq!(image.text[8193..8197], limit.to_le_bytes());
    }
    for addend in [i64::from(i32::MIN), i64::from(i32::MAX) + 2, i64::MIN] {
        assert_eq!(branch(addend).unwrap_err(), "a branch farther than 2 GiB");
    }
}

/// Moving a caller also moves its callee. Its old displacements cannot be
/// copied, even when the callee's ELF member is unchanged.
#[test]
fn edited_member_relocates_against_retained_sections() {
    let caller = |padding: usize| {
        let mut obj = x86();
        let mut bytes = vec![0x90; padding];
        bytes.extend_from_slice(&[0xe8, 0, 0, 0, 0, 0xc3]);
        let code = section(&mut obj, ".text.caller", SectionKind::Text, &bytes, 16);
        symbol(&mut obj, ENTRY, Some((code, bytes.len() as u64)), true);
        let target = symbol(&mut obj, "callee", None, true);
        relocate(
            &mut obj,
            code,
            padding as u64 + 1,
            target,
            elf::R_X86_64_PLT32,
            -4,
        );
        obj.write().unwrap()
    };
    let mut obj = x86();
    let code = section(
        &mut obj,
        ".text.callee",
        SectionKind::Text,
        &[0xe8, 0, 0, 0, 0, 0xc3],
        16,
    );
    symbol(&mut obj, "callee", Some((code, 6)), true);
    let target = symbol(&mut obj, ENTRY, None, true);
    relocate(&mut obj, code, 1, target, elf::R_X86_64_PLT32, -4);
    let raw = obj.write().unwrap();
    let retained = Arc::new(LinkMember::read(&raw).unwrap());
    let mut layout = Layout::default();
    for (generation, padding) in [0, 27, 2, 89, 36, 15, 61, 0].into_iter().enumerate() {
        let edit = caller(padding);
        let mut h = header();
        h.coreir = ContentHash([generation as u8; 32]);
        let clean = link(h, &[&edit, &raw], &root(), vec![], None).unwrap();
        let changed = Arc::new(LinkMember::read(&edit).unwrap());
        let actual = link_members(
            h,
            &[changed, retained.clone()],
            &root(),
            vec![],
            None,
            Some(&mut layout),
        )
        .unwrap();
        assert_eq!(clean.encode(), actual.encode(), "generation {generation}");
    }
}

/// Same-size edits retain the relocated layout. A new root or relocation
/// target still needs symbol resolution even when all section lengths match.
#[test]
fn leaf_edits_reuse_only_an_unchanged_relocation_plan() {
    let leaf = |value: u8| {
        let mut obj = x86();
        let bytes = [0xb0, value, 0xc3];
        let text = section(&mut obj, ".text", SectionKind::Text, &bytes, 1);
        symbol(&mut obj, ENTRY, Some((text, 3)), true);
        obj.write().unwrap()
    };
    let raw = leaf(1);
    let mut layout = Layout::default();
    link_members(
        header(),
        &[Arc::new(LinkMember::read(&raw).unwrap())],
        &root(),
        vec![1],
        None,
        Some(&mut layout),
    )
    .unwrap();
    let changed = leaf(2);
    let members = [Arc::new(LinkMember::read(&changed).unwrap())];
    let mut h = header();
    h.coreir = ContentHash([9; 32]);
    assert!(layout.edit(h, &members, &root()).is_ok());
    let actual = link_members(h, &members, &root(), vec![2], None, Some(&mut layout)).unwrap();
    let expected = link(h, &[&changed], &root(), vec![2], None).unwrap();
    assert_eq!(actual.encode(), expected.encode());
    let mut different = root();
    different[0].signature = ContentHash([3; 32]);
    assert!(layout.edit(h, &members, &different).is_err());

    let branch = |addend: i64| {
        let mut obj = x86();
        let text = section(&mut obj, ".text", SectionKind::Text, &[0xe9, 0, 0, 0, 0], 1);
        let target = symbol(&mut obj, ENTRY, Some((text, 5)), true);
        relocate(&mut obj, text, 1, target, elf::R_X86_64_PC32, addend);
        obj.write().unwrap()
    };
    let original = branch(-4);
    link_members(
        h,
        &[Arc::new(LinkMember::read(&original).unwrap())],
        &root(),
        vec![],
        None,
        Some(&mut layout),
    )
    .unwrap();
    let replacement = branch(-3);
    let members = [Arc::new(LinkMember::read(&replacement).unwrap())];
    assert!(layout.edit(h, &members, &root()).is_err());
    let actual = link_members(h, &members, &root(), vec![], None, Some(&mut layout)).unwrap();
    let expected = link(h, &[&replacement], &root(), vec![], None).unwrap();
    assert_eq!(actual.encode(), expected.encode());

    // A replaced section with the same relocations takes them again: its new
    // bytes get the call's displacement, and a stale copy would keep the old
    // immediate or drop the data reference's fixup.
    let relocated = |value: u8| {
        let mut obj = x86();
        let bytes = [
            0xb0, value, 0xe8, 0, 0, 0, 0, 0x48, 0x8d, 0x05, 0, 0, 0, 0, 0xc3,
        ];
        let text = section(&mut obj, ".text", SectionKind::Text, &bytes, 1);
        symbol(&mut obj, ENTRY, Some((text, 15)), true);
        let code = section(&mut obj, ".text.callee", SectionKind::Text, &[0xc3], 1);
        let callee = symbol(&mut obj, "callee", Some((code, 1)), true);
        let data = section(&mut obj, ".rodata", SectionKind::ReadOnlyData, &[7; 8], 8);
        let k = symbol(&mut obj, "k", Some((data, 8)), false);
        relocate(&mut obj, text, 3, callee, elf::R_X86_64_PLT32, -4);
        relocate(&mut obj, text, 10, k, elf::R_X86_64_PC32, -4);
        obj.write().unwrap()
    };
    let original = relocated(1);
    link_members(
        h,
        &[Arc::new(LinkMember::read(&original).unwrap())],
        &root(),
        vec![],
        None,
        Some(&mut layout),
    )
    .unwrap();
    for value in [2, 3, 1, 3] {
        let replacement = relocated(value);
        let members = [Arc::new(LinkMember::read(&replacement).unwrap())];
        assert!(layout.edit(h, &members, &root()).is_ok());
        let actual = link_members(h, &members, &root(), vec![], None, Some(&mut layout)).unwrap();
        let expected = link(h, &[&replacement], &root(), vec![], None).unwrap();
        assert_eq!(actual.encode(), expected.encode());
    }

    // An emitter names a rebuilt object's debug aliases by the object's key, and
    // no cell key reads them. A rename no resolution reads keeps the edit. One
    // another member reads does not: a stale edit would keep the caller's branch
    // to a symbol the new members no longer define. The renamed member's own
    // branch to its renamed alias resolves as the full link resolved it, by the
    // old name. A renamed global of any other name renames the member's cells.
    let keyed = |value: u8, own: &str| {
        let mut obj = x86();
        let code = [0xb0, value, 0xe9, 0, 0, 0, 0, 0xc3];
        let text = section(&mut obj, ".text.keyed", SectionKind::Text, &code, 1);
        symbol(&mut obj, "work", Some((text, 0)), true);
        let own = symbol(&mut obj, own, Some((text, 0)), true);
        relocate(&mut obj, text, 3, own, elf::R_X86_64_PC32, -4);
        obj.write().unwrap()
    };
    let caller = |callee: &str| {
        let mut obj = x86();
        let text = section(&mut obj, ".text", SectionKind::Text, &[0xe9, 0, 0, 0, 0], 1);
        symbol(&mut obj, ENTRY, Some((text, 5)), true);
        let target = symbol(&mut obj, callee, None, true);
        relocate(&mut obj, text, 1, target, elf::R_X86_64_PLT32, -4);
        obj.write().unwrap()
    };
    for (callee, (from, to), edits, links) in [
        (
            "work",
            ("__hirsel_debug_a_0", "__hirsel_debug_b_0"),
            true,
            true,
        ),
        (
            "__hirsel_debug_a_0",
            ("__hirsel_debug_a_0", "__hirsel_debug_b_0"),
            false,
            false,
        ),
        ("work", ("code_a", "code_b"), false, true),
    ] {
        let entry = caller(callee);
        let original = keyed(1, from);
        let kept = Arc::new(LinkMember::read(&entry).unwrap());
        let before = [kept.clone(), Arc::new(LinkMember::read(&original).unwrap())];
        link_members(h, &before, &root(), vec![], None, Some(&mut layout)).unwrap();
        let replacement = keyed(2, to);
        let after = [kept, Arc::new(LinkMember::read(&replacement).unwrap())];
        assert_eq!(layout.edit(h, &after, &root()).is_ok(), edits, "{to}");
        let actual =
            link_members(h, &after, &root(), vec![], None, Some(&mut layout)).map(Image::encode);
        let expected = link(h, &[&entry, &replacement], &root(), vec![], None).map(Image::encode);
        assert_eq!(actual, expected);
        assert_eq!(expected.is_ok(), links);
    }
}

/// Cold and retained links apply each relocation as they resolve it, without
/// buffering `Vec<Reference>`. Both must produce identical
/// encoded images across x86-64 (including PC32-to-data RIP displacement lookup,
/// GOT relaxation, and weak/strong symbol precedence) and AArch64 ELF/Mach-O.
#[test]
fn streaming_cold_link_matches_retained_layout_byte_for_byte() {
    let mut obj_a = x86();
    #[rustfmt::skip]
    let code_a = [
        0xe8, 0, 0, 0, 0,             // 0: call helper (strong overrides weak)
        0x48, 0x8d, 0x05, 0, 0, 0, 0, // 5: lea rax, [rip + k] (PC32 -> data)
        0x48, 0x8b, 0x0d, 0, 0, 0, 0, // 12: mov rcx, [rip + alloc slot]
        0x48, 0x8b, 0x15, 0, 0, 0, 0, // 19: mov rdx, [rip + &k] (relaxed to lea)
        0xc3,                         // 26
    ];
    let text_a = section(&mut obj_a, ".text.entry", SectionKind::Text, &code_a, 16);
    let data_a = section(
        &mut obj_a,
        ".rodata.k",
        SectionKind::ReadOnlyData,
        &[0x22; 16],
        8,
    );
    symbol(&mut obj_a, ENTRY, Some((text_a, code_a.len() as u64)), true);
    let helper_ref = symbol(&mut obj_a, "helper", None, true);
    let k_sym = symbol(&mut obj_a, "k", Some((data_a, 16)), false);
    let alloc = symbol(&mut obj_a, "hirsel_core_alloc", None, true);
    relocate(&mut obj_a, text_a, 1, helper_ref, elf::R_X86_64_PLT32, -4);
    relocate(&mut obj_a, text_a, 8, k_sym, elf::R_X86_64_PC32, -4);
    relocate(
        &mut obj_a,
        text_a,
        15,
        alloc,
        elf::R_X86_64_REX_GOTPCRELX,
        -4,
    );
    relocate(
        &mut obj_a,
        text_a,
        22,
        k_sym,
        elf::R_X86_64_REX_GOTPCRELX,
        -4,
    );
    let bytes_a = obj_a.write().unwrap();

    let mut obj_weak = x86();
    let weak_text = section(
        &mut obj_weak,
        ".text.weak",
        SectionKind::Text,
        &[0x90, 0xc3],
        16,
    );
    obj_weak.add_symbol(Symbol {
        name: b"helper".to_vec(),
        value: 0,
        size: 2,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: true,
        section: Home::Section(weak_text),
        flags: SymbolFlags::None,
    });
    let bytes_weak = obj_weak.write().unwrap();

    let mut obj_strong = x86();
    let strong_text = section(
        &mut obj_strong,
        ".text.strong",
        SectionKind::Text,
        &[0xc3],
        16,
    );
    symbol(&mut obj_strong, "helper", Some((strong_text, 1)), true);
    let bytes_strong = obj_strong.write().unwrap();

    let members = [
        Arc::new(LinkMember::read(&bytes_a).unwrap()),
        Arc::new(LinkMember::read(&bytes_weak).unwrap()),
        Arc::new(LinkMember::read(&bytes_strong).unwrap()),
    ];
    let cold = link_members(header(), &members, &root(), vec![], None, None)
        .unwrap()
        .encode();
    let mut layout = Layout::default();
    let retained = link_members(header(), &members, &root(), vec![], None, Some(&mut layout))
        .unwrap()
        .encode();
    assert_eq!(cold, retained);
    let parsed = Module::parse(&cold).unwrap();
    // The 27-byte entry takes the 32-byte class past the 16-byte one of the
    // strong `helper`, which the cells start with at 8192.
    assert_eq!(parsed.text()[8208 + 20], 0x8d);
    assert_eq!(parsed.spans().count(), 2);

    // Two-pass streaming link must match both cold and retained links byte-for-byte
    // and only reload kept members in Pass 2.
    let raw_inputs: Vec<Arc<[u8]>> = vec![
        Arc::from(bytes_a.as_slice()),
        Arc::from(bytes_weak.as_slice()),
        Arc::from(bytes_strong.as_slice()),
    ];
    let loads = [
        std::sync::atomic::AtomicUsize::new(0),
        std::sync::atomic::AtomicUsize::new(0),
        std::sync::atomic::AtomicUsize::new(0),
    ];
    let streamed = link_streaming(
        header(),
        raw_inputs.len(),
        |i| {
            loads[i].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(Arc::clone(&raw_inputs[i]))
        },
        &root(),
        vec![],
        None,
    )
    .unwrap()
    .encode();
    assert_eq!(streamed, cold);
    // obj_a and obj_strong are kept (Pass 1 + Pass 2 = 2 loads); obj_weak is unreached
    // because strong overrides weak, so Pass 2 skips reloading it (1 load only).
    assert_eq!(loads[0].load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(loads[1].load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(loads[2].load(std::sync::atomic::Ordering::Relaxed), 2);
}

#[path = "tests_streaming.rs"]
mod streaming;

#[path = "tests_cells.rs"]
mod cells_laws;
