use hirsel_core_ids::DefPath;
use hirsel_core_ir::source::*;
use hirsel_native_link::native_debug::bind;

pub(crate) fn llvm_vectorization_case() {
    use hirsel_core_layout::Target;
    use hirsel_llvm_lazy::{Lend, Unheld, Unit, emit_program_parts};
    use hirsel_native_link::native_debug::SymbolSource;
    use hirsel_prof::{Launch, Query, query, replay};
    use std::{fs, path::PathBuf, process::Command};

    let input = include_str!("vectorization.ll");
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("loops.hirsel");
    let text = "fn vector() {\n    vector loop\n}\nfn dependent() {\n    dependent loop\n}\nfn pairwise() {\n    paired stores\n}\n";
    fs::write(&source, text).unwrap();
    let sources = SourceMap {
        files: vec![SourceFile {
            path: "app@1/loops.hirsel".into(),
            digest: hirsel_core_ids::ContentHash::of_bytes(text.as_bytes()),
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
            input = input.replace("app@1/$debug/", "app@1/$debug/p0000000000000000/");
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
                    compiler_worker: None,
                    observation: None,
                    source_roots: &hirsel_prof::SourceRoots {
                        explicit: Some(dir.path().to_owned()),
                        ..Default::default()
                    },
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
