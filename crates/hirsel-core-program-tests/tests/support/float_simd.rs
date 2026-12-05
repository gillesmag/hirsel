#[path = "../../src/float_simd/replay/corpus.rs"]
mod corpus;
#[path = "float_simd_fp_controls.rs"]
mod fp_controls;
#[path = "float_simd_memory.rs"]
mod memory;
#[path = "../../src/float_simd/replay/transport.rs"]
mod transport;

use corpus::{SHAPES, Shape};
use hirsel_core_ir::FuncId;
use hirsel_core_program_tests::SourceProgram;
use std::collections::BTreeMap;
use std::{fmt::Write as _, process::Output};

const WORDS: &str = include_str!("../../../../core/front/fixtures/float-simd/words.jsonl");

fn transport_wrappers(source: &mut String, shape: Shape) {
    let Shape { width, .. } = shape;
    let words = shape.packet('u');
    writeln!(
        source,
        r#"
fn return_words(words: {words}, tag: u64) -> {words} {{
    if tag == 0 {{ simd.splat(0) }} else {{ words }}
}}
"#
    )
    .unwrap();
    for (name, args) in [
        ("return_packet", "raw"),
        ("transport", "raw, args[1]"),
        ("tail_read", "args[0], args[1]"),
        ("tail_write", "args[0]"),
        ("prefix", "args[0], args[1]"),
    ] {
        writeln!(
            source,
            "fn native_{name}(args: Inline[u64, 24]) -> Inline[u64, 9] {{"
        )
        .unwrap();
        if args.starts_with("raw") {
            let value = if width == 32 {
                "int.truncate(args[0])"
            } else {
                "args[0]"
            };
            writeln!(source, "    let raw: u{width} = {value}").unwrap();
        }
        let mut words = match name {
            "return_packet" => {
                writeln!(
                    source,
                    "    let result = return_words(simd.to_bits({name}({args})), args[0])"
                )
                .unwrap();
                corpus::packet_words(source, shape)
            }
            "prefix" => {
                let value = format!("{name}({args})");
                vec![if width == 32 {
                    format!("int.widen({value})")
                } else {
                    value
                }]
            }
            _ => {
                writeln!(source, "    let result = {name}({args})").unwrap();
                corpus::packet_words(source, shape)
            }
        };
        words.resize(9, "0u64".into());
        writeln!(source, "    [{}]\n}}", words.join(", ")).unwrap();
    }
}

struct Case {
    name: String,
    label: String,
    args: Vec<u64>,
    want: Option<Vec<u64>>,
}

pub(super) use fp_controls::verify as verify_fp_controls;

/// The x86-64 baseline (PROG-6 targets): an image links against the glibc floor
/// sysroot and runs as a v2 CPU on that sysroot's loader and libraries, so the
/// test machine's C runtime never decides which instructions run at startup.
pub(super) mod x86_64_floor {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn input(variable: &str) -> PathBuf {
        let path = PathBuf::from(
            std::env::var_os(variable)
                .unwrap_or_else(|| panic!("{variable} is explicit test data")),
        );
        std::fs::canonicalize(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .unwrap()
    }

    pub(crate) fn sysroot() -> PathBuf {
        input("HIRSEL_X86_64_FLOOR_SYSROOT")
    }

    /// The pinned clang and lld, linking against the floor sysroot.
    pub(crate) fn compiler() -> Command {
        let llvm = input("LLVM_SYS_231_PREFIX");
        let mut command = Command::new(llvm.join("bin/clang"));
        command
            .arg(format!("--ld-path={}", llvm.join("bin/ld.lld").display()))
            .arg(format!("--sysroot={}", sysroot().display()));
        command
    }

