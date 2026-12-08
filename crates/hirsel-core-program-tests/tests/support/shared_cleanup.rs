use super::*;
use hirsel_core_ids::ContentHash;
use object::{Object as _, ObjectSymbol as _};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Definitions {
    objects: BTreeMap<ContentHash, Vec<u8>>,
    requested: BTreeSet<ContentHash>,
}
impl c::source::CleanupObjects for Definitions {
    fn require(
        &mut self,
        key: ContentHash,
        build: &mut dyn FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        self.requested.insert(key);
        if let std::collections::btree_map::Entry::Vacant(slot) = self.objects.entry(key) {
            slot.insert(build()?);
        }
        Ok(())
    }
}

struct Image<'a>(&'a c::Module, &'a [u8]);
impl NativeInput for Image<'_> {
    fn module(&self) -> &c::Module {
        self.0
    }
    fn object(&self, _: bool, _: bool, _: bool) -> Vec<u8> {
        self.1.to_vec()
    }
}

fn emit_caller(
    module: &c::Module,
    llvm: bool,
    index: usize,
    definitions: &mut Definitions,
) -> Vec<u8> {
    emit_cranelift_or_llvm(module, llvm, index, NATIVE_TARGET, definitions)
}

fn emit_cranelift_or_llvm(
    module: &c::Module,
    llvm: bool,
    index: usize,
    target: &str,
    definitions: &mut Definitions,
) -> Vec<u8> {
    let symbols = module.link_symbols();
    if llvm {
        hirsel_llvm_lazy::core::emit_instance(
            module,
            &symbols,
            NATIVE,
            hirsel_core_ids::CodegenProfile::Dev,
            false,
            false,
            true,
            definitions,
        )
        .unwrap()
    } else {
        hirsel_cranelift::core::emit_instance(
            module,
            &symbols,
            &hirsel_core_layout::compute(&module.types).unwrap(),
            &Options {
                target,
                codegen: hirsel_core_ids::CodegenProfile::Dev,
                debug_lines: false,
            },
            ContentHash([index as u8; 32]),
            false,
            TestHooks::AdmissionAndDrops,
            definitions,
        )
        .unwrap()
        .bytes
    }
}

#[test]
fn separately_emitted_maps_share_cleanup_by_nested_plan() {
    let original = include_str!("../../../hirsel-llvm/tests/core_runtime/map.core");
    let named = original
        .replace("MapHolder", "RenamedMap")
        .replace("EntryPart", "RenamedEntry");
    // Shift every type number and give the second caller its own symbols.
    // Both callers still bind the same finalizer.
    let renamed = named
        .replace("t1", "t2")
        .replace("t0", "t1")
        .replace("core v1", "core v1\ntype t0 = own \"Padding\" { pad: u8 }")
        .replace("llvm@1/map/", "llvm@1/second/")
        .replace("second/finalize", "map/finalize");
    let nested = renamed
        .replace("second/", "third/")
        .replace("map/finalize", "third/finalize")
        .replace("raise bounds", "raise unwrap");
    // Wrap the original carrier in a row whose first word is plain. The
    // caller still initializes the same carrier and now drops the outer row.
    let mut moved = renamed
        .replace("second/", "fourth/")
        .replace(
            "sig g0 =",
            "type t3 = own \"Shifted\" { pad: u64, carrier: t2 }\nsig g0 =",
        )
        .replace("slot s0 = t2", "slot s0 = t3")
        .replace("addr a0 = s0 : t2", "addr a0 = s0 field 1 : t2");
    for (last_address, outer) in [
        ("addr a10 = v5 byte v26 : ptr(node t1)", 11),
        ("addr a3 = v3 byte v5 : u64", 4),
        ("addr a3 = v2 byte v4 : u64", 4),
    ] {
        moved = moved
            .replace(
                last_address,
                &format!("{last_address}\n  addr a{outer} = s0 : t3"),
            )
            .replacen(
                "  drop a0 t2",
                &format!("  address a{outer}\n  drop a{outer} t3"),
                1,
            );
    }
    let modules = [original, &renamed, &nested, &moved].map(|source| {
        let module = text::parse(source).unwrap();
        c::wf::module(&module).unwrap();
        module
    });
    for llvm in [false, true] {
        let mut definitions = Definitions::default();
        let mut objects = Vec::new();
        let mut roots = Vec::new();
        for (index, module) in modules.iter().enumerate() {
            let caller = emit_caller(module, llvm, index, &mut definitions);
            let file = object::File::parse(&*caller).unwrap();
            let imports: BTreeSet<_> = file
                .symbols()
                .filter(|symbol| symbol.is_undefined())
                .filter_map(|symbol| symbol.name().ok())
                .filter(|name| {
                    definitions
                        .requested
                        .iter()
                        .any(|key| name.ends_with(&key.to_string()))
                })
                .map(str::to_owned)
                .collect();
            assert!(
                !imports.is_empty(),
                "caller {index} has no shared cleanup relocations"
            );
            roots.push((std::mem::take(&mut definitions.requested), imports));
            objects.push(caller);
        }
        assert_eq!(roots[0], roots[1], "renumbered equal layouts");
        assert_ne!(
            roots[0].1, roots[2].1,
            "different nested resource finalizers"
        );
        assert_ne!(
            roots[0].1, roots[3].1,
            "moving the live carrier changes its root"
        );
        objects.extend(definitions.objects.into_values());
        let shared = hirsel_core_program_tests::combine(&objects, NATIVE);
        let linked = object::File::parse(&*shared).unwrap();
        for (_, imports) in &roots {
            for name in imports {
                let mut symbols = linked
                    .symbols()
                    .filter(|s| s.name() == Ok(name) && s.is_definition());
                assert!(
                    symbols.next().is_some(),
                    "unresolved shared definition {name}"
                );
                assert!(
                    symbols.next().is_none(),
                    "multiple linked cleanup addresses for {name}"
                );
            }
        }
        let runs = [
            (FuncId(2), vec![0]),
            (FuncId(2), vec![1]),
            (FuncId(3), vec![]),
            (FuncId(4), vec![]),
        ];
        for (i, module) in modules.iter().enumerate() {
            let reports: Vec<_> = runs
                .iter()
                .map(|(f, args)| eval::run(module, *f, args, 1024))
                .collect();
            assert_eq!(reports[1].trace, [11, 12, 31, 32]);
            assert_eq!(reports[1].used, 64);
            let standalone = if llvm {
                hirsel_llvm::core::emit_object_for_test(
                    module,
                    NATIVE,
                    hirsel_llvm::core::Optimization::None,
                    false,
                    false,
                )
                .unwrap()
            } else {
                module.object(false, false, false)
            };
            for bytes in [&standalone, &shared] {
                execute_reports(
                    &Image(module, bytes),
                    &runs,
                    false,
                    1024,
                    None,
                    Some(&reports),
                );
            }
            assert_eq!(
                reports[1].outcome,
                eval::Outcome::Failed(vec![
                    if i == 2 { "Unwrap" } else { "Bounds" }.into(),
                    "Unwrap".into()
                ])
            );
        }
    }
}

