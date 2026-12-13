#![allow(dead_code)]
const NATIVE: hirsel_core_layout::Target = hirsel_core_layout::Target::X86_64Linux;
hirsel_guard::install!();
include!("support/cranelift_source.rs");
include!("support/flow.rs");
include!("support/pqc_private.rs");
#[test]
fn every_front_end_run_case_matches_evaluator() {
    check_front_end_run_cases();
}

#[test]
fn inline_list() {
    let source = include_str!("../../../core/front/cases/body/inline-list.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let runs = front_runs(&program, &names, source);
    assert_eq!(runs.len(), 14);
    execute_reports_checked(
        &program,
        &runs,
        false,
        1_000_000,
        None,
        None,
        NativeCheck::Exact,
    );
}

#[test]
fn lazy_failure_expressions() {
    let source = include_str!("../../../core/front/cases/body/lazy-failure-expressions.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    let runs = front_runs(&program, &names, source);
    assert_eq!(runs.len(), 11);
    execute_reports_checked(
        &program,
        &runs,
        false,
        1_000_000,
        None,
        None,
        NativeCheck::Exact,
    );
}

#[test]
fn guarded_pattern_selection() {
    let dir = hirsel_core_program_tests::repo().join("core/front/cases/patterns");
    check_run_cases(
        [
            "if-let-guard",
            "or-pattern",
            "or-pattern-product",
            "or-pattern-slots",
        ]
        .map(|case| dir.join(format!("{case}.hirsel")))
        .into(),
    );
}

#[test]
fn failure_sites_in_dev_and_speed() {
    check_failure_sites();
}

#[test]
fn float_nan_paths_in_dev_and_speed() {
    check_float_nan_paths();
}

#[test]
fn growth_shadow_copies_back_data_and_capacity() {
    check_growth_shadow_words();
}

#[test]
fn native_flow_pipeline_returns_42_and_refunds_the_owner() {
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(FLOW_SOURCE, None);
    let scratch = NativeArtifacts::new();
    fs::write(
        scratch.path().join("input.o"),
        program.cranelift_object(NATIVE_TARGET, false, false, false),
    )
    .unwrap();
    let mut declarations = String::new();
    let mut cases = String::new();
    for name in FLOW_CASES {
        let symbol = program
            .identity(program.functions[names[name].index()].instance)
            .symbol();
        declarations.push_str(&format!(
            "extern FlowResult {symbol}(HirselCoreContext *, uint64_t);\n"
        ));
        cases.push_str(&format!("    check(ctx, \"{name}\", {symbol});\n"));
    }
    let foreign = program
        .identity(program.functions[names["foreign_push"].index()].instance)
        .symbol();
    let caller = format!(
        r#"
#include <stdint.h>
#include <stdio.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{sites}
extern uint64_t hirsel_core_test_available(const HirselCoreContext *);
extern void hirsel_core_test_flow_run(bool, uint64_t, uint8_t *, void (*)(HirselCoreContext *, uint8_t *));
extern void hirsel_core_test_flow_run_pool(uint64_t, uint64_t, uint8_t *, void (*)(HirselCoreContext *, uint8_t *));
typedef struct {{ uint64_t value; uint8_t status; }} FlowResult;
typedef FlowResult (*Case)(HirselCoreContext *, uint64_t);
{declarations}
extern FlowResult {foreign}(HirselCoreContext *, uint64_t);
static void check(HirselCoreContext *ctx, const char *name, Case run) {{
    uint64_t start=hirsel_core_test_available(ctx);
    FlowResult r=run(ctx,0);
    if (r.status || r.value!=42) fprintf(stderr,"%s: status %d, value %llu\n",name,r.status,(unsigned long long)r.value);
    assert(r.status==0 && r.value==42);
    assert(hirsel_core_test_available(ctx)==start);
}}
static void cases(HirselCoreContext *ctx, uint8_t *state) {{
{cases}
    FlowResult rejected = {foreign}(ctx,0);
    assert(rejected.status==1);
    HirselCoreCauseCell *cause = hirsel_core_causes_take(ctx);
    assert(cause && hirsel_core_cause_kind(hirsel_core_cause_value(cause))==1);
    assert(!hirsel_core_cause_next(cause));
    hirsel_core_causes_drop(cause);
}}
int main(void) {{
    hirsel_core_test_flow_run(false,4000,0,cases);
    hirsel_core_test_flow_run(true,4000,0,cases);
    hirsel_core_test_flow_run_pool(4,4000,0,cases);
    return 0;
}}
"#,
        sites = program.site_bindings()
    );
    let executable = link_program(&scratch, &caller);
    let output = Command::new(executable).output().unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn blocked_channel_is_a_named_run_stop() {
    let source = r#"
fn waiting() -> u64 waits {
    let (tx, rx): (Sender[u64], Receiver[u64]) = channel.new(1)
    result.unwrap(channel.receive(rx))
}

// A virtual Clock's deadline fires only from advance_to; its hand is held but
// never moved, so the run is quiescent: Deadlock (FAIL-15), not a host timer.
fn virtual_sleep() -> u64 waits {
    let (c, h) = provide.clock(0, 0)
    host.sleep_until(c, 1)
    1
}

// A write to a port the writer serves itself waits for a `next` that no task
// can reach: the run is quiescent with the Served end still held (FAIL-15).
fn self_served() -> u64 waits {
    let (o, s) = provide.stdout(bytes 64, None)
    let served = take s
    let _ = stdout.write(o, "x")
    let _ = take served
    1
}
"#;
    let (module, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    for name in ["waiting", "virtual_sleep", "self_served"] {
        assert_eq!(
            eval::run(&module, names[name], &[], 1_000_000).outcome,
            Outcome::Stopped("Deadlock"),
            "{name}"
        );
        execute(&module, &[(names[name], vec![])], false);
    }
}

use hirsel_core_program_tests::wire_socket;
#[test]
fn wire_socket_loopback_carries_addresses_deadlines_and_bytes() {
    let (program, names) =
        hirsel_core_program_tests::SourceProgram::lower(wire_socket::SOURCE, None);
    let scratch = NativeArtifacts::new();
    fs::write(
        scratch.path().join("input.o"),
        program.cranelift_object(NATIVE_TARGET, false, false, false),
    )
    .unwrap();
    let symbol = program
        .identity(program.functions[names["wire"].index()].instance)
        .symbol();
    let source = format!(
        r#"
#include <stdint.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{binding}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r={symbol}(ctx,1,2,0);
    assert(r.status==0 && r.value==42);
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(wire_config(),entry)==0); return 0; }}
"#,
        binding = wire_socket::BINDINGS,
        sites = program.site_bindings()
    );
    let executable = link_program(&scratch, &source);
    let output = Command::new(executable).output().unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn static_bytes_preserve_budget_law() {
    let source = include_str!("../../../core/front/cases/rules/MEM-28-static-bytes.hirsel");
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(source, None);
    execute(
        &program,
        &[
            (names["literal_refusal"], vec![0]),
            (names["literal_refusal"], vec![1]),
            (names["refusal_after_handover"], vec![0]),
            (names["refusal_after_handover"], vec![1]),
            (names["refund_after_handover"], vec![0]),
            (names["refund_after_handover"], vec![1]),
            (names["empty_is_free"], vec![]),
            (names["inline_capacity"], vec![]),
        ],
        false,
    );
    let f = names["static_and_clone"];
    let expected = eval::run(&program, f, &[32], 4096);
    assert_eq!(expected.outcome, eval::Outcome::Returned(vec![1]));
    for optimize in [false, true] {
        execute_reports_checked(
            &program,
            &[(f, vec![0])],
            optimize,
            4096,
            None,
            Some(std::slice::from_ref(&expected)),
            NativeCheck::Source,
        );
    }
}

#[path = "support/shared_cleanup.rs"]
mod shared_cleanup;

#[path = "support/borrowed_byte_arguments.rs"]
mod borrowed_byte_arguments;

#[test]
fn borrowed_byte_arguments_need_no_heap() {
    let (program, runs) = borrowed_byte_arguments::fixture();
    let entity_run = borrowed_byte_arguments::CASES
        .iter()
        .position(|(name, args, ..)| *name == "render_entities" && *args == [4])
        .unwrap();
    check_constant_budget(&program, runs[entity_run].0);
    let reports: Vec<_> = runs
        .iter()
        .map(|(f, args)| eval::run(&program, *f, args, 4096))
        .collect();
    let object = program.cranelift_object(NATIVE_TARGET, true, false, false);
    eprintln!(
        "Cranelift text: {} bytes",
        borrowed_byte_arguments::text_bytes(&object)
    );
    execute_reports(&program, &runs, true, 4096, None, Some(&reports));
    for ((name, args, ..), report) in borrowed_byte_arguments::CASES.iter().zip(&reports) {
        eprintln!(
            "Evaluator and Cranelift {name}{args:?}: {:?}, {} admissions",
            report.outcome, report.admissions
        );
    }
    for ((name, args, value, count), report) in borrowed_byte_arguments::CASES.iter().zip(&reports)
    {
        assert_eq!(
            report.outcome,
            eval::Outcome::Returned(vec![*value]),
            "{name}{args:?}"
        );
        assert_eq!(report.used, 0, "{name}{args:?}");
        assert_eq!(report.admissions, *count, "{name}{args:?}");
    }
}

fn check_constant_budget(program: &c::Module, render: FuncId) {
    let pure = eval::PureModule::new(program);
    let run = |limit| {
        eval::run_pure(
            &pure,
            render,
            &[4],
            eval::PureInput {
                limit,
                ..eval::PureInput::constant(Default::default())
            },
        )
    };
    for (limit, expected, used) in [
        (47, eval::Outcome::Stopped(eval::PureStop::Capacity), 40),
        (48, eval::Outcome::Returned(vec![2944]), 0),
    ] {
        let got = run(limit);
        assert_eq!(got.outcome, expected, "constant limit {limit}");
        assert_eq!(got.used, used, "constant limit {limit}");
    }
}

#[test]
fn wire_net_info_loopback_reports_portable_tcp_metrics() {
    let (program, names) = hirsel_core_program_tests::SourceProgram::lower(
        hirsel_core_program_tests::wire_net_info::SOURCE,
        None,
    );
    let scratch = NativeArtifacts::new();
    fs::write(
        scratch.path().join("input.o"),
        program.cranelift_object(NATIVE_TARGET, false, false, false),
    )
    .unwrap();
    let symbol = program
        .identity(program.functions[names["wire_info"].index()].instance)
        .symbol();
    let source = format!(
        r#"
#include <stdint.h>
#include <assert.h>
#include "hirsel_core_rt.h"
{binding}
{sites}
typedef struct {{ uint64_t value; uint8_t status; }} WireResult;
extern WireResult {symbol}(HirselCoreContext *, uint64_t, uint64_t, uint64_t);
static uint8_t entry(HirselCoreContext *ctx, const HirselCoreProcessConfig *cfg, HirselCoreMainResult *out) {{
    (void)cfg; (void)out;
    WireResult r={symbol}(ctx,1,2,0);
    assert(r.status==0 && r.value==42);
    return 0;
}}
int main(void) {{ assert(hirsel_core_run(wire_config(),entry)==0); return 0; }}
"#,
        binding = wire_socket::BINDINGS,
        sites = program.site_bindings()
    );
    let executable = link_program(&scratch, &source);
    let output = Command::new(executable).output().unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn record_move_update() {
    check_run_cases(vec![
        hirsel_core_program_tests::repo().join("core/front/cases/own/record-move-update.hirsel"),
    ]);
}

include!("support/posted_register_laws.rs");

#[test]
fn posted_register_runtime_laws_cranelift() {
    let (module, names) =
        hirsel_core_program_tests::SourceProgram::lower(POSTED_REGISTER_LAWS_SOURCE, None);
    let runs = front_runs(&module, &names, POSTED_REGISTER_LAWS_SOURCE);
    assert_eq!(runs.len(), 4);
    execute_reports_checked(
        &module,
        &runs,
        false,
        1_000_000,
        None,
        None,
        NativeCheck::Source,
    );
}
