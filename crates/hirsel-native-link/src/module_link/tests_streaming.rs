use super::*;

/// Many-member streaming and parallel links produce byte-for-byte identical images
/// to in-memory retained links, borrow section payloads without copying into per-section
/// buffers, and report member-read errors in deterministic input order.
#[test]
fn streaming_and_parallel_multi_member_link_is_deterministic_and_zero_copy() {
    let count = 48usize;
    let mut raw_objects: Vec<Arc<[u8]>> = Vec::with_capacity(count);
    for i in 0..count {
        let mut obj = x86();
        let next_name = format!("fn_{}", i + 1);
        let self_name = if i == 0 {
            ENTRY.to_owned()
        } else {
            format!("fn_{i}")
        };
        let mut code_bytes = vec![
            0x48, 0x8d, 0x05, 0, 0, 0, 0, // 0: lea rax, [rip + k_i] (PC32 -> data)
            0x48, 0x8b, 0x0d, 0, 0, 0, 0, // 7: mov rcx, [rip + alloc slot]
            0x48, 0x8b, 0x15, 0, 0, 0, 0, // 14: mov rdx, [rip + &k_i] (relaxed to lea)
        ];
        if i + 1 < count {
            code_bytes.extend_from_slice(&[0xe8, 0, 0, 0, 0]); // 21: call fn_{i+1}
        }
        code_bytes.push(0xc3);
        let text = section(&mut obj, ".text.fn", SectionKind::Text, &code_bytes, 16);
        let data_bytes = [i as u8; 16];
        let ro = section(
            &mut obj,
            ".rodata.k",
            SectionKind::ReadOnlyData,
            &data_bytes,
            8,
        );
        symbol(
            &mut obj,
            &self_name,
            Some((text, code_bytes.len() as u64)),
            true,
        );
        let k_sym = symbol(&mut obj, &format!("k_{i}"), Some((ro, 16)), false);
        let alloc = symbol(&mut obj, "hirsel_core_alloc", None, true);
        relocate(&mut obj, text, 3, k_sym, elf::R_X86_64_PC32, -4);
        relocate(&mut obj, text, 10, alloc, elf::R_X86_64_REX_GOTPCRELX, -4);
        relocate(&mut obj, text, 17, k_sym, elf::R_X86_64_REX_GOTPCRELX, -4);
        if i + 1 < count {
            let callee = symbol(&mut obj, &next_name, None, true);
            relocate(&mut obj, text, 22, callee, elf::R_X86_64_PLT32, -4);
        }
        raw_objects.push(Arc::from(obj.write().unwrap()));
    }

    // Verify F6 zero-copy borrowing: decoded section slices point inside `raw_objects[i]`.
    let members = LinkMember::read_all_shared(raw_objects.clone()).unwrap();
    for (raw, member) in raw_objects.iter().zip(&members) {
        let base = raw.as_ptr() as usize;
        let end = base + raw.len();
        for symbol in member.symbols() {
            let name = member.symbol_name(symbol);
            let ptr = name.as_ptr() as usize;
            assert!(ptr >= base && ptr + name.len() <= end, "copied symbol name");
        }
        for section in member.sections() {
            let slice = member.section_bytes(section).unwrap();
            if !slice.is_empty() {
                let ptr = slice.as_ptr() as usize;
                assert!(
                    ptr >= base && ptr + slice.len() <= end,
                    "section {} was copied instead of borrowed from Arc<[u8]>",
                    section.name
                );
            }
        }
    }

    let in_memory = link_members(header(), &members, &root(), vec![], None, None)
        .unwrap()
        .encode();
    let mut layout = Layout::default();
    let retained = link_members(header(), &members, &root(), vec![], None, Some(&mut layout))
        .unwrap()
        .encode();
    let streamed = link_streaming(
        header(),
        raw_objects.len(),
        |i| Ok(Arc::clone(&raw_objects[i])),
        &root(),
        vec![],
        None,
    )
    .unwrap()
    .encode();
    assert_eq!(in_memory, retained);
    assert_eq!(streamed, retained);

    // AArch64 Mach-O & ELF streaming parity (exercises pre-decoded Mach-O implicit addends).
    for (format, target) in [
        (BinaryFormat::Elf, Target::Aarch64Linux),
        (BinaryFormat::MachO, Target::Aarch64Darwin),
    ] {
        let mut obj = Object::new(format, Architecture::Aarch64, Endianness::Little);
        let words: [u32; 4] = [
            0x9400_0000, // 0: bl b
            0x9000_0000, // 4: adrp x0, b
            0x9100_0000, // 8: add x0, x0, lo12(b)
            0xd65f_03c0, // 12: ret
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let text_a = section(&mut obj, ".text.a", SectionKind::Text, &code, 16);
        let text_b = section(
            &mut obj,
            ".text.b",
            SectionKind::Text,
            &0xd65f_03c0u32.to_le_bytes(),
            16,
        );
        symbol(&mut obj, ENTRY, Some((text_a, code.len() as u64)), true);
        let b = symbol(&mut obj, "b", Some((text_b, 4)), false);
        for (at, elf_k, mach_k, pcrel) in [
            (
                0,
                elf::R_AARCH64_CALL26,
                object::macho::ARM64_RELOC_BRANCH26,
                true,
            ),
            (
                4,
                elf::R_AARCH64_ADR_PREL_PG_HI21,
                object::macho::ARM64_RELOC_PAGE21,
                true,
            ),
            (
                8,
                elf::R_AARCH64_ADD_ABS_LO12_NC,
                object::macho::ARM64_RELOC_PAGEOFF12,
                false,
            ),
        ] {
            let flags = match target.object_format() {
                ObjectFormat::Elf => RelocationFlags::Elf { r_type: elf_k },
                ObjectFormat::MachO => RelocationFlags::MachO {
                    r_type: mach_k,
                    r_pcrel: pcrel,
                    r_length: 2,
                },
            };
            obj.add_relocation(
                text_a,
                Relocation {
                    offset: at,
                    symbol: b,
                    addend: 0,
                    flags,
                },
            )
            .unwrap();
        }
        let raw: Arc<[u8]> = Arc::from(obj.write().unwrap());
        let h = Header { target, ..header() };
        let direct = link(h, &[&raw], &root(), vec![], None).unwrap().encode();
        let streamed = link_streaming(h, 1, |_| Ok(Arc::clone(&raw)), &root(), vec![], None)
            .unwrap()
            .encode();
        assert_eq!(streamed, direct);
    }

    // Parallel read_all_shared reports errors deterministically (first failing input).
    let mut bad = raw_objects.clone();
    bad[5] = Arc::from(b"not an elf".as_slice());
    bad[19] = Arc::from(b"".as_slice());
    let err = LinkMember::read_all_shared(bad)
        .err()
        .expect("invalid object refused");
    let expected_err = LinkMember::read(b"not an elf").err().unwrap();
    assert_eq!(err, expected_err);
}

/// F2+F3: private zero-relocation read-only constant sections are deduplicated by
/// `(align, len, digest)` across members while skipping ELF `SHF_MERGE` and global
/// sections, and retained `Layout::edit` safely refuses an in-place edit when a
/// shared constant's bytes change.
#[test]
fn private_rodata_constants_dedupe_skipping_shf_merge_and_keeping_layout_edit_sound() {
    let payload = [0x5au8; 64];
    let make_member = |fn_name: &str,
                       callee: Option<&str>,
                       ro_bytes: &[u8],
                       global_const: bool,
                       shf_merge: bool,
                       body_nop: u8|
     -> Arc<[u8]> {
        let mut obj = x86();
        let mut code = vec![
            0x48, 0x8d, 0x05, 0, 0, 0, 0, // 0: lea rax, [rip + k]
            body_nop,
        ];
        if callee.is_some() {
            code.extend_from_slice(&[0xe8, 0, 0, 0, 0]); // 8: call callee
        }
        code.push(0xc3);
        let text = section(&mut obj, ".text.fn", SectionKind::Text, &code, 16);
        let ro = section(
            &mut obj,
            ".rodata.k",
            SectionKind::ReadOnlyData,
            ro_bytes,
            8,
        );
        if shf_merge {
            obj.section_mut(ro).flags = object::SectionFlags::Elf {
                sh_type: elf::SHT_PROGBITS,
                sh_flags: elf::SHF_ALLOC | elf::SHF_MERGE,
            };
        }
        symbol(&mut obj, fn_name, Some((text, code.len() as u64)), true);
        let k_sym = symbol(
            &mut obj,
            &format!("k_{fn_name}"),
            Some((ro, ro_bytes.len() as u64)),
            global_const,
        );
        relocate(&mut obj, text, 3, k_sym, elf::R_X86_64_PC32, -4);
        if let Some(target) = callee {
            let c = symbol(&mut obj, target, None, true);
            relocate(&mut obj, text, 9, c, elf::R_X86_64_PLT32, -4);
        }
        Arc::from(obj.write().unwrap())
    };

    // 1. Two members with identical private zero-reloc `.rodata` collapse to one copy.
    let m0 = make_member(ENTRY, Some("helper"), &payload, false, false, 0x90);
    let m1 = make_member("helper", None, &payload, false, false, 0x90);
    let members = LinkMember::read_all_shared(vec![Arc::clone(&m0), Arc::clone(&m1)]).unwrap();
    let mut layout = Layout::default();
    let retained =
        link_members(header(), &members, &root(), vec![], None, Some(&mut layout)).unwrap();
    let streamed = link_streaming(
        header(),
        2,
        |i| Ok(Arc::clone(if i == 0 { &m0 } else { &m1 })),
        &root(),
        vec![],
        None,
    )
    .unwrap();
    assert_eq!(retained.clone().encode(), streamed.encode());
    // The data cells start at the page past the slots, 936 bytes into the band past
    // them; a 64-byte constant takes the 72-byte class (8, 16, 24, 32, 40, 56, 72).
    let (base, cell) = (4096 - hirsel_mod::SLOTS, 72);
    assert_eq!(
        retained.data.len(),
        base + cell,
        "identical private rodata sections must share one canonical data slot"
    );
    assert_eq!(retained.text_fixups.len(), 2);
    assert_eq!(
        retained.text_fixups[0].addend, retained.text_fixups[1].addend,
        "both members' references must resolve to the same canonical data offset"
    );

    // 2. Editing an unrelated instruction byte keeps the retained layout in place.
    let m1_nop = make_member("helper", None, &payload, false, false, 0xf8);
    let m1_same = LinkMember::read_shared(m1_nop).unwrap();
    let mut edited_same = members.clone();
    edited_same[1] = Arc::new(m1_same);
    let _ = link_members(
        header(),
        &edited_same,
        &root(),
        vec![],
        None,
        Some(&mut layout),
    )
    .unwrap();
    assert!(layout.refusal().is_none());

    // 3. Changing one member's shared constant refuses in-place edit and relinks cleanly
    //    so both members keep their distinct constant bytes without corrupting the other.
    let changed_payload = [0xa5u8; 64];
    let m1_changed = Arc::new(
        LinkMember::read_shared(make_member(
            "helper",
            None,
            &changed_payload,
            false,
            false,
            0x90,
        ))
        .unwrap(),
    );
    let mut edited_diff = members.clone();
    edited_diff[1] = m1_changed;
    let relinked = link_members(
        header(),
        &edited_diff,
        &root(),
        vec![],
        None,
        Some(&mut layout),
    )
    .unwrap();
    assert_eq!(
        layout.refusal(),
        Some("a constant changed, and its bytes key its cell")
    );
    assert_eq!(relinked.data.len(), base + 2 * cell);
    let mut held = [
        &relinked.data[base..base + 64],
        &relinked.data[base + cell..][..64],
    ];
    held.sort();
    assert_eq!(held, [&payload[..], &changed_payload[..]]);

    // 4. ELF SHF_MERGE sections are explicitly skipped (not deduplicated).
    let merge0 = make_member(ENTRY, Some("helper"), &payload, false, true, 0x90);
    let merge1 = make_member("helper", None, &payload, false, true, 0x90);
    let merge_img = link(header(), &[&merge0, &merge1], &root(), vec![], None).unwrap();
    assert_eq!(
        merge_img.data.len(),
        base + 2 * cell,
        "ELF SHF_MERGE sections must not be deduplicated"
    );

    // 5. Global read-only constant sections are not deduplicated.
    let glob0 = make_member(ENTRY, Some("helper"), &payload, true, false, 0x90);
    let glob1 = make_member("helper", None, &payload, true, false, 0x90);
    let glob_img = link(header(), &[&glob0, &glob1], &root(), vec![], None).unwrap();
    assert_eq!(
        glob_img.data.len(),
        base + 2 * cell,
        "global rodata sections must not be deduplicated"
    );
}
