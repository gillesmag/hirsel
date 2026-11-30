trait NativeInput {
    fn module(&self) -> &c::Module;
    fn object(&self, optimize: bool, debug: bool, observing: bool) -> Vec<u8>;
    /// By item, its first site word (`SourceMap::item_sites`).
    fn sites(&self) -> Vec<u64> {
        c::source::module_sites(self.module())
    }
}
impl NativeInput for c::Module {
    fn module(&self) -> &c::Module {
        self
    }
    fn object(&self, optimize: bool, debug: bool, observing: bool) -> Vec<u8> {
        hirsel_cranelift::core::emit_object_for_test_observed(
            self,
            &hirsel_core_layout::compute(&self.types).unwrap(),
            &Options {
                target: NATIVE_TARGET,
                optimize,
                debug_lines: debug,
            },
            hirsel_core_ids::ContentHash([0x90; 32]),
            observing,
        )
        .unwrap()
        .bytes
    }
}
// Execute objects through a separately compiled C caller. This catches both
// scalar semantics and the register packing a same-backend caller could mask.
use hirsel_core_eval::{self as eval, Outcome};
use hirsel_core_ir::{self as c, *};
use hirsel_cranelift::core::*;
use std::{fmt::Write as _, fs, path::PathBuf, process::Command};

#[path = "../../../hirsel-core-rt/testdata/host_memory.rs"]
mod host_memory;
use host_memory::NativeArtifacts;
/// The site word of an evaluator anchor under `sites`, 0 for none.
fn anchor_word(sites: &[u64], anchor: Option<hirsel_core_ir::Anchor>) -> u64 {
    anchor.map_or(0, |a| sites[a.item.index()] + u64::from(a.start))
}

const NATIVE_TARGET: &str = NATIVE.triple();
fn result_layout(s: &c::Signature) -> (bool, Vec<u32>, u32) {
    let mut offset = 0u32;
    let mut align = 1u32;
    let mut offsets = Vec::with_capacity(s.results.len() + 1);
    for t in s.results.iter().copied().chain([Ty::Scalar(Scalar::U8)]) {
        let size = match t {
            Ty::Ptr => 8,
            Ty::Scalar(s) => s.size() as u32,
            Ty::Vector(v) => v.size() as u32,
        };
        align = align.max(size);
        offset = offset.next_multiple_of(size);
        offsets.push(offset);
        offset += size;
    }
    offset = offset.next_multiple_of(align);
    let homogeneous = match NATIVE.c_abi() {
        hirsel_core_layout::CAbi::SysV64 => false,
        hirsel_core_layout::CAbi::Aapcs64 | hirsel_core_layout::CAbi::DarwinPcs => true,
    } && !s.results.is_empty()
        && s.results.len() <= 4
        && s.results[0].is_float()
        && s.results.iter().all(|t| *t == s.results[0]);
    (offset > 16 && !homogeneous, offsets, offset)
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
        Ty::Vector(_) => unreachable!("vector calls use an internal Hirsel signature"),
    }
}
fn declare_functions(source: &mut String, module: &c::Module, sites: &[u64]) {
    for (i, s) in module.signatures.iter().enumerate() {
        if !s.has_vectors() && !s.results.is_empty() {
            write!(source, "struct r{i} {{ ").unwrap();
            for (j, &t) in s.results.iter().enumerate() {
                write!(source, "{} v{j};", ctype(t)).unwrap();
            }
            source.push_str("uint8_t status; };\n");
        }
    }
    for f in &module.functions {
        let s = &module.signatures[f.signature.index()];
        if s.has_vectors() {
            continue;
        }
        // Declare aggregate returns as aggregates even when Cranelift lowers
        // them through a hidden sret pointer.  On AArch64 this makes the C
        // compiler place that hidden pointer in x8, matching the platform ABI;
        // spelling the sret as an ordinary first parameter would put it in x0.
        let result = if s.results.is_empty() {
            "uint8_t".into()
        } else {
            format!("struct r{}", f.signature.0)
        };
        write!(
            source,
            "extern {result} {}(void*",
            module.identity(f.instance).symbol()
        )
        .unwrap();
        if s.dest.is_some() {
            source.push_str(", void*");
        }
        for p in &s.params {
            let c = match p {
                Param::Value(t) => ctype(*t),
                Param::Address { .. } => "void*",
            };
            write!(source, ", {c}").unwrap();
        }
        source.push_str(",uint64_t);\n");
    }
    bind_sites(source, module, sites);
    source.push_str("static void emit_test_site(uint64_t site) { uint64_t present=site!=0; fwrite(&present,8,1,stdout); fwrite(&site,8,1,stdout); }\n");
}

fn bind_sites(source: &mut String, module: &c::Module, sites: &[u64]) {
    for (item, site) in module.items.iter().zip(sites) {
        writeln!(
            source,
            "__asm__(\".globl {0}\\n.hidden {0}\\n.set {0}, {site}\\n\");",
            c::source::site_symbol(item),
        )
        .unwrap();
    }
}

fn execute(input: &impl NativeInput, runs: &[(FuncId, Vec<u64>)], optimize: bool) {
    execute_limit(input, runs, optimize, 1_000_000);
}
fn execute_limit(
    input: &impl NativeInput,
    runs: &[(FuncId, Vec<u64>)],
    optimize: bool,
    limit: u64,
) {
    execute_injected(input, runs, optimize, limit, None);
}
fn execute_injected(
    input: &impl NativeInput,
    runs: &[(FuncId, Vec<u64>)],
    optimize: bool,
    limit: u64,
    injection: Option<(usize, bool)>,
) {
    execute_reports(input, runs, optimize, limit, injection, None);
}
include!("native_report.rs");

