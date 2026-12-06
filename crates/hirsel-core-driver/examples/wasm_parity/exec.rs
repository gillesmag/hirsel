//! Three-way execution oracle: Eval (hirsel-core-eval pure), Native x86_64 (Cranelift + core-rt),
//! and Wasm32 compute (in-tree Wasmtime).
use hirsel_core_contained::wasmtime::{
    Engine, Instance, Memory, Module as WasmModule, Store, TypedFunc,
};
use hirsel_core_driver::{
    CheckRequest, Driver, Meter,
    compute::{ComputeKit, ComputeProfile, link_module},
    native::DEFAULT_INSTANCE_LIMIT,
};
use hirsel_core_eval::{self as eval, Outcome as EvalOutcome};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use hirsel_core_ir::{self as ir, FuncId, Identity, Module as IrModule, Param, Scalar, Ty};
use hirsel_core_layout::{Layout, abi_layout::CAUSE_KIND_START};
use hirsel_cranelift::core::{Options as CraneliftOptions, emit_object_with_layouts};
use std::{
    collections::BTreeMap,
    error::Error,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const MAP_KEY_LO: u64 = 0x5a5a_5a5a_5a5a_5a5a;
pub const MAP_KEY_HI: u64 = 0x5a5a_5a5a_5a5a_5a5a;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Returned(Vec<u64>),
    Failed(Vec<u32>),
    Stopped(String),
}

pub fn cause_code(name: &str) -> u32 {
    match name {
        "Overflow" => 0,
        "Bounds" => 1,
        "Division" => 2,
        "Unwrap" => 3,
        "Fail" => 4,
        "Cancelled" => 5,
        "Capacity" => 6,
        "OutOfTime" => 7,
        "Stack" => 8,
        other => panic!("unknown cause kind {other}"),
    }
}

pub fn cause_name(code: u32) -> &'static str {
    match code {
        0 => "Overflow",
        1 => "Bounds",
        2 => "Division",
        3 => "Unwrap",
        4 => "Fail",
        5 => "Cancelled",
        6 => "Capacity",
        7 => "OutOfTime",
        8 => "Stack",
        _ => "Unknown",
    }
}

pub fn describe_outcome(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Returned(words) => format!("Returned({words:?})"),
        Outcome::Failed(kinds) => {
            let names: Vec<_> = kinds.iter().map(|&k| cause_name(k)).collect();
            format!("Failed([{}])", names.join(", "))
        }
        Outcome::Stopped(stop) => format!("Stopped({stop})"),
    }
}

pub struct RawWasm {
    store: Store<()>,
    memory: Memory,
    call: TypedFunc<(u32, u64, u64, u64, u64), u32>,
    base: usize,
}

impl RawWasm {
    pub fn new(bytes: &[u8]) -> Result<Self, Box<dyn Error>> {
        let mut store = Store::new(&Engine::default(), ());
        let module = WasmModule::new(store.engine(), bytes)?;
        let instance = Instance::new(&mut store, &module, &[])?;
        let base = instance
            .get_global(&mut store, "raw_words")
            .ok_or("missing raw_words global")?
            .get(&mut store)
            .i32()
            .ok_or("raw_words is not i32")? as usize;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("missing exported memory")?;
        let call = instance.get_typed_func(&mut store, "raw_call")?;
        Ok(Self {
            store,
            memory,
            call,
            base,
        })
    }

