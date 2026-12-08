#[test]
fn packed_elf_units_keep_each_defined_function_in_its_own_section() {
    use object::{Object as _, ObjectSymbol as _};

    let module = text::parse(
        "core v1\n\
         sig g0 = (u64) -> (u64)\n\
         inst n0 = samples@0/pack/first [] []\n\
         inst n1 = samples@0/pack/second [] []\n\
         fn f0 = n0 g0 {\n\
         b0(v0: u64):\n\
           v1: u64 = call f1 g0 (v0)\n\
           return v1\n\
         }\n\
         fn f1 = n1 g0 {\n\
         b0(v0: u64):\n\
           return v0\n\
         }\n",
    )
    .unwrap();
    struct NoCleanup;
    impl hirsel_core_ir::source::CleanupObjects for NoCleanup {
        fn require(
            &mut self,
            _: hirsel_core_ids::ContentHash,
            _: &mut dyn FnMut() -> std::result::Result<Vec<u8>, String>,
        ) -> std::result::Result<(), String> {
            panic!("word-only PACK units need no cleanup objects")
        }
    }
    let bytes = hirsel_llvm_lazy::core::emit_instance(
        &module,
        &module.link_symbols(),
        Target::X86_64Linux,
        hirsel_core_ids::CodegenProfile::Dev,
        false,
        true,
        false,
        &mut NoCleanup,
    )
    .unwrap();
    let file = object::File::parse(bytes.as_slice()).unwrap();
    let mut occupied = std::collections::BTreeSet::new();
    for symbol in file.symbols().filter(|symbol| {
        symbol.kind() == object::SymbolKind::Text && symbol.is_definition() && symbol.size() != 0
    }) {
        assert!(
            occupied.insert(symbol.section_index().unwrap().0),
            "{} shares its text section",
            symbol.name().unwrap()
        );
    }
    assert!(occupied.len() >= 2);
}

#[test]
fn lazy_component_preserves_exact_core_objects() {
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};

    let packed = text::parse(include_str!(
        "../../../tests/core_runtime/packed-switch.core"
    ))
    .unwrap();
    wf::module(&packed).unwrap();
    let packed = emit_object_module_for_target(
        &packed,
        Target::X86_64Linux,
        Optimization::Speed,
        false,
        false,
    )
    .unwrap();
    let packed = object::File::parse(packed.as_slice()).unwrap();
    // PACK-2 places read-only data and code independently. A PC32 jump-table
    // entry would store a fixed displacement across those bands.
    for section in packed
        .sections()
        .filter(|section| section.kind() == object::SectionKind::ReadOnlyData)
    {
        for (_, relocation) in section.relocations() {
            if relocation.flags()
                != (object::RelocationFlags::Elf {
                    r_type: object::elf::R_X86_64_PC32,
                })
            {
                continue;
            }
            let target = match relocation.target() {
                object::RelocationTarget::Section(index) => Some(index),
                object::RelocationTarget::Symbol(index) => {
                    packed.symbol_by_index(index).unwrap().section_index()
                }
                _ => None,
            };
            if let Some(target) = target {
                assert_ne!(
                    packed.section_by_index(target).unwrap().kind(),
                    object::SectionKind::Text,
                    "PACK-2 cannot place a PC32 jump-table entry across data and text"
                );
            }
        }
    }

    for source in [
        include_str!("../../../../hirsel-core-ir/samples/arith.core"),
        include_str!("../../../../hirsel-core-ir/samples/strings.core"),
        include_str!("../../../../hirsel-core-ir/samples/custody.core"),
        include_str!("../../../../hirsel-core-ir/samples/control.core"),
        include_str!("../../../../hirsel-core-ir/samples/steps.core"),
    ] {
        let module = text::parse(source).unwrap();
        for speed in [false, true] {
            let direct = emit_object(
                &module,
                if speed {
                    Optimization::Speed
                } else {
                    Optimization::None
                },
            )
            .unwrap();
            let lazy = hirsel_llvm_lazy::compile_ir(&emit_ir(&module).unwrap(), speed).unwrap();
            assert_eq!(lazy, direct, "identical LLVM objects, speed={speed}");
        }
    }
}