fn execute_cases_with_bindings(
    input: &impl NativeInput,
    optimize: bool,
    cases: &[NativeCase<'_>],
    debug_lines: bool,
    bindings: &str,
    check: NativeCheck,
) {
    let module = input.module();
    let layouts = hirsel_core_layout::compute(&module.types).unwrap();
    assert!(!cases.is_empty(), "native fixture must execute cases");
    println!("native cases: {} (optimize={optimize})", cases.len());
    fn has_hostfile(field: &hirsel_core_layout::FieldTy) -> bool {
        use hirsel_core_layout::{FieldTy, Handle};
        match field {
            FieldTy::Handle(Handle::HostFile) => true,
            FieldTy::Array(t, _) | FieldTy::Seq(t) => has_hostfile(t),
            FieldTy::Map(k, v) => has_hostfile(k) || has_hostfile(v),
            _ => false,
        }
    }
    let host_files = module.types.iter().any(|t| {
        t.fields(None)
            .is_some_and(|fields| fields.iter().any(|f| has_hostfile(&f.ty)))
    });
    let scheduled = !host_files
        && module
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .any(|body| {
                body.calls.iter().any(|call| {
                    matches!(
                        call.callee,
                        Callee::Runtime(
                            RtOp::Spawn { .. }
                                | RtOp::Join { .. }
                                | RtOp::Cancel
                                | RtOp::ChannelNew { .. }
                                | RtOp::ChannelSender
                                | RtOp::Send { .. }
                                | RtOp::TrySend { .. }
                                | RtOp::Receive { .. }
                        )
                    )
                })
            });
    let scratch = NativeArtifacts::new();
    let observing = std::env::var_os("HIRSEL_TEST_CHARGE_OBSERVATION").is_some();
    fs::write(
        scratch.path().join("input.o"),
        input.object(optimize, debug_lines, observing),
    )
    .unwrap();
    let mut source = String::from(
        "#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n#include <unistd.h>\n#include <sys/wait.h>\n",
    );
    source.push_str(bindings);
    source.push_str(include_str!(
        "../../../hirsel-core-rt/include/hirsel_core_rt.h"
    ));
    source.push_str("\nextern HirselCoreContext *hirsel_core_test_context_new(uint64_t);\nextern void hirsel_core_test_inject(HirselCoreContext *,size_t,bool);\nextern uint64_t hirsel_core_test_available(const HirselCoreContext *);\nextern uint64_t hirsel_core_test_run_available(const HirselCoreContext *);\nextern size_t hirsel_core_test_attempts(const HirselCoreContext *);\nstatic uint64_t trace[1000000]; static size_t traces;\nvoid hirsel_core_test_drop_trace(uint64_t n) { if(traces >= 1000000) __builtin_abort(); trace[traces++]=n; }\n");
    if observing {
        source.push_str("extern void *hirsel_core_test_observe_begin(const HirselCoreContext *); extern uint64_t hirsel_core_test_observe_end(void *);\n");
    }
    let sites = input.sites();
    declare_functions(&mut source, module, &sites);
    if scheduled {
        source.push_str("extern uint8_t hirsel_core_test_run(HirselCoreContext *,uint8_t (*)(HirselCoreContext*,void*,void*),void*,void*,size_t,size_t);\n");
        let mut wrappers = std::collections::BTreeSet::new();
        for case in cases {
            let f = &case.function;
            if !wrappers.insert(f.0) {
                continue;
            }
            let function = &module.functions[f.index()];
            let signature = &module.signatures[function.signature.index()];
            write!(source, "struct input{} {{", f.0).unwrap();
            if signature.params.is_empty() {
                source.push_str("uint8_t empty;");
            }
            for (i, param) in signature.params.iter().enumerate() {
                let Param::Value(t) = param else {
                    panic!("scalar test input");
                };
                write!(source, "{} a{i};", ctype(*t)).unwrap();
            }
            let result = if signature.results.is_empty() {
                "uint64_t".into()
            } else {
                format!("struct r{}", function.signature.0)
            };
            let returned_place = signature
                .dest
                .map(|ty| {
                    let hirsel_core_layout::Layout::Fixed(layout) = &layouts[ty.index()].layout
                    else {
                        panic!("fixed fixture result");
                    };
                    format!(
                        "_Alignas({}) uint8_t returned_place[{}];",
                        layout.align,
                        layout.size.max(1)
                    )
                })
                .unwrap_or_default();
            write!(source, "}}; static uint8_t run{}(HirselCoreContext *ctx,void *destination,void *input) {{ struct input{} *args=input; {returned_place} *({result}*)destination={} (ctx", f.0, f.0, module.identity(function.instance).symbol()).unwrap();
            if signature.dest.is_some() {
                source.push_str(",returned_place");
            }
            for i in 0..signature.params.len() {
                write!(source, ",args->a{i}").unwrap();
            }
            source.push_str(",0); return 0; }\n");
        }
    }
    let mut process_calls = String::new();
    if host_files {
        source.push_str(r#"
extern void hirsel_core_test_reset_limit(HirselCoreContext *,uint64_t);

static HirselCoreHostOutcome file_legacy_issue(void *state,HirselCoreHostRequest *r) {
 if(r->operation==0) return (HirselCoreHostOutcome){.value=r->handle};
 if(r->operation!=3) __builtin_abort();
 hirsel_core_test_drop_trace(r->handle);
 return (HirselCoreHostOutcome){.error={5,99},.status=1};
}
static HirselCoreStep file_issue(void *state,HirselCoreHostRequest *r,uint64_t token) { (void)token; HirselCoreStep s={0}; s.outcome=file_legacy_issue(state,r); return s; }
static HirselCoreHostOutcome file_deliver(void *s,HirselCoreHostRequest *r,HirselCoreHostOutcome out) { return out; }
static HirselCoreWait file_wait(void *s,HirselCoreHostRequest *r,uint64_t t) { (void)s;(void)r;(void)t; return (HirselCoreWait){0,0}; }
static HirselCoreStep file_resume(void *s,HirselCoreHostRequest *r,uint64_t t) { (void)s;(void)r;(void)t; __builtin_abort(); }
static HirselCoreHostOutcome file_abort(void *s,HirselCoreHostRequest *r,uint64_t t,uint8_t why) { (void)s;(void)r;(void)t;(void)why; __builtin_abort(); }
static HirselCoreStep wrong_provider(void *s,HirselCoreHostRequest *r,uint64_t token) { (void)s;(void)r;(void)token; __builtin_abort(); }
static void diagnostic(void *s,const uint8_t *p,size_t n) { __builtin_abort(); }
"#);
    } else {
        source.push_str("#include <sys/resource.h>\nint main(void) {\n");
    }
    if cases.iter().any(|case| case.report.is_some()) {
        source.push_str(
            "struct rlimit stack = {65536,65536}; if(setrlimit(RLIMIT_STACK,&stack)) return 7;\n",
        );
    }
    let mut expected = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let f = &case.function;
        let args = case.args;
        let limit = case.limit;
        let injection = case.injection;
        let function = &module.functions[f.index()];
        let s = &module.signatures[function.signature.index()];
        let (indirect, result_offsets, result_size) = result_layout(s);
        // Scheduled wrappers already materialize the C aggregate into `value`;
        // only direct calls need the explicit storage buffer below.
        let via_storage = indirect && !scheduled;
        let computed;
        let report = if let Some(report) = case.report {
            report
        } else {
            computed = eval::run_injected(module, *f, args, limit, injection);
            &computed
        };
        match &report.outcome {
            Outcome::Returned(values) => {
                expected.push(0);
                expected.push(values.len() as u64);
                expected.extend(
                    values
                        .iter()
                        .zip(&s.results)
                        .map(|(&word, &ty)| eval::observed(ty, word)),
                );
            }
            Outcome::Failed(causes) => {
                expected.push(1);
                expected.push(causes.len() as u64);
                for (cause_index, cause) in causes.iter().enumerate() {
                    expected.push(match cause.as_str() {
                        "Overflow" => 0,
                        "Bounds" => 1,
                        "Division" => 2,
                        "Unwrap" => 3,
                        "Fail" => 4,
                        "Cancelled" => 5,
                        "Capacity" => 6,
                        _ => panic!("unknown cause {cause}"),
                    });
                    let site = report.sites.get(cause_index).copied().flatten();
                    expected.push(u64::from(site.is_some()));
                    expected.push(anchor_word(&sites, site));
                }
            }
            Outcome::Stopped(name) => {
                expected.extend([2, name.len() as u64]);
                expected.extend(name.bytes().map(u64::from));
            }
        }
        if !matches!(report.outcome, Outcome::Stopped(_)) {
            expected.push(report.used);
        }
        if host_files {
            if matches!(report.outcome, Outcome::Stopped(_)) {
                begin_stop(&mut process_calls);
            }
            writeln!(source, "static uint8_t fixture{i}(HirselCoreContext *ctx,const HirselCoreProcessConfig *cfg,HirselCoreMainResult *out) {{ hirsel_core_test_reset_limit(ctx,UINT64_C({limit}));").unwrap();
            // The scalar sample ABI erases which input word is an opaque handle.
            // Seed the authored input keys through real OPEN/registry operations;
            // the run owns and drains the unused fixture keys after observation.
            let maximum = args.iter().copied().max().unwrap_or(0);
            writeln!(source, "HirselCoreProvider issuing={{0,file_wait,file_issue,file_resume,file_abort,file_deliver}}; for(uint64_t key=1;key<=UINT64_C({maximum});key++) {{ HirselCoreHostRequest request={{.operation=0,.handle=key}}; HirselCoreHostOutcome opened=hirsel_core_host_file_open(ctx,&issuing,&request);if(opened.status || opened.error.tag || opened.value!=key) __builtin_abort(); }} traces=0;").unwrap();
            writeln!(
                process_calls,
                "{{ uint8_t code=hirsel_core_run(&config,fixture{i}); if(code) {{ fprintf(stderr,\"fixture f{} args {:?} limit {limit} injection {injection:?}: process code %u\\n\",code); return 11; }} }}", f.0, args
            )
            .unwrap();
        } else {
            if matches!(report.outcome, Outcome::Stopped(_)) {
                begin_stop(&mut source);
            }
            source.push_str("{\n");
            writeln!(source, "HirselCoreContext *ctx = hirsel_core_test_context_new(UINT64_C({limit})); traces=0;").unwrap();
        }
        if observing {
            source.push_str("void *observation=hirsel_core_test_observe_begin(ctx);\n");
        }
        if let Some((n, later)) = injection {
            writeln!(
                source,
                "hirsel_core_test_inject(ctx,{n},{});",
                u8::from(later)
            )
            .unwrap();
        }
        source.push_str("size_t initial_attempts=hirsel_core_test_attempts(ctx);\n");
        for (j, (p, arg)) in s.params.iter().zip(args).enumerate() {
            let Param::Value(t) = p else {
                panic!("scalar test")
            };
            write!(
                source,
                "uint64_t bits{j} = UINT64_C({arg}); {} a{j}; ",
                ctype(*t)
            )
            .unwrap();
            if t.is_float() {
                writeln!(source, "memcpy(&a{j}, &bits{j}, sizeof(a{j}));").unwrap();
            } else {
                writeln!(source, "a{j} = ({})bits{j};", ctype(*t)).unwrap();
            }
        }
        let result = if s.results.is_empty() {
            "uint64_t status = ".into()
        } else {
            format!("struct r{} value = ", function.signature.0)
        };
        if scheduled {
            let result_type = if s.results.is_empty() {
                "uint64_t".into()
            } else {
                format!("struct r{}", function.signature.0)
            };
            let variable = if s.results.is_empty() {
                "status"
            } else {
                "value"
            };
            writeln!(
                source,
                "{result_type} {variable}; struct input{} args = {{",
                f.0
            )
            .unwrap();
            if args.is_empty() {
                source.push_str("0");
            }
            for j in 0..args.len() {
                write!(source, "{}a{j}", if j == 0 { "" } else { "," }).unwrap();
            }
            writeln!(source, "}}; if(hirsel_core_test_run(ctx,run{},&args,&{variable},sizeof args,sizeof {variable})) return 10;", f.0).unwrap();
        } else {
            if indirect {
                writeln!(
                    source,
                    "_Alignas(8) uint8_t returned_place[{}];",
                    result_size.max(1)
                )
                .unwrap();
            }
            if let Some(ty) = s.dest {
                let hirsel_core_layout::Layout::Fixed(layout) = &layouts[ty.index()].layout else {
                    panic!("fixed fixture result");
                };
                writeln!(
                    source,
                    "_Alignas({}) uint8_t destination_place[{}];",
                    layout.align,
                    layout.size.max(1)
                )
                .unwrap();
            }
            if indirect {
                write!(
                    source,
                    "struct r{} value = {}(ctx",
                    function.signature.0,
                    module.identity(function.instance).symbol()
                )
                .unwrap();
                if s.dest.is_some() {
                    source.push_str(", destination_place");
                }
            } else {
                write!(
                    source,
                    "{result}{}(ctx",
                    module.identity(function.instance).symbol()
                )
                .unwrap();
                if s.dest.is_some() {
                    source.push_str(", destination_place");
                }
            }
            for j in 0..args.len() {
                write!(source, ", a{j}").unwrap();
            }
            source.push_str(",0);\n");
            if indirect {
                source.push_str("memcpy(returned_place, &value, sizeof value);\n");
            }
        }
        if matches!(report.outcome, Outcome::Stopped(_)) {
            if host_files {
                source.push_str("return 111; }\n");
                end_stop(&mut process_calls);
            } else {
                source.push_str("}\n");
                end_stop(&mut source);
            }
            continue;
        }
        if via_storage {
            let status_offset = result_offsets[s.results.len()];
            writeln!(source, "uint64_t status = 0; memcpy(&status, returned_place + {status_offset}, sizeof(uint8_t));").unwrap();
        } else if !s.results.is_empty() {
            source.push_str("uint64_t status = value.status;\n");
        }
        if observing {
            let check = if !scheduled && !host_files && case.report.is_none() {
                format!(
                    "if(peak!=UINT64_C({})) {{ fprintf(stderr,\"peak mismatch: %llu expected {}\\n\",(unsigned long long)peak); return 17; }}",
                    report.peak_reserved, report.peak_reserved
                )
            } else {
                String::new()
            };
            writeln!(
                source,
                "uint64_t peak=hirsel_core_test_observe_end(observation); {check}"
            )
            .unwrap();
        }
        source.push_str("fwrite(&status,8,1,stdout); HirselCoreCauseCell *causes = 0; if (status) { causes = hirsel_core_causes_take(ctx); uint64_t count = 0; for(const HirselCoreCauseCell *c = causes; c; c = hirsel_core_cause_next(c)) count++; fwrite(&count,8,1,stdout); for(const HirselCoreCauseCell *c = causes; c; c = hirsel_core_cause_next(c)) { uint64_t kind = hirsel_core_cause_kind(hirsel_core_cause_value(c)); fwrite(&kind,8,1,stdout); emit_test_site(hirsel_core_cause_value(c)->site); } } else {\n");
        writeln!(
            source,
            "uint64_t count = {}; fwrite(&count,8,1,stdout);",
            s.results.len()
        )
        .unwrap();
        for (j, t) in s.results.iter().enumerate() {
            let expr = format!("value.v{j}");
            if via_storage {
                writeln!(source, "uint64_t out{i}_{j} = 0; memcpy(&out{i}_{j}, returned_place + {}, sizeof({}));", result_offsets[j], ctype(*t)).unwrap();
            } else {
                writeln!(source, "uint64_t out{i}_{j} = 0;").unwrap();
            }
            // Values are raw low bits, even when the language type is signed.
            if t.is_float() && !via_storage {
                writeln!(source, "memcpy(&out{i}_{j}, &{expr}, sizeof({expr}));").unwrap();
                let (exponent, fraction, canonical) = if *t == Ty::Scalar(Scalar::F32) {
                    (0x7f800000u64, 0x007fffffu64, 0x7fc00000u64)
                } else {
                    (0x7ff0000000000000, 0x000fffffffffffff, 0x7ff8000000000000)
                };
                writeln!(source, "if ((out{i}_{j} & UINT64_C({exponent})) == UINT64_C({exponent}) && (out{i}_{j} & UINT64_C({fraction}))) out{i}_{j} = UINT64_C({canonical});").unwrap();
            } else if !via_storage {
                writeln!(
                    source,
                    "out{i}_{j} = (uint64_t)({expr}) & UINT64_C({});",
                    match match t {
                        Ty::Ptr => 64,
                        Ty::Scalar(s) => s.size() as u32 * 8,
                        Ty::Vector(_) => unreachable!("native test entry results are scalars"),
                    } {
                        64 => u64::MAX,
                        n => (1u64 << n) - 1,
                    }
                )
                .unwrap();
            }
            writeln!(source, "fwrite(&out{i}_{j}, 8, 1, stdout);").unwrap();
        }
        source.push_str("}\n");
        expected.push(report.trace.len() as u64);
        expected.extend(&report.trace);
        expected.push(report.admissions as u64);
        writeln!(source,"uint64_t available=hirsel_core_test_run_available(ctx); uint64_t used = available > UINT64_C({limit}) ? 0 : UINT64_C({limit}) - available; fwrite(&used,8,1,stdout); uint64_t nt=traces; fwrite(&nt,8,1,stdout); fwrite(trace,8,traces,stdout); uint64_t na=hirsel_core_test_attempts(ctx) - initial_attempts; fwrite(&na,8,1,stdout); hirsel_core_causes_drop(causes); uint64_t after_drop=hirsel_core_test_available(ctx); if(status && after_drop != UINT64_C({limit})) return 9; hirsel_core_context_free(ctx);").unwrap();
        if host_files {
            // Context/run ownership belongs to hirsel_core_run in this path.
            let end = source.rfind("hirsel_core_context_free(ctx);").unwrap();
            source.replace_range(end..end + "hirsel_core_context_free(ctx);".len(), "");
            source.push_str("return 0; }\n");
        } else {
            source.push_str("}\n");
        }
    }
    if host_files {
        source.push_str("int main(void) { HirselCoreProvider other={0,file_wait,wrong_provider,file_resume,file_abort,file_deliver}; HirselCoreProcessConfig config={.root_limit=1000000,.provider=&other,.diagnostic=diagnostic};\n");
        source.push_str(&process_calls);
    }
    source.push_str("return 0; }\n");
    let actual = link_run_checked(&scratch, &source, matches!(check, NativeCheck::Memcheck));
    // Decode each report independently so a red row cannot hide later rows in
    // this executable. The count words include either results or causes, then
    // retained charge, the drop trace, and admission attempts.
    let (mut actual, mut expected) = (actual.as_slice(), expected.as_slice());
    let mut failures = Vec::new();
    for case in cases {
        let function = &case.function;
        let args = case.args;
        let got = take_report(&mut actual);
        let want = take_report(&mut expected).expect("the authored report is complete");
        if !reports_agree(check, got, want) {
            let name = &module.instances[module.functions[function.index()].instance.index()];
            failures.push(format!(
                "case {}({args:?}) limit {} injection {:?}: expected {want:?}, got {got:?}",
                name.definition, case.limit, case.injection
            ));
        }
    }
    assert!(
        actual.is_empty() && expected.is_empty(),
        "trailing report words: {actual:?} / {expected:?}"
    );
    assert!(
        failures.is_empty(),
        "optimize={optimize}\n{}\nCoreIR:\n{}",
        failures.join("\n"),
        text::print(module)
    );
}

fn begin_stop(source: &mut String) {
    source.push_str("{ int stop_pipe[2]; if(pipe(stop_pipe)) __builtin_abort(); fflush(stdout); pid_t child=fork(); if(child<0) __builtin_abort(); if(!child) { close(stop_pipe[0]); if(dup2(stop_pipe[1],2)<0) _exit(111); close(stop_pipe[1]);\n");
}
fn end_stop(source: &mut String) {
    source.push_str("_exit(111); } close(stop_pipe[1]); char message[256]; size_t length=0; ssize_t n; while((n=read(stop_pipe[0],message+length,sizeof(message)-length))>0) length+=(size_t)n; close(stop_pipe[0]); int status; if(waitpid(child,&status,0)!=child || !WIFEXITED(status) || WEXITSTATUS(status)!=102 || length<11 || memcmp(message,\"run stop: \",10) || message[length-1]!='\\n') __builtin_abort(); uint64_t tag=2,count=length-11; fwrite(&tag,8,1,stdout); fwrite(&count,8,1,stdout); for(size_t j=10;j+1<length;j++){ uint64_t b=(unsigned char)message[j]; fwrite(&b,8,1,stdout); } }\n");
}

fn link_program(scratch: &NativeArtifacts, source: &str) -> PathBuf {
    link_program_checked(scratch, source, false)
}
fn link_program_checked(scratch: &NativeArtifacts, source: &str, memcheck: bool) -> PathBuf {
    use cranelift_object::object::Object as _;
    fs::write(scratch.path().join("caller.c"), source).unwrap();
    let archive = PathBuf::from(
        std::env::var_os("HIRSEL_CORE_RT_ARCHIVE")
            .expect("the core runtime archive is explicit test data"),
    );
    let archive = if archive.is_absolute() {
        archive
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(archive)
    };
    let archive = fs::canonicalize(archive).expect("the declared core runtime archive exists");
    // Materialize the declared header data beside the embedded root header so
    // nested includes work in both the worker sandbox and the host checkout.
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
        fs::write(scratch.path().join(name), text).unwrap();
    }
    let mut compiler = Command::new(c_compiler());
    if memcheck && MEMCHECK_SUPPORTED {
        // The declared Memcheck tree carries its matching loader symbols.
        let runtime = PathBuf::from(
            std::env::var_os("HIRSEL_VALGRIND_RUNTIME").expect("declared Memcheck runtime"),
        );
        compiler
            .args(["-Xlinker", "--dynamic-linker", "-Xlinker"])
            .arg(runtime.join("ld-linux-x86-64.so.2"))
            .args(["-Xlinker", "-rpath", "-Xlinker"])
            .arg(&runtime);
    }
    let libraries: &[&str] = match NATIVE.object_format() {
        hirsel_core_layout::ObjectFormat::Elf => &["-lm", "-ldl", "-lpthread", "-lrt", "-lutil"],
        hirsel_core_layout::ObjectFormat::MachO => {
            &["-framework", "Security", "-framework", "CoreFoundation"]
        }
    };
    let link = compiler
        .current_dir(scratch.path())
        .args(["-fPIC", "caller.c", "input.o", "-I"])
        .arg(scratch.path())
        .arg(archive)
        .args(libraries)
        .args(["-pie", "-o", "run"])
        .args(
            c_boundary_poison::wraps(source)
                .iter()
                .map(|symbol| format!("-Wl,--wrap={symbol}")),
        )
        .output()
        .unwrap();
    assert!(
        link.status.success(),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let run = scratch.path().join("run");
    let image = fs::read(&run).unwrap();
    let image = cranelift_object::object::File::parse(&*image).unwrap();
    assert!(
        match image.flags() {
            cranelift_object::object::FileFlags::MachO { flags } =>
                flags & cranelift_object::object::macho::MH_PIE
                    == cranelift_object::object::macho::MH_PIE,
            _ => image.kind() == cranelift_object::object::ObjectKind::Dynamic,
        },
        "site oracle must execute PIE"
    );
    run
}

fn link_run(scratch: &NativeArtifacts, source: &str) -> Vec<u64> {
    link_run_checked(scratch, source, false)
}
fn link_run_checked(scratch: &NativeArtifacts, source: &str, memcheck: bool) -> Vec<u64> {
    let binary = link_program_checked(scratch, source, memcheck);
    let run = native_command(&binary, memcheck).output().unwrap();
    assert!(
        run.status.success()
            && !String::from_utf8_lossy(&run.stderr).contains("checked allocator: leaked "),
        "native execution: {:?}\n{}",
        run.status,
        String::from_utf8_lossy(&run.stderr)
    );
    let actual: Vec<_> = run
        .stdout
        .chunks_exact(8)
        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    actual
}
fn native_command(binary: &std::path::Path, memcheck: bool) -> Command {
    if memcheck && MEMCHECK_SUPPORTED {
        let mut command =
            Command::new(std::env::var_os("HIRSEL_VALGRIND").expect("declared Memcheck tool"));
        command
            .args([
                "--tool=memcheck",
                "--quiet",
                "--exit-on-first-error=yes",
                "--error-exitcode=99",
            ])
            .arg(binary);
        command
    } else if RUNS_MACHO {
        Command::new(binary)
    } else {
        // Native fixtures must turn a stuck runtime/child into an ordinary
        // red test.  Without a bound, Buck retries a signal-terminated test
        // indefinitely.
        let mut command = Command::new("sh");
        command.args([
            "-c",
            "timeout 30s \"$@\"; rc=$?; if [ $rc -gt 128 ]; then exit 1; else exit $rc; fi",
            "hirsel-native-timeout",
        ]);
        if EMULATED {
            command
                .arg(
                    std::env::var_os("HIRSEL_QEMU_AARCH64")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            input_path("HIRSEL_TOOLCHAIN_QEMU").join("qemu-aarch64")
                        }),
                )
                .arg("-L")
                .arg(
                    std::env::var_os("HIRSEL_AARCH64_SYSROOT")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| {
                            input_path("HIRSEL_TOOLCHAIN_ARM").join("aarch64-none-linux-gnu/libc")
                        }),
                )
                .arg(binary);
        } else {
            command.arg(binary);
        }
        command
    }
}

