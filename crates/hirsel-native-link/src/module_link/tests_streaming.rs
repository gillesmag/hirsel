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