/// Reusing a tail pipeline across different modules must leave the published
/// tail and machine bytes independent of which worker processed the part.
#[test]
fn cold_release_tails_keep_exact_cache_and_object_bytes_across_jobs() {
    use hirsel_llvm_lazy::{Held, Lend, Unit};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt::Write as _;

    type TailKey = (Vec<u8>, [u8; 32]);

    #[derive(Default)]
    struct CachedTails {
        entries: BTreeMap<TailKey, Vec<u8>>,
        replayed: BTreeSet<TailKey>,
        replay: bool,
        published_during_replay: bool,
    }

    impl Held for CachedTails {
        fn part(&mut self, _: &str, _: &str, _: &[u8; 32]) -> bool {
            false
        }

        fn tail(&mut self, key: &[u8], ir: &[u8; 32]) -> Option<Vec<u8>> {
            if !self.replay {
                return None;
            }
            let key = (key.to_vec(), *ir);
            let bytes = self.entries.get(&key)?.clone();
            self.replayed.insert(key);
            Some(bytes)
        }

        fn keep_tail(&mut self, key: &[u8], ir: &[u8; 32], _: &[u8], bytes: &[u8]) {
            self.published_during_replay |= self.replay;
            self.entries.insert((key.to_vec(), *ir), bytes.to_vec());
        }
    }

    let target = match std::env::consts::OS {
        "macos" => Target::Aarch64Darwin,
        _ => Target::X86_64Linux,
    };
    let names: Vec<_> = (1..=16).map(|k| format!("tail_probe_{k}")).collect();
    let mut ir = String::from("%row = type { i64, i64 }\n");
    let mut c = String::from("#include <stdint.h>\nstruct row { uint64_t pad, word; };\n");
    for (k, name) in (1..).zip(&names) {
        writeln!(
            ir,
            "define i64 @{name}(ptr %input) noinline {{\n\
               %at = getelementptr %row, ptr %input, i32 0, i32 1\n\
               %x = load i64, ptr %at\n  %r = add i64 %x, {k}\n  ret i64 %r\n}}"
        )
        .unwrap();
        writeln!(c, "extern uint64_t {name}(const struct row *);").unwrap();
    }
    writeln!(
        c,
        "int main(void) {{ struct row input = {{ 91, UINT64_MAX }};"
    )
    .unwrap();
    for (expected, name) in names.iter().enumerate() {
        writeln!(
            c,
            "if ({name}(&input) != {expected}) return {};",
            expected + 1
        )
        .unwrap();
    }
    writeln!(c, "return 0; }}").unwrap();

    let build = |jobs, tails: &mut CachedTails| {
        hirsel_llvm_lazy::emit_program_parts(
            &[Unit::Text(&ir)],
            &names,
            target,
            jobs,
            tails,
            Lend::None,
        )
        .unwrap()
        .objects
    };
    let mut serial_tails = CachedTails::default();
    let serial = build(1, &mut serial_tails);
    let mut parallel_tails = CachedTails::default();
    let parallel = build(4, &mut parallel_tails);
    assert!(serial == parallel, "object bytes depend on worker count");
    assert!(
        serial_tails.entries == parallel_tails.entries,
        "cache bytes depend on worker count"
    );
    parallel_tails.replay = true;
    let replayed = build(1, &mut parallel_tails);
    assert!(replayed == serial, "cache replay changes the object bytes");
    assert!(
        parallel_tails
            .entries
            .keys()
            .eq(parallel_tails.replayed.iter()),
        "the cold build produced a tail that replay could not use"
    );
    assert!(
        !parallel_tails.replayed.is_empty(),
        "the case must exercise tail replay"
    );
    assert!(
        !parallel_tails.published_during_replay,
        "replaying a cold build recomputed a tail"
    );

    let scratch = host_memory::NativeArtifacts::new();
    let caller = scratch.path().join("caller.c");
    let program = scratch.path().join("program");
    fs::write(&caller, c).unwrap();
    let objects = parallel.into_iter().enumerate().map(|(index, bytes)| {
        let path = scratch.path().join(format!("part-{index}.o"));
        fs::write(&path, bytes).unwrap();
        path
    });
    output(
        c_linker(target, false)
            .arg(&caller)
            .args(objects)
            .arg("-o")
            .arg(&program),
    );
    output(&mut c_executable(target, false, &program));
}