#[test]
fn shared_cleanup_runs_the_native_memory_corpus() {
    for source in [
        include_str!("../../../hirsel-core-ir/samples/cleanup.core"),
        include_str!("../../../hirsel-core-ir/samples/counted.core"),
        include_str!("../../../hirsel-core-ir/samples/kernel.core"),
    ] {
        let module = text::parse(source).unwrap();
        for llvm in [false, true] {
            let mut definitions = Definitions::default();
            let mut objects = vec![emit_caller(&module, llvm, 0, &mut definitions)];
            objects.extend(definitions.objects.into_values());
            let shared = hirsel_core_program_tests::combine(&objects, NATIVE);
            let image = Image(&module, &shared);
            if source
                .lines()
                .any(|line| line.starts_with("; injection: none."))
            {
                execute(&image, &sample_runs(&module, source), false);
            } else {
                run_sample_with_refusals(&image, source, false);
            }
        }
    }
}

// A caller renames its cleanup placeholders after emission. On Mach-O every
// global carries the format's `_` prefix, so a rename that drops it leaves an
// import no keyed cleanup object defines (the Apple static library refused
// `hirsel.core.clean.*` as an unlisted import).
#[test]
fn cleanup_imports_name_their_keyed_definitions_on_mach_o() {
    let source = include_str!("../../../hirsel-core-ir/samples/cleanup.core");
    let module = text::parse(source).unwrap();
    let mut definitions = Definitions::default();
    let caller =
        emit_cranelift_or_llvm(&module, false, 0, "aarch64-apple-darwin", &mut definitions);
    let defined: BTreeSet<String> = definitions
        .objects
        .values()
        .flat_map(|bytes| {
            let file = object::File::parse(&**bytes).unwrap();
            file.symbols()
                .filter(|symbol| symbol.is_definition())
                .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    let file = object::File::parse(&*caller).unwrap();
    let imports: Vec<String> = file
        .symbols()
        .filter(|symbol| symbol.is_undefined())
        .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
        .filter(|name| {
            definitions
                .requested
                .iter()
                .any(|key| name.ends_with(&key.to_string()))
        })
        .collect();
    assert!(!imports.is_empty(), "the caller imports no shared cleanup");
    for name in &imports {
        assert!(
            defined.contains(name),
            "no keyed cleanup object defines {name}"
        );
    }
}
