//! A constant's budget (MEM-34) on the pure core.
use super::*;

/// Bug: a constant's run is charged otherwise than MEM-34 says, or a root
/// refusal reaches the run as a failure it can catch: the entry takes no step, a
/// step or a `bound steps` reservation past the root bound, or an admission the
/// root limit refuses, fails instead of stopping the run, or a bound the run made
/// itself stops it. Or the engines disagree on where it stopped. `run constant
/// [steps N] [limit N] [activations N]` lines are derived by hand beside their source; every
/// engine, with the test-mode checks off and on, must give each one.
pub(super) fn run(
    at: &str,
    m: &Module,
    f: FuncId,
    args: &[u64],
    head: &str,
    expected: &str,
    checks: &[&str],
) {
    let mut input = eval::PureInput::constant();
    let mut words = head.split_whitespace();
    while let Some(word) = words.next() {
        let n: u64 = words.next().unwrap().parse().unwrap();
        match word {
            "steps" => input.steps = Some(n),
            "limit" => input.limit = n,
            "activations" => input.activations = n as usize,
            other => panic!("{at}: `{other}` in a constant run"),
        }
    }
    let sig = &m.signatures[m.functions[f.index()].signature.index()];
    let want = match expected.trim().strip_prefix("stopped") {
        Some(kind) => eval::Outcome::Stopped(match kind.trim() {
            "Capacity" => eval::PureStop::Capacity,
            "OutOfTime" => eval::PureStop::OutOfTime,
            "Activations" => eval::PureStop::Activations,
            other => panic!("unknown constant refusal {other}"),
        }),
        None => outcome(&sig.results, expected, pure_stop),
    };
    let calls = checks.iter().find_map(|c| c.trim().strip_prefix("calls"));
    let prepared = eval::PureModule::new(m);
    for engine in [eval::Engine::Tree, eval::Engine::Flat] {
        for checks in [false, true] {
            let got = eval::run_pure(
                &prepared,
                f,
                args,
                eval::PureInput {
                    checks,
                    engine,
                    ..input
                },
            );
            let what = format!("{at}: {engine:?} (checks {checks})");
            assert_eq!(got.outcome, want, "{what}");
            if let Some(calls) = calls {
                let calls: Vec<FuncId> = calls
                    .split(',')
                    .map(|c| FuncId(c.trim().trim_start_matches('f').parse().unwrap()))
                    .collect();
                assert_eq!(got.calls, calls, "{what}: calls");
            }
        }
    }
}

/// A closed-list mark stops a pure run but lets a world run proceed.
#[test]
fn only_a_pure_run_stops_at_a_closed_function() {
    let m = load(
        "closed",
        "core v1\nsig g0 = () -> (u64)\nsig g1 = () -> ()\ninst n0 = app@1/main/fresh [] []\nfn f0 = n0 g0 {\nb0:\n  call rt.closed_11 g1 ()\n  v0: u64 = const 1\n  return v0\n}\n",
    );
    let prepared = eval::PureModule::new(&m);
    for engine in [eval::Engine::Tree, eval::Engine::Flat] {
        let input = eval::PureInput {
            engine,
            ..eval::PureInput::constant()
        };
        let fresh = eval::run_pure(&prepared, FuncId(0), &[], input);
        assert_eq!(
            fresh.outcome,
            eval::Outcome::Stopped(eval::PureStop::Closed),
            "{engine:?}"
        );
        assert_eq!(fresh.reached, Some("unique.new"), "{engine:?}");
        assert_eq!(fresh.calls, [FuncId(0)], "{engine:?}");
    }
    let world = eval::run_args(&m, FuncId(0), &[], u64::MAX, &[]);
    assert_eq!(world.outcome, eval::Outcome::Returned(vec![1]));
}

mod limits;

