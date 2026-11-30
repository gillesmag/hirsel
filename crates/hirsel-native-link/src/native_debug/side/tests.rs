use super::*;
use hirsel_core_ids::DefPath;
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
use std::collections::BTreeMap;

fn product() -> NativeDebug {
    let declaration = Some(NativeLocation { item: 0, start: 0 });
    NativeDebug {
        items: vec![DefPath::from_full("app@1/main/f").unwrap()],
        sections: vec![CodeSection {
            symbol: "__hirsel_debug_1".into(),
            size: 8,
        }],
        sequences: vec![LineSequence {
            range: CodeRange {
                section: 0,
                begin: 0,
                end: 8,
            },
            rows: vec![
                LineRow {
                    offset: 0,
                    source: Some(NativeLocation { item: 0, start: 9 }),
                },
                LineRow {
                    offset: 2,
                    source: None,
                },
                LineRow {
                    offset: 4,
                    source: Some(NativeLocation { item: 0, start: 12 }),
                },
            ],
        }],
        scopes: vec![
            DebugScope {
                parent: None,
                origin: None,
                kind: ScopeKind::Function {
                    linkage: "hprivate1".into(),
                },
                name: "f".into(),
                declaration,
                call: None,
                ranges: vec![],
            },
            DebugScope {
                parent: None,
                origin: None,
                kind: ScopeKind::Function {
                    linkage: "hprivate2".into(),
                },
                name: "f".into(),
                declaration,
                call: None,
                ranges: vec![],
            },
            DebugScope {
                parent: None,
                origin: Some(0),
                kind: ScopeKind::Function {
                    linkage: "hworker1".into(),
                },
                name: "worker".into(),
                declaration,
                call: None,
                ranges: vec![CodeRange {
                    section: 0,
                    begin: 0,
                    end: 8,
                }],
            },
            DebugScope {
                parent: Some(2),
                origin: Some(1),
                kind: ScopeKind::Inline,
                name: "f".into(),
                declaration,
                call: Some(NativeLocation { item: 0, start: 12 }),
                ranges: vec![CodeRange {
                    section: 0,
                    begin: 4,
                    end: 8,
                }],
            },
        ],
    }
}

fn linked_image(architecture: object::Architecture, products: [&NativeDebug; 2]) -> Vec<u8> {
    let mut image = debug_object(architecture);
    let text = image.section_id(object::write::StandardSection::Text);
    image.append_section_data(text, &[0; 0x110], 1);
    for (i, product) in products.into_iter().enumerate() {
        image.add_symbol(object::write::Symbol {
            name: product.sections[0].symbol.as_bytes().to_vec(),
            value: (i as u64 + 1) * 0x80,
            size: 8,
            kind: object::SymbolKind::Text,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: object::write::SymbolSection::Section(text),
            flags: object::SymbolFlags::None,
        });
    }
    image.write().unwrap()
}