    pub fn invoke(
        &mut self,
        id: usize,
        args: &[u64],
        results: &[Ty],
        bytes_limit: u64,
        steps_limit: u64,
    ) -> Result<Outcome, Box<dyn Error>> {
        for (i, arg) in args.iter().enumerate() {
            self.memory
                .write(&mut self.store, self.base + i * 8, &arg.to_le_bytes())?;
        }
        let status = match self.call.call(
            &mut self.store,
            (id as u32, bytes_limit, steps_limit, MAP_KEY_LO, MAP_KEY_HI),
        ) {
            Ok(status) => status,
            Err(trap) => return Ok(Outcome::Stopped(format!("WasmTrap({trap})"))),
        };
        match status {
            0 => {
                let mut out = Vec::with_capacity(results.len());
                for (i, &ty) in results.iter().enumerate() {
                    let word = self.word(i)?;
                    out.push(eval::observed(ty, word));
                }
                Ok(Outcome::Returned(out))
            }
            1 => {
                let mut kinds = Vec::new();
                let mut cell = self.word(4)? as usize;
                let mut guard = 0usize;
                while cell != 0 && guard < 1024 {
                    let mut raw = [0u8; 36];
                    self.memory.read(&self.store, cell, &mut raw)?;
                    let tag = u64::from_le_bytes(raw[16..24].try_into()?);
                    let kind = if tag < CAUSE_KIND_START {
                        4
                    } else {
                        (tag - CAUSE_KIND_START) as u32
                    };
                    kinds.push(kind);
                    cell = u32::from_le_bytes(raw[32..36].try_into()?) as usize;
                    guard += 1;
                }
                if kinds.is_empty() {
                    kinds.push(self.word(0)? as u32);
                }
                Ok(Outcome::Failed(kinds))
            }
            2 => Ok(Outcome::Stopped("HostMemory".into())),
            3 => Ok(Outcome::Stopped("InvalidExport".into())),
            4 => Ok(Outcome::Stopped("Activations".into())),
            5 => Ok(Outcome::Stopped("StepAccountOverflow".into())),
            other => Ok(Outcome::Stopped(format!("Status({other})"))),
        }
    }

    fn word(&self, i: usize) -> Result<u64, Box<dyn Error>> {
        let mut word = [0u8; 8];
        self.memory
            .read(&self.store, self.base + i * 8, &mut word)?;
        Ok(u64::from_le_bytes(word))
    }
}

pub struct CallSpec {
    pub label: String,
    pub func: FuncId,
    pub args: Vec<u64>,
    pub limit: u64,
}

fn scalar_word(ty: Ty, word: u64) -> u64 {
    match ty {
        Ty::Scalar(scalar) if scalar.size() < 8 => word & ((1u64 << (scalar.size() * 8)) - 1),
        _ => word,
    }
}

/// The words Eval is called with: native and Wasm entry points narrow each
/// scalar to its ABI width.
pub fn eval_args(module: &IrModule, call: &CallSpec) -> Vec<u64> {
    let sig = &module.signatures[module.functions[call.func.index()].signature.index()];
    let mut args = call.args.clone();
    for (arg, param) in args.iter_mut().zip(&sig.params) {
        if let Param::Value(ty) = *param {
            *arg = scalar_word(ty, *arg);
        }
    }
    args
}

pub fn eval_outcome(module: &IrModule, call: &CallSpec, outcome: EvalOutcome) -> Outcome {
    let sig = &module.signatures[module.functions[call.func.index()].signature.index()];
    match outcome {
        EvalOutcome::Returned(words) => Outcome::Returned(
            words
                .into_iter()
                .zip(&sig.results)
                .map(|(w, &ty)| eval::observed(ty, w))
                .collect(),
        ),
        EvalOutcome::Failed(causes) => {
            Outcome::Failed(causes.iter().map(|c| cause_code(c)).collect())
        }
        EvalOutcome::Stopped(stop) => Outcome::Stopped(stop.to_string()),
    }
}

pub fn run_eval(module: &IrModule, calls: &[CallSpec]) -> Vec<Outcome> {
    calls
        .iter()
        .map(|call| {
            let run = eval::run(module, call.func, &eval_args(module, call), call.limit);
            eval_outcome(module, call, run.outcome)
        })
        .collect()
}

fn ctype(t: Ty) -> &'static str {
    match t {
        Ty::Ptr => "void*",
        Ty::Scalar(Scalar::Bool | Scalar::U8) => "uint8_t",
        Ty::Scalar(Scalar::I8) => "int8_t",
        Ty::Scalar(Scalar::U16) => "uint16_t",
        Ty::Scalar(Scalar::I16) => "int16_t",
        Ty::Scalar(Scalar::Char | Scalar::U32) => "uint32_t",
        Ty::Scalar(Scalar::I32) => "int32_t",
        Ty::Scalar(Scalar::I64) => "int64_t",
        Ty::Scalar(Scalar::U64) => "uint64_t",
        Ty::Scalar(Scalar::F32) => "float",
        Ty::Scalar(Scalar::F64) => "double",
        Ty::Vector(_) => unreachable!("parity entry points use scalar ABI"),
    }
}