#[allow(dead_code)] // Only the backends' own suites run the law; every includer links its wraps.
#[path = "../../../hirsel-core-rt/testdata/c_boundary_poison.rs"]
mod c_boundary_poison;

fn sample_runs(m: &c::Module, text: &str) -> Vec<(FuncId, Vec<u64>)> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim().strip_prefix("; run: f")?;
            let (id, rest) = line.split_once('(').unwrap();
            let f = FuncId(id.parse().unwrap());
            let args = rest.split_once(')').unwrap().0;
            let s = &m.signatures[m.functions[f.index()].signature.index()];
            let args = if args.trim().is_empty() {
                vec![]
            } else {
                s.params
                    .iter()
                    .zip(args.split(','))
                    .map(|(p, a)| {
                        let Param::Value(t) = p else { panic!() };
                        eval::scalar(*t, a.trim())
                    })
                    .collect()
            };
            Some((f, args))
        })
        .collect()
}

/// Run each hand-derived sample row, its explicit limits, and both refusal
/// injection modes at every admission, using the same oracle on either ISA.
fn check_sample_with_refusals(source: &str, optimize: bool) {
    let module = text::parse(source).unwrap();
    let mut runs: Vec<_> = sample_runs(&module, source)
        .into_iter()
        .map(|run| (run, 1_000_000))
        .collect();
    let mut refusals = Vec::new();
    for line in source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("; run limit "))
    {
        let (header, call) = line.split_once(": ").unwrap();
        let mut words = header.split_whitespace();
        let limit: u64 = words.next().unwrap().parse().unwrap();
        if words.next() == Some("refuse") {
            let n = words.next().unwrap();
            let later = n.ends_with('+');
            let n = n.trim_end_matches('+').parse().unwrap();
            let run = sample_runs(&module, &format!("; run: {call}"))
                .into_iter()
                .next()
                .unwrap();
            refusals.push((run, limit, (n, later)));
        } else {
            runs.extend(
                sample_runs(&module, &format!("; run: {call}"))
                    .into_iter()
                    .map(|run| (run, limit)),
            );
        }
    }
    let mut native = Vec::new();
    for (run, limit) in &runs {
        native.push(NativeCase {
            function: run.0,
            args: &run.1,
            limit: *limit,
            injection: None,
            report: None,
        });
        let baseline = eval::run(&module, run.0, &run.1, *limit);
        for n in 1..=baseline.admissions {
            for later in [false, true] {
                native.push(NativeCase {
                    function: run.0,
                    args: &run.1,
                    limit: *limit,
                    injection: Some((n, later)),
                    report: None,
                });
            }
        }
    }
    for (run, limit, injection) in &refusals {
        native.push(NativeCase {
            function: run.0,
            args: &run.1,
            limit: *limit,
            injection: Some(*injection),
            report: None,
        });
    }
    execute_cases(&module, optimize, &native);
}