/// HCFG-VALIDATE-1 admits a descriptor read in an embedded run, and LANG-20
/// refuses it in a constant. A bodiless callable has no adapter on either route.
#[test]
fn revision_reads_and_bodiless_calls_obey_pure_admission() {
    use eval::pure::{Embed, Pure, run_embedded};
    use eval::{Limit, Machine, PureOperation, PureScope, PureWorkspace};
    use hirsel_core_ids::{ContentHash, DefPath};

    struct Scope;
    impl PureScope for Scope {
        fn admit(&self, _: PureOperation) -> Result<(), eval::EnclosingRefusal> {
            Ok(())
        }
        fn reserve(&self, _: PureWorkspace) -> Result<(), eval::WorkspaceCapacity> {
            Ok(())
        }
        fn release(&self, _: PureWorkspace) {}
    }
    struct NoArguments(Limit);
    impl<'m> Embed<'m> for NoArguments {
        fn root(&self) -> Limit {
            self.0.clone()
        }
        fn install(&mut self, _: &mut Machine<'m, Pure<'m>>) -> Vec<u64> {
            Vec::new()
        }
        fn finish(&mut self, _: &Machine<'m, Pure<'m>>, _: Option<u64>) {}
    }

    let widen = Identity::plain(DefPath::core("float.widen"));
    let address = builtin_address(&widen).unwrap();
    let expected = ContentHash::of_parts("hirsel.code-revision.v2", [&address.0[..]]);
    let mut module = load(
        "embedded revision read",
        &format!(
            r#"core v1
type t0 = own "Bytes" {{ data: seq u8 }}
static d0 = align 1 hex 776964656e
static d1 = align 1 hex {expected}
sig g0 = () -> (i8)
sig g1 = (ptr(pack g3), ptr(place t0)) -> (u8)
sig g2 = (ptr(storage seq u8), u64, ptr(storage seq u8), u64) -> (i8)
sig g3 = (f32) -> (f64)
sig g4 = () -> ()
sig g5 = (ptr(descriptor g3)) -> (ptr(pack g3))
inst n0 = app@1/main/read [] []
inst n1 = core@1/float/widen [] []
inst n2 = app@1/main/indirect [] []
inst n3 = core@1/code/revision [] []
fn f0 = n0 g0 {{
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s0 field 0 seq data : ptr(storage seq u8)
  addr a2 = s0 field 0 seq len : u64
  addr a3 = s1 : t0
  addr a4 = s1 field 0 seq data : ptr(storage seq u8)
b0:
  live s0
  live s1
  address a0
  v0: ptr(descriptor g3) = descriptor f1, d0
  v1: ptr(pack g3) = call rt.code_bind g5 (v0)
  v2: ptr(place t0) = pointer a0
  v3: u8 = call rt.code_revision g1 (v1, v2)
  v4: u8 = const 0
  v5: bool = eq v3, v4
  branch v5, b1, b2
b1:
  v6: i8 = const 2
  return v6
b2:
  address a1
  address a2
  address a3
  address a4
  carrier a3 static d1 len 32
  v7: ptr(storage seq u8) = read a1
  v8: u64 = read a2
  v9: ptr(storage seq u8) = read a4
  v10: u64 = const 32
  v11: i8 = call rt.compare_bytes g2 (v7, v8, v9, v10)
  return v11
}}
fn f1 = n1 g3 {{
b0(v0: f32):
  v1: f64 = float_resize v0
  return v1
}}
fn f2 = n2 g4 {{
b0:
  v0: ptr(fn g4) = fnref f3
  call v0 g4 ()
  return
}}
fn f3 = n3 g4 extern
"#,
        ),
    );
    module
        .descriptor_revisions
        .insert(FuncId(1), RevisionRoot::Intrinsic(widen));
    wf::module(&module).unwrap();
    let prepared = eval::PureModule::new(&module);
    for engine in [eval::Engine::Flat, eval::Engine::Tree] {
        let input = eval::PureInput {
            engine,
            ..eval::PureInput::constant()
        };
        for (f, embedded) in [
            (FuncId(0), eval::Outcome::Returned(vec![0])),
            (FuncId(2), eval::Outcome::Stopped(eval::PureStop::Closed)),
        ] {
            let run = run_embedded(
                &prepared,
                f,
                input,
                &Scope,
                &mut NoArguments(Limit::new(1 << 20, None, 0)),
            );
            assert_eq!(run.outcome, embedded, "{engine:?} {f:?}");
            let constant = eval::run_pure(&prepared, f, &[], input);
            assert_eq!(
                constant.outcome,
                eval::Outcome::Stopped(eval::PureStop::Closed),
                "{engine:?} {f:?}",
            );
            assert_eq!(constant.reached, Some("code.revision"));
            if f == FuncId(2) {
                assert_eq!(run.reached, Some("code.revision"), "{engine:?}");
            }
        }
    }
}