    /// Runs `binary` under qemu as a Nehalem (x86-64-v2) CPU. qemu's `-L` maps the
    /// loader into the sysroot, and the library path keeps the loader from taking the
    /// host's libraries through the host's `ld.so.cache`.
    pub(crate) fn run(binary: &Path) -> Command {
        let mut command = Command::new(input("HIRSEL_QEMU_X86_64"));
        command
            .args(["-cpu", "Nehalem", "-L"])
            .arg(sysroot())
            .args(["-E", "LD_LIBRARY_PATH=/lib/x86_64-linux-gnu"])
            .arg(binary);
        command
    }
}

pub(super) fn replay<Mode: Copy + std::fmt::Debug>(
    target: &str,
    mut run: impl FnMut(&SourceProgram, &[FuncId], &str) -> Vec<(Mode, Output)>,
) {
    let values: Vec<_> = WORDS
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut rows = 0;
    for (key, shape) in SHAPES {
        let corpus::Replay { mut source, cases } = corpus::replay(&values, key, shape, true);
        let mut operations = BTreeMap::new();
        let mut cases: Vec<Case> = cases
            .into_iter()
            .map(|(i, name, row)| {
                let op = if name.ends_with("_packet") {
                    "from_int_packet"
                } else {
                    rows += 1;
                    row.op
                };
                *operations.entry(op).or_insert(0) += 1;
                let want = match row.error {
                    Some("NaN") => vec![1; shape.lanes + 1],
                    Some("OutOfRange") => vec![2; shape.lanes + 1],
                    None if row.op == "to_int" => [vec![0], row.want].concat(),
                    None => row.want,
                    Some(error) => panic!("unexpected error in oracle: {error}"),
                };
                Case {
                    label: format!("row {} {name}", i + 1),
                    name,
                    args: row.args.into_iter().flatten().collect(),
                    want: Some(want),
                }
            })
            .collect();
        let word_runs = cases.len();
        source.push_str(&transport::source(shape));
        transport_wrappers(&mut source, shape);
        source.push_str(&memory::source(shape));
        transport::cases(shape, |name, args, want| {
            cases.push(Case {
                name: name.to_owned(),
                label: format!("{name}{args:?}"),
                args: args.to_vec(),
                want: want.map(<[u64]>::to_vec),
            });
        });
        let (program, names) = hirsel_core_program_tests::SourceProgram::lower(&source, None);
        let mut caller = String::from(CALLER);
        caller.push_str(&program.site_bindings());
        caller.push_str(&memory::caller(&program, &names, shape));
        let functions: BTreeMap<_, _> = cases
            .iter()
            .map(|case| {
                let func = &program.functions[names[&format!("native_{}", case.name)].index()];
                (case.name.as_str(), program.identity(func.instance).symbol())
            })
            .collect();
        for symbol in functions.values() {
            writeln!(caller, "extern uint8_t {symbol}(HirselCoreContext *, uint64_t *, const uint64_t *, uint64_t);").unwrap();
        }
        caller.push_str("static const Case cases[] = {\n");
        for case in &cases {
            let symbol = &functions[case.name.as_str()];
            let args = c_words(&case.args);
            writeln!(
                caller,
                "{{{symbol}, {{{args}}}, {}}},",
                u8::from(case.want.is_none())
            )
            .unwrap();
        }
        caller.push_str(
            "};\nint main(void) { check_memory(); return check(cases, sizeof(cases)/sizeof(*cases)); }\n",
        );
        let mut exports: Vec<_> = names
            .iter()
            .filter(|(name, _)| name.starts_with("native_") || name.starts_with("memory_"))
            .map(|(_, &id)| id)
            .collect();
        exports.sort_unstable();
        for (mode, output) in run(&program, &exports, &caller) {
            assert!(
                output.status.success(),
                "{target} {mode:?} {key}: {:?}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            let actual: Vec<_> = output
                .stdout
                .chunks_exact(8)
                .map(|part| u64::from_le_bytes(part.try_into().unwrap()))
                .collect();
            const WORDS_PER_CASE: usize = 13;
            assert_eq!(actual.len(), cases.len() * WORDS_PER_CASE, "{key}");
            let mut steps = 0;
            let mut failures = 0;
            for (case, row) in cases.iter().zip(actual.chunks_exact(WORDS_PER_CASE)) {
                let (got, accounting) = row.split_at(10);
                steps += accounting[0];
                failures += usize::from(accounting[1] != 0);
                assert_eq!(accounting[2], 0, "{key} {} charge balance", case.label);
                if let Some(want) = &case.want {
                    assert_eq!(got[0], 0, "{key} {} status", case.label);
                    assert_eq!(&got[1..1 + want.len()], want, "{key} {}", case.label);
                    assert!(
                        got[1 + want.len()..].iter().all(|&word| word == 0),
                        "{key} {} trailing words",
                        case.label
                    );
                } else {
                    assert_eq!(got[0], 1, "{key} {} status", case.label);
                    assert!(
                        got[1..].iter().all(|&word| word == SENTINEL),
                        "{key} {} destination changed on Bounds",
                        case.label
                    );
                }
            }
            println!("{target} {mode:?} {key}: {steps} steps, {failures} Bounds sites");
            println!(
                "{target} {mode:?} {key}: {word_runs} word runs, {} transport and bounds runs; {operations:?}",
                cases.len() - word_runs
            );
        }
    }
    assert_eq!(rows, values.len(), "each stored oracle row must run");
}

fn c_words(words: &[u64]) -> String {
    words
        .iter()
        .map(|word| format!("UINT64_C({word})"))
        .collect::<Vec<_>>()
        .join(",")
}

const SENTINEL: u64 = 0xa3;
const CALLER: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <assert.h>
#include "hirsel_core_rt.h"
extern HirselCoreContext *hirsel_core_test_context_new(uint64_t);
extern uint64_t hirsel_core_test_available(const HirselCoreContext *);
extern void hirsel_core_test_step_observe(HirselCoreContext *, bool, uint64_t);
extern uint64_t hirsel_core_test_step_report(const HirselCoreContext *, uint64_t *);
void hirsel_core_test_drop_trace(uint64_t n) { (void)n; }
typedef struct {
    uint8_t (*run)(HirselCoreContext *, uint64_t *, const uint64_t *, uint64_t);
    uint64_t args[24];
    uint8_t bounds;
} Case;
static int check(const Case *cases, size_t len) {
    for (size_t i = 0; i < len; i++) {
        const Case *c = cases + i;
        HirselCoreContext *ctx = hirsel_core_test_context_new(4096);
        uint64_t available = hirsel_core_test_available(ctx);
        uint64_t out[13] = {0};
        for (size_t j = 1; j < 10; j++) out[j] = 0xa3;
        hirsel_core_test_step_observe(ctx, false, 0);
        assert(hirsel_core_step_enter(ctx, 4096));
        out[0] = c->run(ctx, out + 1, c->args, 0);
        if (out[0] != c->bounds) {
            fprintf(stderr, "case %zu: status %lu, want %u\n", i, (unsigned long)out[0], c->bounds);
            return 1;
        }
        uint64_t refusal;
        out[10] = hirsel_core_test_step_report(ctx, &refusal);
        assert(!refusal);
        hirsel_core_step_leave(ctx);
        if (c->bounds) {
            HirselCoreCauseCell *cell = hirsel_core_causes_take(ctx);
            assert(cell && !hirsel_core_cause_next(cell));
            const HirselCoreCause *cause = hirsel_core_cause_value(cell);
            assert(hirsel_core_cause_kind(cause) == 1 && cause->site);
            out[11] = cause->site;
            hirsel_core_causes_drop(cell);
        }
        out[12] = available - hirsel_core_test_available(ctx);
        assert(fwrite(out, sizeof(uint64_t), 13, stdout) == 13);
        hirsel_core_context_free(ctx);
    }
    return 0;
}
"#;