fn input_path(variable: &str) -> PathBuf {
    let path = PathBuf::from(
        std::env::var_os(variable).unwrap_or_else(|| panic!("{variable} is explicit test data")),
    );
    let path = if path.is_absolute() {
        path
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path)
    };
    fs::canonicalize(path).unwrap()
}
include!("native_host.rs");

fn check_c_struct_calls() {
    let source = r#"core v1
sig g0 = (u64) -> (u64, u64, u64)
sig g1 = (u64) -> (u32, f32)
sig g2 = (u32, f32) -> (u32, f32)
sig g3 = (f32, f32) -> (f32, f32)
inst n0 = test@0/abi/loop [] []
inst n1 = test@0/abi/call [] []
inst n2 = test@0/abi/pair [] []
inst n3 = test@0/abi/floats [] []
fn f0 = n0 g0 {
  slot s0 = u64
  addr a0 = s0 : u64
b0(v0: u64):
  live s0
  address a0
  v1: u64 = const 0
  v2: u64 = const 1
  store a0, v1
  jump b1(v1)
b1(v3: u64):
  v4: bool = lt v3, v0
  branch v4, b2, b3
b2:
  v5: u64 = read a0
  v6: u64 = wrapping_add v5, v3
  store a0, v6
  v7: u64 = wrapping_add v3, v2
  jump b1(v7)
b3:
  v8: u64 = read a0
  dead s0
  return v0, v8, v3
}
fn f1 = n1 g1 {
b0(v0: u64):
  v1: u64, v2: u64, v3: u64 = call f0 g0 (v0)
  v4: u32 = truncate v2
  v5: f32 = int_to_float v3
  v6: ptr = fnref f2
  v7: u32, v8: f32 = call v6 g2 (v4, v5)
  return v7, v8
}
fn f2 = n2 g2 {
b0(v0: u32, v1: f32):
  return v0, v1
}
fn f3 = n3 g3 {
b0(v0: f32, v1: f32):
  return v1, v0
}
"#;
    let m = text::parse(source).unwrap();
    wf::module(&m).unwrap();
    let runs = vec![
        (FuncId(0), vec![0]),
        (FuncId(0), vec![100]),
        (FuncId(1), vec![100]),
        (
            FuncId(3),
            vec![1f32.to_bits() as u64, (-2f32).to_bits() as u64],
        ),
    ];
    execute(&m, &runs, false);
    execute(&m, &runs, true);
}

