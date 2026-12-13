//! Source fixtures retain the same reached units for native composition and evaluation.
use crate::{Checked, package};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::{FuncId, Identity, Module};
use hirsel_core_layout::Target;
use std::{collections::HashMap, fmt::Write as _, ops::Deref, process::Command};

pub struct SourceProgram {
    pub modules: Vec<Module>,
    joined: Module,
    /// By joined item, its first site word, bound to the checked sources as a
    /// native link binds them (`SourceMap::item_sites`); 0 for an item no
    /// failure anchor names (`source::anchored_items`).
    pub sites: Vec<u64>,
    _checked: Checked,
}
impl Deref for SourceProgram {
    type Target = Module;
    fn deref(&self) -> &Module {
        &self.joined
    }
}
impl SourceProgram {
    pub fn lower(source: &str, entry: Option<&str>) -> (Self, HashMap<String, FuncId>) {
        Self::lower_with_core(source, entry, &crate::repo().join("core/core"))
    }
    pub fn lower_with_core(
        source: &str,
        entry: Option<&str>,
        core: &std::path::Path,
    ) -> (Self, HashMap<String, FuncId>) {
        let entry = entry.map(|name| DefPath::from_full(&format!("app@1/main/{name}")).unwrap());
        let checked = Checked::source_with_core(source, entry, core);
        let product = &checked.product;
        let mut expected = source
            .lines()
            .filter_map(|l| l.trim().strip_prefix("// expect: refuse "))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut actual = product
            .diagnostics
            .iter()
            .filter(|r| product.index.module_path(r.primary.module).package == package("app"))
            .map(|r| {
                let path = product.index.module_path(r.primary.module);
                let file = checked
                    .corpus
                    .sources
                    .iter()
                    .find(|s| s.module == path)
                    .unwrap();
                let parsed = checked.corpus.parse();
                let at = checked
                    .corpus
                    .sources
                    .iter()
                    .position(|s| s.module == path)
                    .unwrap();
                let syntax = &parsed.files[at].syntax;
                let offset =
                    syntax.items[r.primary.item as usize].file_offset + r.primary.span.start;
                let before = &file.text[..offset as usize];
                format!(
                    "{} at {}:{}",
                    r.rule,
                    before.matches('\n').count() + 1,
                    before.rsplit('\n').next().unwrap().chars().count() + 1
                )
            })
            .collect::<Vec<_>>();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "source refusal rules and sites");
        let app_gaps = product
            .incomplete
            .iter()
            .filter(|r| product.index.module_path(r.primary.module).package == package("app"))
            .collect::<Vec<_>>();
        assert!(app_gaps.is_empty(), "{app_gaps:?}");
        assert!(product.resources.is_empty(), "{:?}", product.resources);
        let roots = product
            .definitions
            .values()
            .filter(|d| {
                d.definition.package_is("app", "1")
                    && d.check.function.is_some()
                    && d.check.refusals.is_empty()
                    && d.incomplete.is_empty()
                    && d.check
                        .template
                        .as_ref()
                        .is_none_or(|t| t.parameters.is_empty())
            })
            .map(|d| Identity::plain(d.definition.clone()))
            .collect::<Vec<_>>();
        Self::checked(checked, roots)
    }
    /// Link a core definition as the entry to a native ABI law. Private kernels
    /// take fixed borrowed storage directly from the trusted caller.
    pub fn core_entries(paths: &[&str]) -> (Self, HashMap<String, FuncId>) {
        Self::core_fixture_entries(paths, None)
    }

    pub fn core_fixture_entries(
        paths: &[&str],
        fixture: Option<(&str, &str)>,
    ) -> (Self, HashMap<String, FuncId>) {
        let checked = if let Some((module, fixture)) = fixture {
            let files = tempfile::tempdir().unwrap();
            let app = files.path().join("main.hirsel");
            std::fs::write(&app, "").unwrap();
            let mut manifest =
                crate::source_manifest("", app, &crate::repo().join("core/core"), "main");
            let core = manifest
                .packages
                .iter_mut()
                .find(|p| p.package == package("core"))
                .unwrap();
            let unit = core
                .sources
                .iter_mut()
                .find(|s| s.modules == [module])
                .unwrap();
            let source = std::fs::read_to_string(&unit.file).unwrap();
            unit.file = files.path().join(format!("{module}.hirsel"));
            std::fs::write(&unit.file, format!("{source}\n{fixture}")).unwrap();
            Checked::check(manifest, files, None)
        } else {
            Checked::source("", None)
        };
        if let Some(d) = checked.product.diagnostics.first() {
            panic!("{}", checked.product.render_refusal(d).unwrap());
        }
        let entries = paths
            .iter()
            .map(|path| Identity::plain(DefPath::from_full(path).unwrap()))
            .collect();
        Self::checked(checked, entries)
    }
    #[cfg(test)]
    pub(crate) fn from_inputs(
        index: &hirsel_core_resolve::NameIndex,
        modules: &[hirsel_core_front::ModuleInput],
        wanted: impl Fn(&DefPath) -> bool,
    ) -> (Self, HashMap<String, FuncId>) {
        let checked = crate::checked_inputs(index, modules);
        let product = &checked.product;
        assert!(product.diagnostics.is_empty(), "{:?}", product.diagnostics);
        assert!(product.resources.is_empty(), "{:?}", product.resources);
        let roots = product
            .definitions
            .values()
            .filter(|d| {
                wanted(&d.definition)
                    && d.check.function.is_some()
                    && d.check
                        .template
                        .as_ref()
                        .is_none_or(|t| t.parameters.is_empty())
            })
            .map(|d| {
                assert!(
                    d.incomplete.is_empty(),
                    "{}: {:?}",
                    d.definition,
                    d.incomplete
                );
                Identity::plain(d.definition.clone())
            })
            .collect::<Vec<_>>();
        Self::checked(checked, roots)
    }
    fn checked(checked: Checked, roots: Vec<Identity>) -> (Self, HashMap<String, FuncId>) {
        let units = checked
            .product
            .units(
                roots.clone(),
                hirsel_core_driver::InstanceLimit::fixed(65_536),
            )
            .unwrap();
        let reached = units.modules().unwrap();
        let joined = hirsel_core_materialize::join(
            &reached,
            roots.first().expect("source fixture has a concrete root"),
        )
        .unwrap()
        .0;
        if let Err(error) = hirsel_core_ir::wf::module(&joined) {
            let listing = hirsel_core_ir::text::print(&joined);
            let function = error.split(':').next().unwrap();
            let id = function
                .strip_prefix('f')
                .and_then(|n| n.parse::<usize>().ok());
            let name = id
                .and_then(|i| joined.functions.get(i))
                .map(|f| &joined.instances[f.instance.index()]);
            let code = listing
                .split(&format!("\nfn {function} = "))
                .nth(1)
                .unwrap_or("")
                .split("\n}")
                .next()
                .unwrap_or("");
            panic!("{error} {name:?}\n{code}");
        }
        let names = joined
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let key = &joined.instances[f.instance.index()];
                (roots.iter().any(|r| r.definition == key.definition)
                    && key.arguments.is_empty()
                    && f.body.is_some())
                .then(|| (key.definition.0.name.clone(), FuncId(i as u32)))
            })
            .collect();
        let modules = reached.iter().map(|u| u.module.clone()).collect();
        (
            Self {
                modules,
                sites: sites(&checked, &joined),
                joined,
                _checked: checked,
            },
            names,
        )
    }
    fn result_modules(&self) -> Vec<Module> {
        use hirsel_core_ir::extent::{ViewContracts, specialize_view_unit};
        let contracts = ViewContracts::resolve(self.joined.clone()).unwrap();
        self.modules
            .iter()
            .map(|module| {
                let mut m = module.clone();
                let recipes = hirsel_core_layout::compute(&m.types).unwrap();
                let imports = contracts.imports(&m, &m.link_symbols());
                specialize_view_unit(&mut m, &recipes, &imports, None);
                hirsel_core_ir::wf::specialized_unit(&m, &imports).unwrap();
                m
            })
            .collect()
    }
    pub fn cranelift_object(
        &self,
        target: &str,
        speed: bool,
        debug: bool,
        observe: bool,
    ) -> Vec<u8> {
        let objects = self
            .result_modules()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                hirsel_cranelift::core::emit_object_for_test_observed(
                    m,
                    &hirsel_core_layout::compute(&m.types).unwrap(),
                    &hirsel_cranelift::core::Options {
                        target,
                        codegen: hirsel_core_ids::CodegenProfile::native_default(speed),
                        debug_lines: debug,
                    },
                    hirsel_core_ids::ContentHash::of_bytes(&i.to_le_bytes()),
                    observe,
                )
                .unwrap()
                .bytes
            })
            .collect::<Vec<_>>();
        combine(&objects, Target::from_triple(target).unwrap())
    }
    pub fn verified_cranelift_object(&self, target: Target, support: Option<Vec<u8>>) -> Vec<u8> {
        use cranelift_module::FuncId;
        use hirsel_cranelift::core::{Options, emit_object_profiled, profile::Observer};

        struct Verify;
        impl Observer for Verify {
            type Span = ();

            fn enter(&self, _: &'static str) {}

            fn compile(
                &self,
                object: &cranelift_object::ObjectModule,
                function: FuncId,
                isa: &dyn cranelift_codegen::isa::TargetIsa,
                context: &mut cranelift_codegen::Context,
            ) -> cranelift_codegen::CodegenResult<()> {
                cranelift_codegen::verify_function(&context.func, isa)
                    .unwrap_or_else(|errors| panic!("{errors}\n{}", context.func.display()));
                ().compile(object, function, isa, context)
            }
        }

        let options = Options {
            target: target.triple(),
            codegen: hirsel_core_ids::CodegenProfile::Speed,
            debug_lines: false,
        };
        let mut objects = self
            .result_modules()
            .iter()
            .enumerate()
            .map(|(i, module)| {
                emit_object_profiled(
                    module,
                    &hirsel_core_layout::compute(&module.types).unwrap(),
                    &options,
                    hirsel_core_ids::ContentHash::of_bytes(&i.to_le_bytes()),
                    &Verify,
                )
                .unwrap()
                .bytes
            })
            .collect::<Vec<_>>();
        objects.extend(support);
        combine(&objects, target)
    }

    pub fn llvm_texts(&self, target: Target, observe: bool, debug: bool) -> Vec<String> {
        self.result_modules()
            .iter()
            .map(|module| {
                hirsel_llvm::core::emit_ir_for_test(module, target, observe, debug, None).unwrap()
            })
            .collect()
    }
    pub fn site_bindings(&self) -> String {
        site_bindings(self, &self.sites, Target::X86_64Linux)
    }
    pub fn llvm_eager_object(
        &self,
        target: Target,
        optimization: hirsel_llvm::core::Optimization,
        debug: bool,
    ) -> Vec<u8> {
        let objects = self
            .result_modules()
            .iter()
            .map(|m| {
                hirsel_llvm::core::emit_object_for_test(m, target, optimization, false, debug)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        combine(&objects, target)
    }

    pub fn llvm_object(
        &self,
        target: Target,
        speed: bool,
        debug: bool,
        composed: bool,
        observe: bool,
    ) -> Vec<u8> {
        self.llvm_object_exported(target, speed, debug, composed, observe, None)
    }
    pub fn llvm_program(
        &self,
        target: Target,
        debug: bool,
        observe: bool,
        exports: &[FuncId],
    ) -> Vec<u8> {
        self.llvm_object_exported(target, true, debug, true, observe, Some(exports))
    }
    pub fn llvm_program_with_counter_range_folds(
        &self,
        target: Target,
        exports: &[FuncId],
    ) -> (Vec<u8>, hirsel_llvm_lazy::CounterRangeFolds) {
        self.llvm_composed(target, false, false, Some(exports), |units, exports| {
            hirsel_llvm_lazy::emit_program_with_counter_range_folds_for_test(units, exports, target)
        })
        .unwrap()
    }
    fn llvm_object_exported(
        &self,
        target: Target,
        speed: bool,
        debug: bool,
        composed: bool,
        observe: bool,
        exports: Option<&[FuncId]>,
    ) -> Vec<u8> {
        if composed {
            self.llvm_composed(target, debug, observe, exports, |units, exports| {
                hirsel_llvm_lazy::emit_program_for_target(units, exports, target)
            })
            .unwrap()
        } else {
            let objects = self
                .llvm_texts(target, observe, debug)
                .iter()
                .map(|s| hirsel_llvm_lazy::compile_ir_for_target(s, speed, target).unwrap())
                .collect::<Vec<_>>();
            combine(&objects, target)
        }
    }

    fn llvm_composed<T>(
        &self,
        target: Target,
        debug: bool,
        observe: bool,
        exports: Option<&[FuncId]>,
        emit: impl FnOnce(&[hirsel_llvm_lazy::Unit<'_>], &[String]) -> T,
    ) -> T {
        let modules = self.result_modules();
        let refs = modules.iter().collect::<Vec<_>>();
        let facts = hirsel_core_ir::roles::Facts::program(&refs, &[]);
        let texts = modules
            .iter()
            .zip(&facts)
            .map(|(module, facts)| {
                hirsel_llvm::core::emit_ir_for_test(module, target, observe, debug, Some(facts))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let units = texts
            .iter()
            .map(|s| hirsel_llvm_lazy::Unit::Text(s))
            .collect::<Vec<_>>();
        let exports = exports.map_or_else(
            || {
                self.joined
                    .functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.body.is_some())
                    .map(|(i, _)| FuncId(i as u32))
                    .collect()
            },
            <[FuncId]>::to_vec,
        );
        let exports = exports
            .into_iter()
            .map(|f| hirsel_llvm::core::symbol(&self.joined, f))
            .collect::<Vec<_>>();
        emit(&units, &exports)
    }
}
pub fn combine(objects: &[Vec<u8>], target: Target) -> Vec<u8> {
    let scratch = tempfile::tempdir().unwrap();
    let compiler = match target {
        Target::X86_64Linux => Some(
            std::path::PathBuf::from(
                std::env::var_os("LLVM_SYS_231_PREFIX").expect("pinned LLVM prefix"),
            )
            .join("bin/clang")
            .into_os_string(),
        ),
        Target::Aarch64Linux => std::env::var_os("HIRSEL_AARCH64_CC"),
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => None,
    }
    .unwrap_or_else(|| panic!("no declared native compiler for {}", target.triple()));
    let mut link = Command::new(compiler);
    link.args(["-r", "-nostdlib"]);
    for (i, bytes) in objects.iter().enumerate() {
        let path = scratch.path().join(format!("unit-{i}.o"));
        std::fs::write(&path, bytes).unwrap();
        link.arg(path);
    }
    let output = scratch.path().join("program.o");
    let result = link.arg("-o").arg(&output).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    std::fs::read(output).unwrap()
}

fn sites(checked: &Checked, joined: &Module) -> Vec<u64> {
    let anchored = hirsel_core_ir::source::anchored_items(joined);
    checked
        .product
        .native_sources(&anchored)
        .unwrap()
        .item_sites(&joined.items)
        .unwrap()
}

pub mod counted_loops {
    pub const SEEDS: [u64; 2] = [0x1543, 0x9e37_79b9_7f4a_7c15];

    pub fn choices(mut state: u64) -> impl FnMut(u64) -> u64 {
        move |options| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut x = state;
            x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            (x ^ (x >> 31)) % options
        }
    }

    #[derive(Clone, Copy)]
    pub enum CollectionShape {
        Store,
        WholeCopy,
        OffsetCopy,
        MutCall,
        Push,
        BackEdge,
    }

    impl CollectionShape {
        pub const ALL: [Self; 6] = [
            Self::Store,
            Self::WholeCopy,
            Self::OffsetCopy,
            Self::MutCall,
            Self::Push,
            Self::BackEdge,
        ];

        pub fn label(self) -> &'static str {
            match self {
                Self::Store => "store",
                Self::WholeCopy => "whole_copy",
                Self::OffsetCopy => "offset_copy",
                Self::MutCall => "mut_call",
                Self::Push => "refused_push",
                Self::BackEdge => "back_edge",
            }
        }

        pub const CHECK: &str = "table[key]";

        pub fn source(self, name: &str, extent: u64, key: u64) -> String {
            let (helper, seed_key, before_load, load_key, after_load) = match self {
                Self::Store => (
                    "",
                    "",
                    "cells[at & 63].key = good",
                    "cells[j % 100].key",
                    "",
                ),
                Self::WholeCopy => (
                    "",
                    "cells[at & 63].key = good\n    let copied: Inline[Cell, 100] = cells",
                    "",
                    "copied[j % 100].key",
                    "",
                ),
                Self::OffsetCopy => (
                    "",
                    r#"let mut rows: Inline[Inline[Cell, 100], 2] = [cells; 2]
    rows[1][at & 63].key = value
    let copied: Inline[Cell, 100] = rows[1]
    rows[1][at & 63].key = good"#,
                    "",
                    "if j % 2 == 0 { copied[at & 63].key } else { rows[1 ^ (depth & 1)][at & 63].key }",
                    "",
                ),
                Self::MutCall => (
                    r#"fn revise(mut cells: Inline[Cell, 100], at: u64, value: u64, depth: u64) {
    if depth == 0 { cells[at].key = value }
    else { revise(mut cells, at, value, depth - 1) }
}"#,
                    "cells[at & 63].key = good",
                    "if j == 1 { revise(mut cells, at & 63, value, depth) }",
                    "cells[j % 100].key",
                    "",
                ),
                Self::Push => (
                    "",
                    "",
                    r#"cells[j % 100].key = value
        let attempt = isolate(scoped fn() -> Result[(), Capacity] {
            let mut queue: List[u64] = list.new()
            bound bytes depth { list.push(mut queue, j) }
        })
        match take attempt {
            Ok(Ok(Ok(()))) => { cells[j % 100].key = good },
            Ok(Error(take causes)) => {
                let mut refused = false
                for cause in causes {
                    match cause.kind { Capacity(_) => { refused = true }, _ => { return 2 } }
                }
                if !refused { return 2 }
            },
            _ => { return 2 },
        }"#,
                    "cells[j % 100].key",
                    "",
                ),
                Self::BackEdge => (
                    "",
                    "cells[at & 63].key = good",
                    "",
                    "cells[j % 100].key",
                    "if j == depth { cells[at & 63].key = value }",
                ),
            };
            let check = Self::CHECK;
            format!(
                r#"type Cell {{ key: u64, pad: u64 }}
{helper}
fn {name}(trips: u64, at: u64, value: u64, depth: u64) -> u64 {{
    let good = {key}u64
    let mut cells: Inline[Cell, 100] = [Cell(key: 0, pad: 0); 100]
    for i in 0u64 .. 100 {{
        cells[i].pad = i ^ value
    }}
    let mut table: Inline[u64, {extent}] = [0u64; {extent}]
    table[good] = 1
    {seed_key}
    let mut out = 0u64
    for j in 0u64 .. trips {{
        {before_load}
        let key = {load_key}
        out = {check}
        {after_load}
    }}
    out
}}
"#
            )
        }
    }
}

pub fn site_bindings(module: &Module, sites: &[u64], target: Target) -> String {
    let mut bindings = String::new();
    for (item, &site) in module.items.iter().zip(sites) {
        if site == 0 {
            continue;
        }
        let directive = if target.symbol_prefix().is_empty() {
            ".hidden"
        } else {
            ".private_extern"
        };
        writeln!(
            bindings,
            "__asm__(\".globl {0}\\n{directive} {0}\\n.set {0}, {site}\\n\");",
            format_args!(
                "{}{}",
                target.symbol_prefix(),
                hirsel_core_ir::source::site_symbol(item)
            ),
        )
        .unwrap();
    }
    bindings
}