fn result_layout(s: &ir::Signature) -> (bool, Vec<u32>, u32) {
    let mut offset = 0u32;
    let mut align = 1u32;
    let mut offsets = Vec::with_capacity(s.results.len() + 1);
    for t in s.results.iter().copied().chain([Ty::Scalar(Scalar::U8)]) {
        let size = match t {
            Ty::Ptr => 8,
            Ty::Scalar(sc) => sc.size() as u32,
            Ty::Vector(v) => v.size() as u32,
        };
        align = align.max(size);
        offset = offset.next_multiple_of(size);
        offsets.push(offset);
        offset += size;
    }
    offset = offset.next_multiple_of(align);
    (offset > 16, offsets, offset)
}

pub fn run_native(
    module: &IrModule,
    calls: &[CallSpec],
    runtime_archive: &Path,
    cc: &Path,
) -> Result<Vec<Outcome>, Box<dyn Error>> {
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let layouts = hirsel_core_layout::compute(&module.types)
        .map_err(|e| format!("native layout failed: {e:?}"))?;
    let object = emit_object_with_layouts(
        module,
        &layouts,
        &CraneliftOptions {
            target: "x86_64-unknown-linux-gnu",
            optimize: false,
            debug_lines: false,
        },
        ContentHash([0x90; 32]),
    )
    .map_err(|e| format!("cranelift emit failed: {e:?}"))?
    .bytes;

    let scratch = tempfile::tempdir()?;
    fs::write(scratch.path().join("input.o"), &object)?;
    for (name, text) in [
        (
            "hirsel_core_rt.h",
            include_str!("../../../hirsel-core-rt/include/hirsel_core_rt.h"),
        ),
        (
            "hirsel_core_rt_host.h",
            include_str!("../../../hirsel-core-rt/include/hirsel_core_rt_host.h"),
        ),
        (
            "hirsel_core_rt_sites.h",
            include_str!("../../../hirsel-core-rt/include/hirsel_core_rt_sites.h"),
        ),
        (
            "hirsel_core_rt_tasks.h",
            include_str!("../../../hirsel-core-rt/include/hirsel_core_rt_tasks.h"),
        ),
        (
            "hirsel_core_rt_isolate.h",
            include_str!("../../../hirsel-core-rt/include/hirsel_core_rt_isolate.h"),
        ),
    ] {
        fs::write(scratch.path().join(name), text)?;
    }

    let mut source = String::from(
        "#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n#include <stdbool.h>\n#include \"hirsel_core_rt.h\"\n\
         extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);\n\
         void hirsel_core_test_drop_trace(uint64_t n) { (void)n; }\n",
    );
    for (i, s) in module.signatures.iter().enumerate() {
        if !s.has_vectors() && !s.results.is_empty() {
            write!(source, "struct r{i} {{ ")?;
            for (j, &t) in s.results.iter().enumerate() {
                write!(source, "{} v{j}; ", ctype(t))?;
            }
            source.push_str("uint8_t status; };\n");
        }
    }
    for f in &module.functions {
        if f.body.is_none() {
            continue;
        }
        let s = &module.signatures[f.signature.index()];
        if s.has_vectors() {
            continue;
        }
        let result = if s.results.is_empty() {
            "uint8_t".into()
        } else {
            format!("struct r{}", f.signature.0)
        };
        write!(
            source,
            "extern {result} {}(void*",
            module.identity(f.instance).symbol()
        )?;
        if s.dest.is_some() {
            source.push_str(", void*");
        }
        for p in &s.params {
            let c = match p {
                Param::Value(t) => ctype(*t),
                Param::Address { .. } => "void*",
            };
            write!(source, ", {c}")?;
        }
        source.push_str(", uint64_t);\n");
    }
    let sites = ir::source::module_sites(module);
    for (item, site) in module.items.iter().zip(&sites) {
        writeln!(
            source,
            "__asm__(\".globl {0}\\n.hidden {0}\\n.set {0}, {site}\\n\");",
            ir::source::site_symbol(item)
        )?;
    }

    source.push_str("int main(void) {\n");
    for (i, call) in calls.iter().enumerate() {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let (indirect, result_offsets, result_size) = result_layout(s);
        writeln!(
            source,
            "{{ HirselCoreContext *ctx = hirsel_core_test_context_new(UINT64_C({}));",
            call.limit
        )?;
        for (j, (p, &arg)) in s.params.iter().zip(&call.args).enumerate() {
            let Param::Value(t) = p else {
                return Err("native parity expects scalar parameters".into());
            };
            write!(
                source,
                "uint64_t bits{j} = UINT64_C({arg}); {} a{j}; ",
                ctype(*t)
            )?;
            if t.is_float() {
                writeln!(source, "memcpy(&a{j}, &bits{j}, sizeof(a{j}));")?;
            } else {
                writeln!(source, "a{j} = ({})bits{j};", ctype(*t))?;
            }
        }
        if indirect {
            writeln!(
                source,
                "_Alignas(8) uint8_t returned_place[{}];",
                result_size.max(1)
            )?;
        }
        if let Some(ty) = s.dest {
            let Layout::Fixed(layout) = &layouts[ty.index()].layout else {
                return Err("compact destination unsupported at scalar boundary".into());
            };
            writeln!(
                source,
                "_Alignas({}) uint8_t destination_place[{}];",
                layout.align,
                layout.size.max(1)
            )?;
        }
        if s.results.is_empty() {
            write!(
                source,
                "uint64_t status = {}(ctx",
                module.identity(f.instance).symbol()
            )?;
        } else {
            write!(
                source,
                "struct r{} value = {}(ctx",
                f.signature.0,
                module.identity(f.instance).symbol()
            )?;
        }
        if s.dest.is_some() {
            source.push_str(", destination_place");
        }
        for j in 0..call.args.len() {
            write!(source, ", a{j}")?;
        }
        source.push_str(", 0);\n");
        if indirect {
            source.push_str("memcpy(returned_place, &value, sizeof value);\n");
            let status_offset = result_offsets[s.results.len()];
            writeln!(
                source,
                "uint64_t status = 0; memcpy(&status, returned_place + {status_offset}, 1);"
            )?;
        } else if !s.results.is_empty() {
            source.push_str("uint64_t status = value.status;\n");
        }
        source.push_str(
            "fwrite(&status, 8, 1, stdout); HirselCoreCauseCell *causes = 0;\n\
             if (status) {\n\
                 causes = hirsel_core_causes_take(ctx);\n\
                 uint64_t count = 0;\n\
                 for (const HirselCoreCauseCell *c = causes; c; c = hirsel_core_cause_next(c)) count++;\n\
                 fwrite(&count, 8, 1, stdout);\n\
                 for (const HirselCoreCauseCell *c = causes; c; c = hirsel_core_cause_next(c)) {\n\
                     uint64_t kind = hirsel_core_cause_kind(hirsel_core_cause_value(c));\n\
                     fwrite(&kind, 8, 1, stdout);\n\
                 }\n\
             } else {\n",
        );
        writeln!(
            source,
            "uint64_t count = {}; fwrite(&count, 8, 1, stdout);",
            s.results.len()
        )?;
        for (j, &t) in s.results.iter().enumerate() {
            writeln!(source, "uint64_t out{i}_{j} = 0;")?;
            if indirect {
                let sz = match t {
                    Ty::Ptr => 8,
                    Ty::Scalar(sc) => sc.size(),
                    Ty::Vector(_) => unreachable!(),
                };
                writeln!(
                    source,
                    "memcpy(&out{i}_{j}, returned_place + {}, {sz});",
                    result_offsets[j]
                )?;
            } else if t.is_float() {
                writeln!(
                    source,
                    "memcpy(&out{i}_{j}, &value.v{j}, sizeof(value.v{j}));"
                )?;
            } else {
                let mask: u64 = match match t {
                    Ty::Ptr => 64,
                    Ty::Scalar(sc) => sc.size() as u32 * 8,
                    Ty::Vector(_) => unreachable!(),
                } {
                    64 => u64::MAX,
                    n => (1u64 << n) - 1,
                };
                writeln!(
                    source,
                    "out{i}_{j} = ((uint64_t)(uintptr_t)value.v{j}) & UINT64_C({mask});"
                )?;
            }
            writeln!(source, "fwrite(&out{i}_{j}, 8, 1, stdout);")?;
        }
        source.push_str(
            "}\n\
             hirsel_core_causes_drop(causes);\n\
             hirsel_core_context_free(ctx);\n\
             }\n",
        );
    }
    source.push_str("return 0;\n}\n");

    fs::write(scratch.path().join("caller.c"), &source)?;
    let executable = scratch.path().join("run");
    let link = Command::new(cc)
        .arg(scratch.path().join("caller.c"))
        .arg(scratch.path().join("input.o"))
        .arg("-fPIC")
        .arg(runtime_archive)
        .args(["-lm", "-ldl", "-lpthread", "-lrt", "-lutil", "-pie", "-o"])
        .arg(&executable)
        .output()
        .map_err(|error| format!("launch native linker {}: {error}", cc.display()))?;
    if !link.status.success() {
        return Err(format!(
            "native link with {} failed:\n{}",
            cc.display(),
            String::from_utf8_lossy(&link.stderr)
        )
        .into());
    }
    let output = Command::new(&executable).output().map_err(|error| {
        format!(
            "run native parity executable {}: {error}",
            executable.display()
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "native execution failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }

    let words: Vec<u64> = output
        .stdout
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let mut cursor = 0usize;
    let mut results = Vec::with_capacity(calls.len());
    for call in calls {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let status = *words.get(cursor).ok_or("truncated native output")?;
        let count = *words.get(cursor + 1).ok_or("truncated native output")? as usize;
        cursor += 2;
        let payload = words
            .get(cursor..cursor + count)
            .ok_or("truncated native payload")?;
        cursor += count;
        if status == 0 {
            let observed = payload
                .iter()
                .zip(&s.results)
                .map(|(&w, &ty)| eval::observed(ty, w))
                .collect();
            results.push(Outcome::Returned(observed));
        } else {
            results.push(Outcome::Failed(payload.iter().map(|&k| k as u32).collect()));
        }
    }
    Ok(results)
}

pub fn run_wasm_module(
    module: &IrModule,
    exports: &[Identity],
    calls: &[CallSpec],
    kit: &ComputeKit,
    profile: ComputeProfile,
) -> Result<Vec<Outcome>, Box<dyn Error>> {
    let wasm = link_module(module, exports, kit, profile)?;
    let mut raw = RawWasm::new(&wasm)?;
    let export_ids: BTreeMap<Identity, usize> = exports
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let mut out = Vec::with_capacity(calls.len());
    for call in calls {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let id = export_ids[&module.identity(f.instance)];
        let outcome = raw.invoke(id, &call.args, &s.results, call.limit, u64::MAX)?;
        if matches!(outcome, Outcome::Stopped(_)) {
            raw = RawWasm::new(&wasm)?;
        }
        out.push(outcome);
    }
    Ok(out)
}

#[derive(Clone)]
pub struct SourceCall {
    pub label: String,
    pub export: DefPath,
    pub args: Vec<u64>,
    pub limit: u64,
    pub expected: Option<Outcome>,
}

pub struct ParityEnv {
    pub checkout: PathBuf,
    pub kit: ComputeKit,
    pub runtime_archive: PathBuf,
    pub cc: PathBuf,
    /// `--emit DIR`: each source module's bytes, and each of its returning
    /// calls timed under Wasmtime, for the G4 size and speed baselines.
    pub emit: Option<PathBuf>,
    /// `--classify`: the file W2.6 report rows are appended to; no engine runs.
    pub classify: Option<PathBuf>,
    /// `--dform`: the V2 D path against Eval in place of the C path and Native.
    pub dform: bool,
}

#[derive(Clone, Debug)]
pub struct CallFailure {
    pub label: String,
    pub detail: String,
}

pub fn run_source_batch(
    env: &ParityEnv,
    request: CheckRequest,
    package: &PackageId,
    roots: &[DefPath],
    calls: &[SourceCall],
    profile: ComputeProfile,
) -> Result<Vec<CallFailure>, Box<dyn Error>> {
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let mut meter = Meter::new(false);

    // 1. Compile to Wasm32 through the real compute admission + lowering pipeline,
    // or, for a classifier report, only to the closed module that lowering takes.
    let (compiled, classified) = match &env.classify {
        None if !env.dform => (
            Some(driver.compile_compute(
                request.clone(),
                package,
                roots,
                &env.kit,
                profile,
                &mut meter,
            )?),
            None,
        ),
        _ => {
            let (_, module) =
                driver.compute_module(request.clone(), package, roots, profile, &mut meter)?;
            (None, Some(module))
        }
    };

    // 2. Lower the exact same source request to CoreIR for Eval and Native x86_64.
    let product = driver.check(request, &mut meter)?;
    if let Some(d) = product.diagnostics.first() {
        return Err(product.render_refusal(d)?.into());
    }
    let identities: Vec<_> = roots.iter().cloned().map(Identity::plain).collect();
    let units = product
        .units(identities.clone(), DEFAULT_INSTANCE_LIMIT)
        .map_err(|e| e.to_string())?;
    let unit_modules = units.modules()?;
    let (ir_module, _) = hirsel_core_materialize::join(&unit_modules, &identities[0])
        .map_err(|e| format!("join: {e}"))?;

    let func_by_def = plain_functions(&ir_module);
    if let Some(module) = classified {
        let in_module = plain_functions(&module);
        let mut native = Vec::new();
        let mut counted = Vec::new();
        for c in calls {
            let spec = |func: Option<&FuncId>| {
                Ok::<_, String>(CallSpec {
                    label: c.label.clone(),
                    func: *func.ok_or_else(|| format!("missing function for {}", c.export))?,
                    args: c.args.clone(),
                    limit: c.limit,
                })
            };
            native.push(spec(func_by_def.get(&c.export))?);
            counted.push(spec(in_module.get(&c.export))?);
        }
        let label = &calls[0].label;
        let Some(file) = &env.classify else {
            let baseline = super::dform::run_eval_observed(&ir_module, &native);
            let exports: Vec<Identity> = roots.iter().cloned().map(Identity::plain).collect();
            let out =
                super::dform::run_dform_module(&module, &exports, &counted, &env.kit, profile)?;
            let mut failures = Vec::new();
            for ((call, eval_out), d) in calls.iter().zip(baseline).zip(out) {
                let expected = call.expected.as_ref().map(|expected| match expected {
                    Outcome::Returned(words) => {
                        let f = func_by_def[&call.export];
                        let sig =
                            &ir_module.signatures[ir_module.functions[f.index()].signature.index()];
                        Outcome::Returned(
                            words
                                .iter()
                                .zip(&sig.results)
                                .map(|(&word, &ty)| eval::observed(ty, scalar_word(ty, word)))
                                .collect(),
                        )
                    }
                    other => other.clone(),
                });
                if eval_out != d
                    || expected
                        .as_ref()
                        .is_some_and(|x| *x != eval_out.outcome || *x != d.outcome)
                {
                    failures.push(CallFailure {
                        label: call.label.clone(),
                        detail: format!(
                            "eval {}, dform {}{}",
                            eval_out.describe(),
                            d.describe(),
                            expected
                                .map(|e| format!(", expected {}", describe_outcome(&e)))
                                .unwrap_or_default(),
                        ),
                    });
                }
            }
            return Ok(failures);
        };
        let baseline = run_eval(&ir_module, &native);
        return Ok(
            super::classify::record(file, label, &module, &counted, Some(&baseline))?
                .into_iter()
                .map(|detail| CallFailure {
                    label: label.clone(),
                    detail,
                })
                .collect(),
        );
    }
    let (descriptor, wasm_bytes) = compiled.expect("compiled unless classifying");
    let export_index: BTreeMap<DefPath, usize> = descriptor
        .exports
        .iter()
        .enumerate()
        .map(|(i, e)| (e.definition.clone(), i))
        .collect();

    let mut call_specs = Vec::with_capacity(calls.len());
    for c in calls {
        let func = *func_by_def
            .get(&c.export)
            .ok_or_else(|| format!("missing joined function for {}", c.export))?;
        call_specs.push(CallSpec {
            label: c.label.clone(),
            func,
            args: c.args.clone(),
            limit: c.limit,
        });
    }

    // 3. Execute on all three independent engines.
    let eval_outcomes = run_eval(&ir_module, &call_specs);
    let native_outcomes = run_native(&ir_module, &call_specs, &env.runtime_archive, &env.cc)?;
    let mut raw = RawWasm::new(&wasm_bytes)?;
    let mut failures = Vec::new();
    let mut timed = Vec::new();
    for ((call, spec), (eval_out, native_out)) in calls
        .iter()
        .zip(&call_specs)
        .zip(eval_outcomes.into_iter().zip(native_outcomes))
    {
        let f = &ir_module.functions[spec.func.index()];
        let sig = &ir_module.signatures[f.signature.index()];
        let id = export_index[&call.export];
        let wasm_out = raw.invoke(id, &call.args, &sig.results, call.limit, u64::MAX)?;
        if matches!(wasm_out, Outcome::Stopped(_)) {
            raw = RawWasm::new(&wasm_bytes)?;
        }
        if let (Some(_), Outcome::Returned(words)) = (&env.emit, &wasm_out) {
            let nanos = time_call(&mut raw, id, &call.args, &sig.results, call.limit)?;
            timed.push(serde_json::json!({
                "label": call.label, "export": id, "limit": call.limit.to_string(),
                "args": call.args.iter().map(u64::to_string).collect::<Vec<_>>(),
                "word0": words.first().map(u64::to_string), "wasmtime_ns": nanos,
            }));
        }
        let mut mismatch = eval_out != native_out || eval_out != wasm_out;
        if let Some(expected) = &call.expected {
            let expected = match expected {
                Outcome::Returned(words) => Outcome::Returned(
                    words
                        .iter()
                        .zip(&sig.results)
                        .map(|(&word, &ty)| eval::observed(ty, scalar_word(ty, word)))
                        .collect(),
                ),
                other => other.clone(),
            };
            if eval_out != expected || native_out != expected || wasm_out != expected {
                mismatch = true;
            }
        }
        if mismatch {
            let exp_str = call
                .expected
                .as_ref()
                .map(|e| format!(", expected {}", describe_outcome(e)))
                .unwrap_or_default();
            failures.push(CallFailure {
                label: call.label.clone(),
                detail: format!(
                    "eval {}, native {}, wasm32 {}{exp_str}",
                    describe_outcome(&eval_out),
                    describe_outcome(&native_out),
                    describe_outcome(&wasm_out),
                ),
            });
        }
    }
    if let Some(dir) = &env.emit {
        emit_module(dir, &calls[0].label, &wasm_bytes, timed)?;
    }
    Ok(failures)
}

/// The module's non-generic functions with bodies, by definition.
fn plain_functions(module: &IrModule) -> BTreeMap<DefPath, FuncId> {
    let mut out = BTreeMap::new();
    for (idx, fun) in module.functions.iter().enumerate() {
        if fun.body.is_some() {
            let id = module.identity(fun.instance);
            if id == Identity::plain(id.definition.clone()) {
                out.insert(id.definition.clone(), FuncId(idx as u32));
            }
        }
    }
    out
}

/// The fastest of repeated runs of one call, in nanoseconds: at least three,
/// and more until 300 ms have passed or 1,000 have run.
fn time_call(
    raw: &mut RawWasm,
    id: usize,
    args: &[u64],
    results: &[Ty],
    limit: u64,
) -> Result<u64, Box<dyn Error>> {
    let started = std::time::Instant::now();
    let mut best = u64::MAX;
    let mut runs = 0;
    while runs < 3 || (started.elapsed().as_millis() < 300 && runs < 1000) {
        let run = std::time::Instant::now();
        let outcome = raw.invoke(id, args, results, limit, u64::MAX)?;
        best = best.min(run.elapsed().as_nanos() as u64);
        if !matches!(outcome, Outcome::Returned(_)) {
            return Err(format!("a timed rerun ended {}", describe_outcome(&outcome)).into());
        }
        runs += 1;
    }
    Ok(best)
}

/// Writes a module as `DIR/<first call>.wasm` and appends its record to
/// `DIR/modules.jsonl`.
fn emit_module(
    dir: &Path,
    first: &str,
    wasm: &[u8],
    calls: Vec<serde_json::Value>,
) -> Result<(), Box<dyn Error>> {
    use std::io::Write as _;
    let name: String = first
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let file = format!("{name}.wasm");
    fs::create_dir_all(dir)?;
    fs::write(dir.join(&file), wasm)?;
    let record = serde_json::json!({"module": file, "bytes": wasm.len(), "calls": calls});
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("modules.jsonl"))?;
    writeln!(log, "{record}")?;
    Ok(())
}