fn check_relative_debug_rows() {
    use cranelift_object::object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    let mut module = text::parse(
        r#"core v1
item i0 = test@0/sites/rows
item i1 = test@0/sites/second
sig g0 = (u64) -> (u64)
inst n0 = test@0/sites/rows [] []
inst n1 = test@0/sites/second [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 1
  v2: u64 = add v0, v1
  v3: u64 = add v2, v1
  return v3
}
fn f1 = n1 g0 {
b0(v0: u64):
  v1: u64 = const 2
  v2: u64 = add v0, v1
  return v2
}
"#,
    )
    .unwrap();
    let body = module.functions[0].body.as_mut().unwrap();
    body.inst_anchors = [1, 7, 27]
        .map(|start| {
            Some(Anchor {
                item: ItemId(0),
                start,
                end: start + 1,
            })
        })
        .to_vec();
    body.blocks[0].anchor = Some(Anchor {
        item: ItemId(0),
        start: 39,
        end: 40,
    });
    module.functions[1].body.as_mut().unwrap().inst_anchors = vec![
        None,
        Some(Anchor {
            item: ItemId(1),
            start: 42,
            end: 43,
        }),
    ];
    for optimize in [false, true] {
        // Two same-kind cold edges must retain their distinct raising anchors.
        execute(
            &module,
            &[
                (FuncId(0), vec![u64::MAX]),
                (FuncId(0), vec![u64::MAX - 1]),
                (FuncId(1), vec![u64::MAX]),
                (FuncId(1), vec![5]),
            ],
            optimize,
        );
        let runs = [
            (FuncId(0), vec![u64::MAX]),
            (FuncId(0), vec![u64::MAX - 1]),
            (FuncId(1), vec![u64::MAX]),
            (FuncId(1), vec![5]),
        ];
        let cases: Vec<_> = runs
            .iter()
            .map(|(function, args)| NativeCase {
                function: *function,
                args,
                limit: 1_000_000,
                injection: None,
                report: None,
            })
            .collect();
        execute_cases_with_rows(&module, optimize, &cases, true);
        let object = emit_object(
            &module,
            &Options {
                target: NATIVE_TARGET,
                optimize,
                debug_lines: true,
            },
            hirsel_core_ids::ContentHash([0x90; 32]),
        )
        .unwrap();
        let file = cranelift_object::object::File::parse(&*object.bytes).unwrap();
        let mut addends = Vec::new();
        for section in file.sections() {
            for (_, relocation) in section.relocations() {
                if let cranelift_object::object::RelocationTarget::Symbol(target) =
                    relocation.target()
                    && file
                        .symbol_by_index(target)
                        .unwrap()
                        .name()
                        .unwrap()
                        .starts_with("hirsel_core_site_")
                {
                    assert_eq!(
                        relocation.kind(),
                        cranelift_object::object::RelocationKind::Absolute
                    );
                    assert_eq!(relocation.size(), 64);
                    addends.push(relocation.addend());
                }
            }
        }
        addends.sort_unstable();
        assert_eq!(addends, [7, 27, 42]);
        let without_rows = emit_object(
            &module,
            &Options {
                target: NATIVE_TARGET,
                optimize,
                debug_lines: false,
            },
            hirsel_core_ids::ContentHash([0x90; 32]),
        )
        .unwrap();
        let plain = cranelift_object::object::File::parse(&*without_rows.bytes).unwrap();
        assert!(plain.section_by_name(".debug_line").is_none());
        assert!(plain.section_by_name(".debug_info").is_none());
        // Row collection is a side product; the same code still reports sites.
        for section in file
            .sections()
            .filter(|s| s.kind() == cranelift_object::object::SectionKind::Text)
        {
            assert_eq!(
                section.data().unwrap(),
                plain
                    .section_by_name(section.name().unwrap())
                    .unwrap()
                    .data()
                    .unwrap()
            );
        }
        assert!(file.section_by_name(".debug_line").is_none());
        assert!(file.section_by_name(".debug_info").is_none());
        assert!(without_rows.debug.is_none());
        assert!(
            !plain
                .symbols()
                .any(|s| s.name().is_ok_and(|n| n.starts_with("__hirsel_debug_")))
        );
        let debug = object.debug.as_ref().unwrap();
        assert_eq!(debug.items, module.items);
        assert_eq!(debug.sequences.len(), 2);
        assert_eq!(debug.scopes.len(), 2);
        for (index, section) in debug.sections.iter().enumerate() {
            assert_eq!(
                section.symbol,
                c::source::debug_symbol(hirsel_core_ids::ContentHash([0x90; 32]), index as u32)
            );
            let alias = file.symbol_by_name(&section.symbol).unwrap();
            assert_eq!(alias.address(), 0);
            assert!(alias.is_global());
            let cranelift_object::object::SymbolFlags::Elf { st_info, st_other } = alias.flags()
            else {
                panic!("ELF alias")
            };
            assert_eq!(st_info.0 >> 4, cranelift_object::object::elf::STB_GLOBAL.0);
            assert_eq!(st_other.0 & 3, cranelift_object::object::elf::STV_HIDDEN.0);
            assert_eq!(
                file.section_by_index(alias.section_index().unwrap())
                    .unwrap()
                    .size(),
                section.size
            );
        }
        for (index, sequence) in debug.sequences.iter().enumerate() {
            let name = module
                .identity(hirsel_core_ir::InstanceId(index as u32))
                .symbol();
            let function = file.symbol_by_name(&name).unwrap();
            assert_eq!(sequence.range.begin, function.address());
            assert_eq!(sequence.range.end - sequence.range.begin, function.size());
            assert!(sequence.rows.windows(2).all(|r| r[0].offset < r[1].offset));
            assert!(
                sequence
                    .rows
                    .iter()
                    .all(|r| r.offset >= sequence.range.begin && r.offset < sequence.range.end)
            );
            assert!(
                sequence.rows.iter().any(|r| r.source.is_none()),
                "generated ranges use line zero"
            );
            let scope = &debug.scopes[index];
            assert_eq!(scope.ranges, [sequence.range]);
            assert_eq!(scope.name, module.instances[index].definition.to_string());
            assert_eq!(scope.kind, c::source::ScopeKind::Function { linkage: name });
            assert_eq!(scope.parent, None);
            assert_eq!(scope.origin, None);
            assert_eq!(scope.call, None);
            assert_eq!(
                scope.declaration,
                Some(c::source::NativeLocation {
                    item: index as u32,
                    start: 0
                })
            );
        }
        assert!(
            debug.sequences[1].range.begin > 0,
            "second function rows must include its section offset"
        );
        for (item, start) in [(0, 7), (0, 27), (1, 42)] {
            assert!(
                debug
                    .sequences
                    .iter()
                    .flat_map(|s| &s.rows)
                    .any(|r| r.source == Some(c::source::NativeLocation { item, start })),
                "{debug:?}"
            );
        }
        let repeated = emit_object(
            &module,
            &Options {
                target: NATIVE_TARGET,
                optimize,
                debug_lines: true,
            },
            hirsel_core_ids::ContentHash([0x90; 32]),
        )
        .unwrap();
        assert_eq!(
            object, repeated,
            "same unit produces the same code and side product"
        );
        let other_key = hirsel_core_ids::ContentHash([0x91; 32]);
        let other = emit_object(
            &module,
            &Options {
                target: NATIVE_TARGET,
                optimize,
                debug_lines: true,
            },
            other_key,
        )
        .unwrap();
        let other_file = cranelift_object::object::File::parse(&*other.bytes).unwrap();
        let mut expected = debug.clone();
        for (index, section) in expected.sections.iter_mut().enumerate() {
            section.symbol = c::source::debug_symbol(other_key, index as u32);
        }
        assert_eq!(
            other.debug.as_ref(),
            Some(&expected),
            "only aliases depend on supplied unit identity"
        );
        for section in file
            .sections()
            .filter(|s| s.kind() == cranelift_object::object::SectionKind::Text)
        {
            assert_eq!(
                section.data().unwrap(),
                other_file
                    .section_by_name(section.name().unwrap())
                    .unwrap()
                    .data()
                    .unwrap()
            );
        }
    }
}

include!("copy.rs");

include!("native_failure_inheritance.rs");
