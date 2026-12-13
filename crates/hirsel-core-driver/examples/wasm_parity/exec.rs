//! Three-way execution oracle: Eval (hirsel-core-eval pure), Native x86_64 (Cranelift + core-rt),
//! and Wasm32 compute (in-tree Wasmtime).
use super::wasm::{Hc, run_eval_observed, run_wasm_module};
use hirsel_core_driver::{
    CheckRequest, Driver, Meter,
    compute::{ComputeKit, ComputeProfile, link_module},
    native::{Backend, DEFAULT_INSTANCE_LIMIT},
};
use hirsel_core_eval::{self as eval, Outcome as EvalOutcome};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use hirsel_core_ir::{self as ir, FuncId, Identity, Module as IrModule, Param, Scalar, Ty};
use hirsel_core_layout::Layout;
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
pub enum CauseSite {
    None,
    At { item: String, offset: u32 },
    Raw(u64),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cause {
    pub kind: u32,
    pub site: CauseSite,
    pub a: u64,
    pub b: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CauseField {
    Site,
    A,
    #[allow(dead_code)]
    B,
}

#[derive(Clone, Copy, Debug)]
pub struct CauseExemption {
    pub kind: u32,
    pub field: CauseField,
    #[allow(dead_code)]
    pub reason: &'static str,
}

/// Fields an engine cannot produce by design for a specific trap kind.
/// Every non-exempt field of every cause is compared verbatim across all engines.
pub const CAUSE_EXEMPTIONS: &[CauseExemption] = &[CauseExemption {
    kind: 8, // Stack
    field: CauseField::Site,
    reason: "the activation at which Stack is raised is build-defined: Eval, native and compute frames differ in size (WASM32-LLVM-BACKEND-SPEC-V2 build-defined item 5)",
}];

fn field_exempt(kind: u32, field: CauseField) -> bool {
    CAUSE_EXEMPTIONS
        .iter()
        .any(|entry| entry.kind == kind && entry.field == field)
}

pub fn causes_match(lhs: &[Cause], rhs: &[Cause]) -> bool {
    lhs.len() == rhs.len()
        && lhs.iter().zip(rhs).all(|(l, r)| {
            l.kind == r.kind
                && (field_exempt(l.kind, CauseField::Site) || l.site == r.site)
                && (field_exempt(l.kind, CauseField::A) || l.a == r.a)
                && (field_exempt(l.kind, CauseField::B) || l.b == r.b)
        })
}

pub fn outcomes_match(lhs: &Outcome, rhs: &Outcome) -> bool {
    match (lhs, rhs) {
        (Outcome::Failed(a), Outcome::Failed(b)) => causes_match(a, b),
        _ => lhs == rhs,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Returned(Vec<u64>),
    Failed(Vec<Cause>),
    Stopped(String),
}

/// Source-comment expectation (`// expect: run ...`), which names only return
/// words or trap kinds without site/operand detail.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExpectedOutcome {
    Returned(Vec<u64>),
    FailedKinds(Vec<u32>),
}

impl ExpectedOutcome {
    pub fn matches(&self, actual: &Outcome) -> bool {
        match (self, actual) {
            (Self::Returned(want), Outcome::Returned(got)) => want == got,
            (Self::FailedKinds(want), Outcome::Failed(got)) => {
                want.len() == got.len() && want.iter().zip(got).all(|(&w, g)| w == g.kind)
            }
            _ => false,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Self::Returned(words) => format!("Returned({words:?})"),
            Self::FailedKinds(kinds) => {
                let names: Vec<_> = kinds.iter().map(|&k| cause_name(k)).collect();
                format!("Failed([{}])", names.join(", "))
            }
        }
    }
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

pub fn describe_cause(cause: &Cause) -> String {
    let site = match &cause.site {
        CauseSite::None => "0".to_owned(),
        CauseSite::At { item, offset } => format!("{item}+{offset}"),
        CauseSite::Raw(w) => format!("raw:{w}"),
    };
    format!(
        "{}@{site}(a={}, b={})",
        cause_name(cause.kind),
        cause.a,
        cause.b
    )
}

pub fn describe_outcome(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Returned(words) => format!("Returned({words:?})"),
        Outcome::Failed(causes) => {
            let parts: Vec<_> = causes.iter().map(describe_cause).collect();
            format!("Failed([{}])", parts.join(", "))
        }
        Outcome::Stopped(stop) => format!("Stopped({stop})"),
    }
}

#[derive(Clone)]
pub struct CallSpec {
    pub label: String,
    pub func: FuncId,
    pub args: Vec<u64>,
    pub limit: u64,
    /// The Wasm leg's root step bound (`hc_begin`'s steps), `u64::MAX` for
    /// none. The eval and native legs run without one, so a call that sets
    /// it states its own expectation.
    pub steps: u64,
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

fn parse_capacity_head(head: &str) -> Option<(u64, u64)> {
    let inner = head
        .strip_prefix("Capacity(requested: ")?
        .strip_suffix(')')?;
    let (req, avail) = inner.split_once(", available: ")?;
    Some((req.parse().ok()?, avail.parse().ok()?))
}

pub fn eval_outcome(module: &IrModule, call: &CallSpec, report: &eval::Report) -> Outcome {
    let sig = &module.signatures[module.functions[call.func.index()].signature.index()];
    match &report.outcome {
        EvalOutcome::Returned(words) => Outcome::Returned(
            words
                .iter()
                .zip(&sig.results)
                .map(|(&w, &ty)| eval::observed(ty.ty(), w))
                .collect(),
        ),
        EvalOutcome::Failed(causes) => Outcome::Failed(
            causes
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let kind = cause_code(c);
                    let site = match report.sites.get(i).copied().flatten() {
                        Some(anchor) => CauseSite::At {
                            item: module.items[anchor.item.index()].to_string(),
                            offset: anchor.start,
                        },
                        None => CauseSite::None,
                    };
                    let (a, b) = if kind == 6 {
                        report
                            .heads
                            .get(i)
                            .and_then(|h| parse_capacity_head(h))
                            .unwrap_or((0, 0))
                    } else if kind == 7 {
                        let steps = report.heads[i]
                            .strip_prefix("OutOfTime(steps: ")
                            .unwrap()
                            .strip_suffix(')')
                            .unwrap();
                        (steps.parse().unwrap(), 0)
                    } else {
                        (0, 0)
                    };
                    Cause { kind, site, a, b }
                })
                .collect(),
        ),
        EvalOutcome::Stopped(stop) => Outcome::Stopped(stop.to_string()),
    }
}

pub fn run_eval(module: &IrModule, calls: &[CallSpec]) -> Vec<Outcome> {
    calls
        .iter()
        .map(|call| {
            let run = eval::run(module, call.func, &eval_args(module, call), call.limit);
            eval_outcome(module, call, &run)
        })
        .collect()
}

fn ctype(t: Ty) -> &'static str {
    match t {
        Ty::Ptr(_) => "void*",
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
    for t in s
        .results
        .iter()
        .map(|r| r.ty())
        .chain([Ty::Scalar(Scalar::U8)])
    {
        let size = match t {
            Ty::Ptr(_) => 8,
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
    env: &ParityEnv,
    backend: Backend,
) -> Result<Vec<Outcome>, Box<dyn Error>> {
    let (runtime_archive, cc) = (&env.runtime_archive, &env.cc);
    if calls.is_empty() {
        return Ok(Vec::new());
    }
    let layouts = hirsel_core_layout::compute(&module.types)
        .map_err(|e| format!("native layout failed: {e:?}"))?;
    let object = match backend {
        Backend::Cranelift => {
            emit_object_with_layouts(
                module,
                &layouts,
                &CraneliftOptions {
                    target: "x86_64-unknown-linux-gnu",
                    codegen: hirsel_core_ids::CodegenProfile::Dev,
                    debug_lines: false,
                },
                ContentHash([0x90; 32]),
            )
            .map_err(|e| format!("cranelift emit failed: {e:?}"))?
            .bytes
        }
        Backend::Llvm => hirsel_llvm_lazy::core::emit_object_for_target(
            module,
            hirsel_core_layout::Target::X86_64Linux,
            hirsel_llvm_lazy::core::Optimization::Speed,
            false,
            &ir::source::module_sites(module),
        )?,
    };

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
        "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <stdbool.h>\n#include \"hirsel_core_rt.h\"\n\
         extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);\n\
         void hirsel_core_test_drop_trace(uint64_t n) { (void)n; }\n",
    );
    for (i, s) in module.signatures.iter().enumerate() {
        if !s.has_vectors() && !s.results.is_empty() {
            write!(source, "struct r{i} {{ ")?;
            for (j, t) in s.results.iter().enumerate() {
                write!(source, "{} v{j}; ", ctype(t.ty()))?;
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
            let c = p.value().map_or("void*", ctype);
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

    // A run stop ends the process (`run stop: <Name>`, status 102), so each
    // call's record is flushed once written, and a rerun starts at the call
    // after the stopped one: `run <first>`.
    source
        .push_str("int main(int argc, char **argv) {\nint first = argc > 1 ? atoi(argv[1]) : 0;\n");
    for (i, call) in calls.iter().enumerate() {
        let f = &module.functions[call.func.index()];
        let s = &module.signatures[f.signature.index()];
        let (indirect, result_offsets, result_size) = result_layout(s);
        writeln!(
            source,
            "if (first <= {i}) {{ HirselCoreContext *ctx = hirsel_core_test_context_new(UINT64_C({}));",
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
                     const HirselCoreCause *val = hirsel_core_cause_value(c);\n\
                     uint64_t kind = hirsel_core_cause_kind(val);\n\
                     uint64_t site = val->site;\n\
                     uint64_t a = (kind == 6 || kind == 7) ? (uint64_t)(uintptr_t)val->message.data : 0;\n\
                     uint64_t b = (kind == 6) ? val->message.len : 0;\n\
                     fwrite(&kind, 8, 1, stdout);\n\
                     fwrite(&site, 8, 1, stdout);\n\
                     fwrite(&a, 8, 1, stdout);\n\
                     fwrite(&b, 8, 1, stdout);\n\
                 }\n\
             } else {\n",
        );
        writeln!(
            source,
            "uint64_t count = {}; fwrite(&count, 8, 1, stdout);",
            s.results.len()
        )?;
        for (j, t) in s.results.iter().enumerate() {
            let t = t.ty();
            writeln!(source, "uint64_t out{i}_{j} = 0;")?;
            if indirect {
                let sz = match t {
                    Ty::Ptr(_) => 8,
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
                    Ty::Ptr(_) => 64,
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
             fflush(stdout);\n\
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
    let module_sources = ir::source::module_sources(module);
    let site_starts = module_sources
        .site_starts()
        .map_err(|e| format!("native site starts: {e}"))?;
    let resolve_native_site = |word: u64| -> CauseSite {
        if word == 0 {
            return CauseSite::None;
        }
        let Some(row) = site_starts
            .partition_point(|&start| start <= word)
            .checked_sub(1)
        else {
            return CauseSite::Raw(word);
        };
        let offset = word - site_starts[row];
        if offset <= module_sources.files[row].text.len() as u64 {
            CauseSite::At {
                item: module.items[row].to_string(),
                offset: offset as u32,
            }
        } else {
            CauseSite::Raw(word)
        }
    };

    let mut results = Vec::with_capacity(calls.len());
    while results.len() < calls.len() {
        let first = results.len();
        let output = Command::new(&executable)
            .arg(first.to_string())
            .output()
            .map_err(|error| {
                format!(
                    "run native parity executable {}: {error}",
                    executable.display()
                )
            })?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        // FAIL-15/PROG-3: a run stop names itself and ends the process.
        let stop = match output.status.code() {
            Some(0) => None,
            Some(102) => match stderr.strip_prefix("run stop: ") {
                Some(name) => Some(name.trim_end().to_string()),
                None => return Err(format!("native run stopped without a name: {stderr}").into()),
            },
            _ => {
                return Err(
                    format!("native execution failed ({}): {stderr}", output.status).into(),
                );
            }
        };
        let words: Vec<u64> = output
            .stdout
            .chunks_exact(8)
            .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
            .collect();
        let mut cursor = 0usize;
        for call in &calls[first..] {
            // Each call's record is flushed whole: none after it means it stopped.
            let Some(&status) = words.get(cursor) else {
                break;
            };
            let f = &module.functions[call.func.index()];
            let s = &module.signatures[f.signature.index()];
            let count = *words.get(cursor + 1).ok_or("truncated native output")? as usize;
            cursor += 2;
            if status == 0 {
                let payload = words
                    .get(cursor..cursor + count)
                    .ok_or("truncated native payload")?;
                cursor += count;
                let observed = payload
                    .iter()
                    .zip(&s.results)
                    .map(|(&w, &ty)| eval::observed(ty.ty(), w))
                    .collect();
                results.push(Outcome::Returned(observed));
            } else {
                let payload = words
                    .get(cursor..cursor + count * 4)
                    .ok_or("truncated native cause payload")?;
                cursor += count * 4;
                let causes = payload
                    .chunks_exact(4)
                    .map(|chunk| Cause {
                        kind: chunk[0] as u32,
                        site: resolve_native_site(chunk[1]),
                        a: chunk[2],
                        b: chunk[3],
                    })
                    .collect();
                results.push(Outcome::Failed(causes));
            }
        }
        match stop {
            Some(stop) => results.push(Outcome::Stopped(stop)),
            None if results.len() < calls.len() => return Err("truncated native output".into()),
            None => {}
        }
    }
    Ok(results)
}

#[derive(Clone)]
pub struct SourceCall {
    pub label: String,
    pub export: DefPath,
    pub args: Vec<u64>,
    pub limit: u64,
    pub expected: Option<ExpectedOutcome>,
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

    // 1. The closed module compute admission hands the Wasm32 lowering.
    let (_, module) =
        driver.compute_module(request.clone(), package, roots, profile, &mut meter)?;

    // 2. Lower the exact same source request to CoreIR for Eval and Native x86_64.
    let product = driver.check(request, &mut meter)?;
    if let Some(d) = product.diagnostics.first() {
        return Err(product.render_refusal(d)?.into());
    }
    let identities: Vec<_> = roots.iter().cloned().map(Identity::plain).collect();
    let units = product
        .units(
            identities.clone(),
            hirsel_core_driver::InstanceLimit::fixed(DEFAULT_INSTANCE_LIMIT),
        )
        .map_err(|e| e.to_string())?;
    let unit_modules = units.modules()?;
    let (ir_module, _) = hirsel_core_materialize::join(&unit_modules, &identities[0])
        .map_err(|e| format!("join: {e}"))?;

    let func_by_def = plain_functions(&ir_module);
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
                steps: u64::MAX,
            })
        };
        native.push(spec(func_by_def.get(&c.export))?);
        counted.push(spec(in_module.get(&c.export))?);
    }
    if let Some(file) = &env.classify {
        let label = &calls[0].label;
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

    // 3. Execute on all three independent engines.
    let eval_outcomes = run_eval_observed(&ir_module, &native);
    let native_outcomes = run_native(&ir_module, &native, env, Backend::Cranelift)?;
    let wasm_outcomes = run_wasm_module(&module, &identities, &counted, &env.kit, profile)?;
    let mut failures = Vec::new();
    for (((call, spec), eval_out), (native_out, wasm_out)) in calls
        .iter()
        .zip(&native)
        .zip(eval_outcomes)
        .zip(native_outcomes.into_iter().zip(wasm_outcomes))
    {
        let f = &ir_module.functions[spec.func.index()];
        let sig = &ir_module.signatures[f.signature.index()];
        let expected = call.expected.as_ref().map(|expected| match expected {
            ExpectedOutcome::Returned(words) => ExpectedOutcome::Returned(
                words
                    .iter()
                    .zip(&sig.results)
                    .map(|(&word, &ty)| eval::observed(ty.ty(), scalar_word(ty.ty(), word)))
                    .collect(),
            ),
            other => other.clone(),
        });
        let mismatch = !eval_out.matches(&wasm_out)
            || !outcomes_match(&eval_out.outcome, &native_out)
            || expected.as_ref().is_some_and(|x| {
                !x.matches(&eval_out.outcome)
                    || !x.matches(&native_out)
                    || !x.matches(&wasm_out.outcome)
            });
        if mismatch {
            failures.push(CallFailure {
                label: call.label.clone(),
                detail: format!(
                    "eval {}, native {}, wasm32 {}{}",
                    eval_out.describe(),
                    describe_outcome(&native_out),
                    wasm_out.describe(),
                    expected
                        .map(|e| format!(", expected {}", e.describe()))
                        .unwrap_or_default(),
                ),
            });
        }
    }
    if let Some(dir) = &env.emit {
        // The product bytes: the same module untraced (G4).
        let build = hirsel_core_driver::compute::module_build(hirsel_compiler_id::IDENTITY.0);
        let wasm = link_module(&module, &identities, &env.kit, profile, &build)?.wasm;
        let mut hc = Hc::new(&wasm, None, Vec::new())?;
        let mut timed = Vec::new();
        for (call, spec) in calls.iter().zip(&counted) {
            let entry = roots.iter().position(|r| *r == call.export).unwrap() as u32;
            let f = &module.functions[spec.func.index()];
            let results: &[Ty] = &module.signatures[f.signature.index()]
                .results
                .iter()
                .map(|r| r.ty())
                .collect::<Vec<_>>();
            let words = match hc
                .invoke(entry, &call.args, results, call.limit, u64::MAX)?
                .outcome
            {
                Outcome::Returned(words) => words,
                Outcome::Stopped(_) => {
                    hc = Hc::new(&wasm, None, Vec::new())?;
                    continue;
                }
                Outcome::Failed(_) => continue,
            };
            let nanos = time_call(&mut hc, entry, &call.args, results, call.limit)?;
            timed.push(serde_json::json!({
                "label": call.label, "export": entry, "limit": call.limit.to_string(),
                "args": call.args.iter().map(u64::to_string).collect::<Vec<_>>(),
                "word0": words.first().map(u64::to_string), "wasmtime_ns": nanos,
            }));
        }
        emit_module(dir, &calls[0].label, &wasm, timed)?;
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
    hc: &mut Hc,
    entry: u32,
    args: &[u64],
    results: &[Ty],
    limit: u64,
) -> Result<u64, Box<dyn Error>> {
    let started = std::time::Instant::now();
    let mut best = u64::MAX;
    let mut runs = 0;
    while runs < 3 || (started.elapsed().as_millis() < 300 && runs < 1000) {
        let run = std::time::Instant::now();
        let observed = hc.invoke(entry, args, results, limit, u64::MAX)?;
        best = best.min(run.elapsed().as_nanos() as u64);
        if !matches!(observed.outcome, Outcome::Returned(_)) {
            return Err(format!("a timed rerun ended {}", observed.describe()).into());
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
