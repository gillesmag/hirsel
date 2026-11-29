use super::*;
use hirsel_core_ids::DefPath;
use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
use std::collections::BTreeMap;

fn product() -> NativeDebug {
    let declaration = Some(NativeLocation { item: 0, start: 0 });
    NativeDebug {
        items: vec![DefPath::from_full("app@1/main/f").unwrap()],
        sections: vec![CodeSection {
            symbol: "__test_code_1".into(),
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

pub(crate) fn binding_case() {
    let first = product();
    let mut second = first.clone();
    second.sections[0].symbol = "__test_code_2".into();
    second.scopes[2].kind = ScopeKind::Function {
        linkage: "hworker2".into(),
    };
    let neutral = crate::encode(&(&first, &second)).unwrap();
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
    for target in ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"] {
        for moved in [false, true] {
            if moved {
                sources.files[0].text.insert_str(0, "\n\n");
                sources.items.values_mut().next().unwrap().file_offset += 2;
            }
            let bytes = bind(
                [&first, &second],
                &sources,
                &release,
                std::slice::from_ref(&remark),
                target,
            )
            .unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            assert!(file.section_by_name(".text").is_none());
            let line = if moved { 6 } else { 4 };
            let remarks = file
                .section_by_name(hirsel_prof::CODEGEN_REMARK_SECTION)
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
                            file.symbol_by_index(id).unwrap().address()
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
            assert_eq!(crate::encode(&(&first, &second)).unwrap(), neutral);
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

pub(crate) fn llvm_vectorization_case() {
    use hirsel_core_layout::Target;
    use hirsel_llvm_lazy::{Lend, Unheld, Unit, emit_program_parts};
    use hirsel_prof::{Launch, Query, SymbolSource, query, replay};
    use std::{fs, path::PathBuf, process::Command};

    let input = include_str!("vectorization.ll");
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("loops.hirsel");
    let text = "fn vector() {\n    vector loop\n}\nfn dependent() {\n    dependent loop\n}\nfn pairwise() {\n    paired stores\n}\n";
    fs::write(&source, text).unwrap();
    let sources = SourceMap {
        files: vec![SourceFile {
            path: source.to_str().unwrap().into(),
            text: text.into(),
        }],
        items: ["vector", "dependent", "pairwise"]
            .into_iter()
            .map(|name| {
                (
                    DefPath::from_full(&format!("app@1/main/{name}")).unwrap(),
                    ItemSource {
                        file: 0,
                        file_offset: text.find(&format!("fn {name}")).unwrap() as u32,
                    },
                )
            })
            .collect(),
        ..SourceMap::default()
    };
    let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let target = Target::X86_64Linux;
    for partition in [false, true] {
        let mut input = input.to_owned();
        if partition {
            input = input.replace("app@1/$debug/", "app@1/$debug/p0/");
            input.push_str("\n!hirsel.partition = !{}\n");
        }
        let release = [
            ("vector", "vector loop"),
            ("dependent", "dependent loop"),
            ("pairwise", "paired stores"),
        ]
        .map(|(name, line)| {
            let item = DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
            ReleaseSite {
                start: text.find(line).unwrap() as u32 - sources.items[&item].file_offset,
                item,
                ordinal: 0,
                partition: partition.then_some(0),
            }
        });
        let program = emit_program_parts(
            &[Unit::Text(&input)],
            &["main", "vector", "dependent", "pairwise"].map(str::to_owned),
            target,
            0,
            &mut Unheld,
            Lend::None,
        )
        .unwrap();
        let object = dir.path().join("loops.o");
        fs::write(&object, &program.objects[0]).unwrap();
        for (symbol, vector_op) in [("vector", "psubd"), ("pairwise", "paddd")] {
            let dump = Command::new(bin.join("llvm-objdump"))
                .arg(format!("--disassemble-symbols={symbol}"))
                .arg("--no-show-raw-insn")
                .arg(&object)
                .output()
                .unwrap();
            assert!(dump.status.success(), "{:?}", dump.stderr);
            let dump = std::str::from_utf8(&dump.stdout).unwrap();
            assert!(dump.contains(&format!("<{symbol}>:")), "{dump}");
            let packed = dump
                .lines()
                .any(|line| line.contains(vector_op) && line.contains("%xmm"));
            assert_eq!(packed, !partition, "{dump}");
        }

        let debug = dir.path().join("source.o");
        fs::write(
            &debug,
            bind(
                [],
                &sources,
                &release,
                &program.remarks,
                target.llvm_triple(),
            )
            .unwrap(),
        )
        .unwrap();
        let executable = dir.path().join("loops");
        let link = Command::new(bin.join("clang"))
            .args(["-no-pie", "-Wl,--build-id"])
            .args([&object, &debug])
            .arg("-o")
            .arg(&executable)
            .output()
            .unwrap();
        assert!(link.status.success(), "{:?}", link.stderr);

        let profile = dir.path().join(if partition {
            "large.hprof"
        } else {
            "full.hprof"
        });
        assert!(
            replay(
                &Launch {
                    executable: &executable,
                    arguments: &[],
                    record: None,
                    observation: None,
                    source_root: dir.path(),
                    stdio: None,
                },
                &profile,
                |_, _| Ok(SymbolSource::EmbeddedDwarf),
            )
            .unwrap()
            .success()
        );
        let annotate = |target| {
            query(&profile, Query::Annotate { target }, 100)
                .unwrap()
                .result
        };
        let remarks = |rows: &serde_json::Value, line| {
            rows["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["line"] == line)
                .and_then(|row| row["remarks"].as_array().cloned())
                .unwrap_or_default()
        };
        let vector_rows = annotate("app@1/main/vector");
        let dependent_rows = annotate("loops.hirsel:5");
        let vector = remarks(&vector_rows, 2);
        let dependent = remarks(&dependent_rows, 5);
        let pairwise = remarks(&annotate("app@1/main/pairwise"), 8);
        println!("vector: {vector_rows}");
        println!("dependent: {dependent_rows}");
        if partition {
            assert!(
                vector.iter().any(|r| {
                    r["kind"] == "llvm_pipeline"
                        && r["outcome"] == "selected"
                        && r["llvm"]["pipeline"] == "large_partition"
                        && r["llvm"]["instance"] == "vector"
                        && r["llvm"]["pass"].is_null()
                }),
                "{vector:?}"
            );
            assert!(!vector.iter().any(|r| r["kind"] == "llvm_vectorization"));
        } else {
            let passed = vector.iter().find(|r| {
                r["kind"] == "llvm_vectorization"
                    && r["outcome"] == "passed"
                    && r["llvm"]["pass"] == "loop-vectorize"
            });
            let passed =
                passed.unwrap_or_else(|| panic!("line 2 has no passed remark: {vector:?}"));
            assert_eq!(passed["llvm"]["pipeline"], "full_release");
            assert_eq!(passed["llvm"]["instance"], "vector");
            assert_eq!(passed["llvm"]["vector_width"], 4);
            assert!(
                passed["llvm"]["interleave"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
            );
            let missed = dependent.iter().find(|r| {
                r["kind"] == "llvm_vectorization"
                    && r["outcome"] == "missed"
                    && r["llvm"]["pass"] == "loop-vectorize"
            });
            let missed =
                missed.unwrap_or_else(|| panic!("line 5 has no missed remark: {dependent:?}"));
            assert!(
                missed["llvm"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("loop not vectorized"),
                "{missed}"
            );
            assert!(
                dependent.iter().any(|r| r["outcome"] == "analysis"
                    && r["llvm"]["reason"]
                        .as_str()
                        .unwrap()
                        .contains("unsafe dependent memory operations")),
                "{dependent:?}"
            );
            assert!(
                pairwise.iter().any(|r| {
                    r["kind"] == "llvm_vectorization"
                        && r["outcome"] == "passed"
                        && r["llvm"]["pass"] == "slp-vectorizer"
                }),
                "{pairwise:?}"
            );
        }
    }
}