#[test]
fn link_rebinds_rows_and_inline_calls_without_changing_native_code() {
    let first = product();
    let mut second = first.clone();
    second.sections[0].symbol = "__hirsel_debug_2".into();
    second.scopes[2].kind = ScopeKind::Function {
        linkage: "hworker2".into(),
    };
    let encode = || {
        let mut bytes = Vec::new();
        hirsel_core_ids::encoding::write_fixed(&mut bytes, &(&first, &second)).unwrap();
        bytes
    };
    let neutral = encode();
    let remark = CodegenRemark {
        definition: first.items[0].clone(),
        linkage: "hprivate1".into(),
        owner: release_debug_owner(&first.items[0], None),
        start: 0,
        kind: RemarkKind::BoundsCheck,
    };
    let release = [ReleaseSite {
        item: first.items[0].clone(),
        start: 12,
        ordinal: 0,
        partition: None,
    }];
    let mut sources = SourceMap {
        points: Default::default(),
        files: vec![SourceFile {
            path: "/a/source.hirsel".into(),
            digest: hirsel_core_ids::ContentHash([0; 32]),
            text: "// π\n\nfn f(){\n\tλ + 1\r\n}\n".into(),
        }],
        items: BTreeMap::from([(
            first.items[0].clone(),
            ItemSource {
                file: 0,
                file_offset: 7,
            },
        )]),
    };
    for (target, detached) in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"]
        .into_iter()
        .flat_map(|target| [(target, false), (target, true)])
    {
        for moved in [false, true] {
            if moved {
                sources.files[0].text.insert_str(0, "\n\n");
                sources.items.values_mut().next().unwrap().file_offset += 2;
            }
            let bytes = if detached {
                let architecture = if target.starts_with("x86_64") {
                    object::Architecture::X86_64
                } else {
                    object::Architecture::Aarch64
                };
                let image = linked_image(architecture, [&first, &second]);
                bind_linked(
                    [(&first, ()), (&second, ())],
                    &sources,
                    &release,
                    std::slice::from_ref(&remark),
                    &image,
                )
            } else {
                bind(
                    [&first, &second],
                    &sources,
                    &release,
                    std::slice::from_ref(&remark),
                    target,
                )
            }
            .unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert!(file.section_by_name(".text").is_none());
            let line = if moved { 6 } else { 4 };
            let remarks = file
                .section_by_name(hirsel_observation_format::CODEGEN_REMARK_SECTION)
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(remarks.data().unwrap()).unwrap(),
                serde_json::json!([[
                    "app@1/main/f",
                    "hprivate1",
                    "/a/source.hirsel",
                    line,
                    4,
                    "bounds_check",
                    "elided",
                    1,
                    null
                ]])
            );
            assert_eq!(
                super::super::source_positions(&bytes).unwrap(),
                [
                    ("/a/source.hirsel".into(), line, 2),
                    ("/a/source.hirsel".into(), line, 4),
                    ("/a/source.hirsel".into(), line, 2),
                    ("/a/source.hirsel".into(), line, 4),
                ]
            );
            let sections = gimli::DwarfSections::load(|id| -> Result<Vec<u8>, String> {
                let Some(section) = file.section_by_name(id.name()) else {
                    return Ok(vec![]);
                };
                let mut bytes = section.data().unwrap().to_vec();
                for (offset, relocation) in section.relocations() {
                    let value = match relocation.target() {
                        object::RelocationTarget::Symbol(id) => {
                            let symbol = file.symbol_by_index(id).unwrap();
                            match symbol.name().unwrap() {
                                "__hirsel_debug_1" => 0x80,
                                "__hirsel_debug_2" => 0x100,
                                _ => symbol.address(),
                            }
                        }
                        object::RelocationTarget::Section(_) => 0,
                        _ => panic!("unexpected debug relocation target"),
                    }
                    .wrapping_add_signed(relocation.addend());
                    let at = offset as usize;
                    let n = relocation.size() as usize / 8;
                    bytes[at..at + n].copy_from_slice(&value.to_le_bytes()[..n]);
                }
                Ok(bytes)
            })
            .unwrap();
            let dwarf = sections.borrow(|b| gimli::EndianSlice::new(b, gimli::LittleEndian));
            let mut units = dwarf.units();
            let unit = dwarf.unit(units.next().unwrap().unwrap()).unwrap();
            assert!(
                units.next().unwrap().is_none(),
                "one CU across all body units"
            );
            let mut rows = unit.line_program.clone().unwrap().rows();
            for base in [0x80, 0x100] {
                for (offset, expected_line, expected_col, statement) in
                    [(0, line, 2, true), (2, 0, 0, false), (4, line, 4, true)]
                {
                    let (header, row) = rows.next_row().unwrap().unwrap();
                    let path = dwarf
                        .attr_string(&unit, row.file(header).unwrap().path_name())
                        .unwrap();
                    assert_eq!(path.to_string_lossy(), "/a/source.hirsel");
                    assert!(!row.end_sequence());
                    assert_eq!(row.address(), base + offset);
                    assert_eq!(
                        row.line().map_or(0, |line| line.get()),
                        u64::from(expected_line)
                    );
                    assert_eq!(
                        row.column(),
                        std::num::NonZeroU64::new(expected_col)
                            .map_or(gimli::ColumnType::LeftEdge, gimli::ColumnType::Column)
                    );
                    assert_eq!(row.is_stmt(), statement);
                }
                let (_, end) = rows.next_row().unwrap().unwrap();
                assert!(end.end_sequence());
                assert_eq!(end.address(), base + 8);
            }
            assert!(rows.next_row().unwrap().is_none());
            let mut entries = unit.entries();
            let mut abstracts = 0;
            let mut inlines = 0;
            while let Some(entry) = entries.next_dfs().unwrap() {
                if entry.attr_value(gimli::DW_AT_inline).is_some() {
                    abstracts += 1;
                }
                if entry.tag() == gimli::DW_TAG_inlined_subroutine {
                    inlines += 1;
                    assert_eq!(
                        entry
                            .attr_value(gimli::DW_AT_call_line)
                            .unwrap()
                            .udata_value(),
                        Some(line as u64)
                    );
                    assert_eq!(
                        entry
                            .attr_value(gimli::DW_AT_call_column)
                            .unwrap()
                            .udata_value(),
                        Some(4)
                    );
                    let Some(gimli::AttributeValue::UnitRef(origin)) =
                        entry.attr_value(gimli::DW_AT_abstract_origin)
                    else {
                        panic!("missing abstract origin")
                    };
                    let origin = unit.entry(origin).unwrap();
                    let name = dwarf
                        .attr_string(&unit, origin.attr_value(gimli::DW_AT_linkage_name).unwrap())
                        .unwrap();
                    assert_eq!(
                        name.to_string_lossy(),
                        "hprivate2",
                        "same source/name must not conflate workers"
                    );
                    assert!(entry.attr_value(gimli::DW_AT_ranges).is_some());
                }
            }
            assert_eq!(abstracts, 2, "abstract scopes deduplicate across objects");
            assert_eq!(inlines, 2);
            assert_eq!(encode(), neutral);
        }
        sources.files[0].text.replace_range(..2, "");
        sources.items.values_mut().next().unwrap().file_offset -= 2;
    }
}

#[test]
fn indexed_scalar_positions_match_the_source_map() {
    let product = product();
    let text = "// π\n\tλ雪\r\nabc\t🙂\n";
    let map = SourceMap {
        points: Default::default(),
        files: vec![SourceFile {
            path: "unicode.hirsel".into(),
            digest: hirsel_core_ids::ContentHash([0; 32]),
            text: text.into(),
        }],
        items: BTreeMap::from([(
            product.items[0].clone(),
            ItemSource {
                file: 0,
                file_offset: 0,
            },
        )]),
    };
    let mut lines = LineProgram::new(
        gimli::Encoding {
            format: gimli::Format::Dwarf32,
            version: 5,
            address_size: 8,
        },
        gimli::LineEncoding::default(),
        LineString::String(vec![]),
        None,
        LineString::String(b"Hirsel".to_vec()),
        None,
    );
    let mut sources = Sources::new(&map, &[]);
    let positions = map.positions();
    for byte in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
        let location = Some(NativeLocation {
            item: 0,
            start: byte as u32,
        });
        let located = sources.locate(&product.items, &mut [None], location);
        let position = sources.position(located, &mut lines).unwrap();
        let (_, line, column) = positions.position(&product.items[0], byte as u32).unwrap();
        assert_eq!(
            (position.line, position.column),
            (u64::from(line), u64::from(column))
        );
    }
    assert_eq!(sources.files.len(), 1);
}

#[test]
fn streamed_rows_match_the_complete_gimli_line_program() {
    use gimli::write::{DebugLine, EndianVec, LineStringTable, StringTable};
    let encoding = gimli::Encoding {
        format: gimli::Format::Dwarf32,
        version: 5,
        address_size: 8,
    };
    let mut header = LineProgram::new(
        encoding,
        gimli::LineEncoding::default(),
        LineString::String(vec![]),
        None,
        LineString::String(b"Hirsel".to_vec()),
        None,
    );
    let files: Vec<_> = (0..140)
        .map(|i| {
            header.add_file(
                LineString::String(format!("file{i}").into_bytes()),
                header.default_directory(),
                None,
            )
        })
        .collect();
    let mut oracle = header.clone();
    let mut rows = lines::Rows::new();
    for n in 0..3 {
        let mut offset = 5;
        let sequence = LineSequence {
            rows: (0..2400)
                .map(|i| {
                    offset += [0, 1, 15, 17, 18, 33, 35, 513][i % 8];
                    LineRow {
                        offset,
                        source: (i % 5 != 0).then_some(NativeLocation {
                            item: (i % files.len()) as u32,
                            start: i as u32,
                        }),
                    }
                })
                .collect(),
            range: CodeRange {
                section: 0,
                begin: 5,
                end: offset + 40,
            },
        };
        let begin = Address::Constant(0x500000 + n * 0x100000);
        let locate = |loc: Option<NativeLocation>| {
            loc.map(|loc| Position {
                file: files[loc.item as usize],
                line: 1000 + u64::from((loc.start % 19) * (1 + loc.start % 9)),
                column: u64::from(loc.start % 80),
            })
        };
        rows.sequence(&mut header, begin, &sequence, |loc, _| locate(loc))
            .unwrap();
        oracle.begin_sequence(Some(begin));
        for row in &sequence.rows {
            let target = oracle.row();
            target.address_offset = row.offset - sequence.range.begin;
            if let Some(p) = locate(row.source) {
                target.file = p.file;
                target.line = p.line;
                target.column = p.column;
                target.is_statement = true;
            } else {
                target.line = 0;
                target.column = 0;
                target.is_statement = false;
            }
            oracle.generate_row();
        }
        oracle.end_sequence(sequence.range.end - sequence.range.begin);
    }
    let write = |program: LineProgram| {
        let mut section = DebugLine(EndianVec::new(gimli::LittleEndian));
        program
            .write(
                &mut section,
                encoding,
                &mut LineStringTable::default(),
                &mut StringTable::default(),
            )
            .unwrap();
        section
    };
    let mut streamed = write(header);
    rows.append(&mut streamed).unwrap();
    assert_eq!(streamed.slice(), write(oracle).slice());
}
