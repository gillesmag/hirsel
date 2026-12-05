//! A4 ownership shape generator (Csmith + Miri pattern).
//!
//! Bug class: lane 4407. An owned value built by a `match`, `if` or block
//! straight into one part of a value (a record field, a tuple component, a
//! call argument or a bare `list.push` element) inside a loop or straight-line
//! code, with a failure edge on some round. The verifier and the evaluators ran
//! on every PR, but no case had that shape, so `wf::own` refusing it (and native
//! residue planning panicking) escaped.
//!
//! A seed names one source program of [`CASES`] generated functions over a
//! logging `resource type Mark` whose `id` the evaluator's drop trace records.
//! Every program goes through `run_source_case`, the front corpus runner: the
//! front end must accept it, the emitted module must pass `wf::module` (a
//! refusal of a front-accepted body is a failure), and every run must agree
//! between the tree walker and the flat engine, with shared slots and after
//! residue specialisation.
//!
//! The oracle is hand-derived from FAIL-4, FAIL-8 and LANG-6 in
//! [`Case::expect`], never from a stored run: parts are evaluated in written
//! order; a construction that fails drops its completed temporaries in reverse
//! evaluation order; a cleaned value drops its parts in reverse declaration
//! order; a `List` drops its elements from index 0 up; scopes are cleaned
//! innermost first, each in reverse declaration order; a failure inside an
//! initializer's arm drops the arm's own locals first. So each Mark is logged
//! exactly once.
//!
//! Seeds below 18 are the 18 hand laws of `core/core/tests/own_initializer_join.hirsel`
//! (which stay as they are), led in that file's order; random shapes follow.

use crate::cases::run_source_case;
use crate::differential::Rng;
use std::{fmt::Write, path::PathBuf};

/// The seeds every PR smoke run executes.
pub(crate) const SMOKE_SEEDS: std::ops::Range<u64> = 0..24;
/// Generated functions per program; they share one check and lowering.
const CASES: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Init {
    Match,
    If,
    Block,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Place {
    /// A named field of a record literal.
    Field,
    /// A tuple component.
    Tuple,
    /// A positional argument of a call that builds the record.
    Argument,
    /// The bare element `list.push` takes.
    Element,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Control {
    Loop,
    Straight,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Sink {
    /// `list.push(mut rows, value)`.
    Push,
    /// `let v = value`.
    Let,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
enum Site {
    /// A `settle` part of the value, after or between the owned parts.
    Part,
    /// `let s = settle(r, last)` after the statement.
    After,
    /// `let s = settle(r, last)` inside an initializer's arm, after the arm's
    /// Mark is made.
    Arm,
}

#[derive(Clone, Copy, Debug)]
enum Part {
    /// `mark(r, k)`: a Mark.
    Mark,
    /// An `Option[Mark]`, or a `Mark` when `bare`, from an initializer. A
    /// `match` or `if` takes arm 0 on rounds where `r % m == p`, and `some[a]`
    /// says arm `a` makes a Mark (both do when `bare`); a block always makes
    /// one. When `fails`, each arm holds the [`Site::Arm`] failure edge.
    Init {
        kind: Init,
        m: u64,
        p: u64,
        some: [bool; 2],
        bare: bool,
        fails: bool,
    },
    /// `settle(r, last)`: a u64 that fails `Unwrap` on round `last`.
    Settle,
}

struct Case {
    /// Parts in declaration order, which is also their written and so
    /// evaluation order: a record literal names its fields in declaration
    /// order (LANG-9).
    parts: Vec<Part>,
    into: Place,
    sink: Sink,
    control: Control,
    rounds: u64,
    /// Where the failure edge is and the round it fires on.
    fail: Option<(Site, u64)>,
}

/// The coverage key the smoke report counts.
type Key = (Init, bool, Place, Control, Sink, Option<Site>);

impl Case {
    fn last(&self) -> u64 {
        self.fail.map_or(self.rounds, |(_, k)| k)
    }
    fn keys(&self) -> Vec<Key> {
        let site = self.fail.map(|(s, _)| s);
        self.parts
            .iter()
            .filter_map(|p| match p {
                Part::Init { kind, bare, .. } => {
                    Some((*kind, *bare, self.into, self.control, self.sink, site))
                }
                _ => None,
            })
            .collect()
    }
    /// The 4407 shape: an inline `match` or `if` record field initializer
    /// inside `list.push`, in a loop, with a failure edge.
    fn is_4407(&self) -> bool {
        self.into == Place::Field
            && self.sink == Sink::Push
            && self.control == Control::Loop
            && self.fail.is_some()
            && self.parts.iter().any(|p| {
                matches!(
                    p,
                    Part::Init {
                        kind: Init::Match | Init::If,
                        ..
                    }
                )
            })
    }

    /// The Mark id part `j` arm `a` makes on round `r`.
    fn id(r: u64, j: usize, a: usize) -> u64 {
        (r + 1) * 100 + j as u64 * 10 + a as u64
    }

    /// The run's result (None: it fails `Unwrap`) and drop trace, from
    /// FAIL-4, FAIL-8 and LANG-6.
    fn expect(&self) -> (Option<u64>, Vec<u64>) {
        type Value = Vec<Option<u64>>;
        let mut trace = vec![];
        // A value drops its parts in reverse declaration order.
        let clean = |v: &Value, trace: &mut Vec<u64>| {
            trace.extend(v.iter().rev().flatten());
        };
        // Function exit: straight-line `let`s (declared after `rows`) in reverse
        // declaration order, then `rows`, its elements from index 0 up.
        let exit = |rows: &[Value], lets: &[Value], trace: &mut Vec<u64>| {
            for v in lets.iter().rev() {
                clean(v, trace);
            }
            for v in rows {
                clean(v, trace);
            }
        };
        let (mut rows, mut lets) = (vec![], vec![]);
        for r in 0..self.rounds {
            let failing = |site| self.fail == Some((site, r));
            let mut temps: Value = vec![];
            let mut value: Value = vec![None; self.parts.len()];
            for j in 0..self.parts.len() {
                let made = match self.parts[j] {
                    Part::Settle if failing(Site::Part) => {
                        // A failed construction drops its completed temporaries
                        // in reverse evaluation order.
                        trace.extend(temps.iter().rev().flatten());
                        exit(&rows, &lets, &mut trace);
                        return (None, trace);
                    }
                    Part::Settle => None,
                    Part::Mark => Some(Self::id(r, j, 0)),
                    Part::Init {
                        kind,
                        m,
                        p,
                        some,
                        fails,
                        ..
                    } => {
                        let a = usize::from(kind != Init::Block && r % m != p);
                        let made = (kind == Init::Block || some[a]).then(|| Self::id(r, j, a));
                        if fails && failing(Site::Arm) {
                            // The arm's own `h` first (innermost scope), then the
                            // construction's completed temporaries.
                            trace.extend(made);
                            trace.extend(temps.iter().rev().flatten());
                            exit(&rows, &lets, &mut trace);
                            return (None, trace);
                        }
                        made
                    }
                };
                temps.push(made);
                value[j] = made;
            }
            let mut scoped = None;
            match (self.sink, self.control) {
                (Sink::Push, _) => rows.push(value),
                (Sink::Let, Control::Loop) => scoped = Some(value),
                (Sink::Let, Control::Straight) => lets.push(value),
            }
            if failing(Site::After) {
                if let Some(v) = &scoped {
                    clean(v, &mut trace);
                }
                exit(&rows, &lets, &mut trace);
                return (None, trace);
            }
            // The loop body's scope ends each round.
            if let Some(v) = &scoped {
                clean(v, &mut trace);
            }
        }
        exit(&rows, &lets, &mut trace);
        (Some(self.rounds), trace)
    }

    fn part_type(part: &Part) -> &'static str {
        match part {
            Part::Mark | Part::Init { bare: true, .. } => "Mark",
            Part::Init { .. } => "Option[Mark]",
            Part::Settle => "u64",
        }
    }

    fn part(&self, j: usize, r: &str) -> String {
        let Part::Init {
            kind,
            m,
            p,
            some,
            bare,
            fails,
        } = self.parts[j]
        else {
            return match self.parts[j] {
                Part::Settle => format!("settle({r}, last)"),
                _ => format!("mark({r}, {}u64)", j * 10),
            };
        };
        let wrap = |x: String| if bare { x } else { format!("Some({x})") };
        let settle = format!("\n            let s = settle({r}, last)");
        // Arm `a`'s value: a Mark made straight into it, or through `h` and
        // past the failure edge.
        let arm = |a: usize| match (bare || some[a] || kind == Init::Block, fails) {
            (true, false) if kind != Init::Block => wrap(format!("mark({r}, {}u64)", j * 10 + a)),
            (true, _) => format!(
                "{{\n            let h = mark({r}, {}u64){}\n            {}\n        }}",
                j * 10 + a,
                if fails { settle.as_str() } else { "" },
                wrap("take h".into())
            ),
            (false, false) => "None".into(),
            (false, true) => format!("{{{settle}\n            None\n        }}"),
        };
        match kind {
            Init::Match => format!(
                "match pick({r}, {m}u64, {p}u64) {{\n            Some(_) => {},\n            None => {},\n        }}",
                arm(0),
                arm(1)
            ),
            Init::If => format!(
                "if on({r}, {m}u64, {p}u64) {{\n            {}\n        }} else {{\n            {}\n        }}",
                arm(0),
                arm(1)
            ),
            Init::Block => arm(0),
        }
    }

    fn value(&self, n: usize, r: &str) -> String {
        let parts = |named: bool| {
            (0..self.parts.len())
                .map(|j| {
                    let e = self.part(j, r);
                    if named { format!("f{j}: {e}") } else { e }
                })
                .collect::<Vec<_>>()
                .join(",\n        ")
        };
        match self.into {
            Place::Field => format!("Row{n}(\n        {}\n    )", parts(true)),
            Place::Tuple => format!("(\n        {}\n    )", parts(false)),
            Place::Argument => format!("row{n}(\n        {}\n    )", parts(false)),
            Place::Element => parts(false),
        }
    }

    fn element_type(&self, n: usize) -> String {
        match self.into {
            Place::Field | Place::Argument => format!("Row{n}"),
            Place::Tuple => format!(
                "({})",
                self.parts
                    .iter()
                    .map(Self::part_type)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Place::Element => Self::part_type(&self.parts[0]).into(),
        }
    }

    /// The declarations and function `case{n}`, with its expectation.
    fn write(&self, n: usize, out: &mut String) {
        if matches!(self.into, Place::Field | Place::Argument) {
            let fields = self
                .parts
                .iter()
                .enumerate()
                .map(|(j, p)| format!("    f{j}: {}", Self::part_type(p)))
                .collect::<Vec<_>>()
                .join(",\n");
            writeln!(out, "type Row{n} {{\n{fields}\n}}\n").unwrap();
        }
        if self.into == Place::Argument {
            let params = self
                .parts
                .iter()
                .enumerate()
                .map(|(j, p)| match p {
                    Part::Settle => format!("f{j}: u64"),
                    p => format!("take f{j}: {}", Self::part_type(p)),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let fields = (0..self.parts.len())
                .map(|j| match self.parts[j] {
                    Part::Settle => format!("f{j}"),
                    _ => format!("f{j}: take f{j}"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            writeln!(
                out,
                "fn row{n}({params}) -> Row{n} {{\n    Row{n}({fields})\n}}\n"
            )
            .unwrap();
        }
        let (result, trace) = self.expect();
        let outcome = result.map_or("fail Unwrap".to_string(), |v| v.to_string());
        let trace = trace
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        writeln!(out, "// expect: run case{n}() = {outcome} trace {trace}").unwrap();
        writeln!(out, "fn case{n}() -> u64 {{").unwrap();
        writeln!(out, "    let last = {}u64", self.last()).unwrap();
        if self.sink == Sink::Push {
            writeln!(
                out,
                "    let mut rows: List[{}] = list.with_capacity(1u64)",
                self.element_type(n)
            )
            .unwrap();
        }
        let round = |out: &mut String, r: &str, v: &str| {
            let value = self.value(n, r);
            match self.sink {
                Sink::Push => writeln!(out, "    list.push(mut rows, {value})").unwrap(),
                Sink::Let => writeln!(out, "    let {v} = {value}").unwrap(),
            }
            if self.fail.is_some_and(|(s, _)| s == Site::After) {
                writeln!(out, "    let s{v} = settle({r}, last)").unwrap();
            }
        };
        match self.control {
            Control::Loop => {
                writeln!(out, "    for r in 0u64 .. {}u64 {{", self.rounds).unwrap();
                round(out, "r", "v");
                writeln!(out, "    }}").unwrap();
            }
            Control::Straight => {
                for r in 0..self.rounds {
                    round(out, &format!("{r}u64"), &format!("v{r}"));
                }
            }
        }
        match self.sink {
            Sink::Push => writeln!(out, "    list.len(rows)\n}}\n").unwrap(),
            Sink::Let => writeln!(out, "    {}u64\n}}\n", self.rounds).unwrap(),
        }
    }

    /// Hand law `k` of `own_initializer_join.hirsel`, in its file order:
    /// `{match,if,block}_{field,tuple,argument}_{in_loop,once}`.
    fn hand_law(k: u64) -> Self {
        let kind = [Init::Match, Init::If, Init::Block][(k / 6) as usize];
        let into = [Place::Field, Place::Tuple, Place::Argument][(k / 2 % 3) as usize];
        let (control, rounds) = if k % 2 == 0 {
            (Control::Loop, 2)
        } else {
            (Control::Straight, 1)
        };
        Case {
            parts: vec![
                Part::Mark,
                Part::Init {
                    kind,
                    m: 1,
                    p: 0,
                    some: [true, false],
                    bare: false,
                    fails: false,
                },
                Part::Settle,
            ],
            into,
            sink: Sink::Push,
            control,
            rounds,
            fail: Some((Site::Part, rounds - 1)),
        }
    }

    fn random(rng: &mut Rng) -> Self {
        let into = *rng.pick(&[Place::Field, Place::Tuple, Place::Argument, Place::Element]);
        let control = *rng.pick(&[Control::Loop, Control::Straight]);
        let rounds = match control {
            Control::Loop => 1 + rng.below(3),
            Control::Straight => 1 + rng.below(2),
        };
        let sink = if into == Place::Element {
            Sink::Push
        } else {
            *rng.pick(&[Sink::Push, Sink::Let])
        };
        let init = |rng: &mut Rng| {
            let kind = *rng.pick(&[Init::Match, Init::If, Init::Block]);
            let m = 1 + rng.below(3);
            let bare = rng.chance(30);
            let some = if bare {
                [true, true]
            } else {
                *rng.pick(&[[true, false], [false, true], [true, true]])
            };
            Part::Init {
                kind,
                m,
                p: rng.below(m),
                some,
                bare,
                fails: false,
            }
        };
        let site = match rng.below(3) {
            0 if into != Place::Element => Site::Part,
            1 => Site::Arm,
            _ => Site::After,
        };
        let mut parts = vec![];
        if into == Place::Element {
            parts.push(init(rng));
        } else {
            for _ in 0..2 + rng.below(2) {
                parts.push(if rng.chance(60) {
                    init(rng)
                } else {
                    Part::Mark
                });
            }
            if !parts.iter().any(|p| matches!(p, Part::Init { .. })) {
                parts[0] = init(rng);
            }
            if site == Site::Part {
                let at = rng.below(parts.len() as u64 + 1) as usize;
                parts.insert(at, Part::Settle);
            }
        }
        if site == Site::Arm {
            let inits: Vec<usize> = (0..parts.len())
                .filter(|&j| matches!(parts[j], Part::Init { .. }))
                .collect();
            if let Part::Init { fails, .. } = &mut parts[*rng.pick(&inits)] {
                *fails = true;
            }
        }
        let fail = (!rng.chance(20)).then(|| (site, rng.below(rounds)));
        Case {
            parts,
            into,
            sink,
            control,
            rounds,
            fail,
        }
    }
}

const PRELUDE: &str = "resource type Mark {
    id: u64
} drop(m) {
    let _ = m.id
}

fn mark(r: u64, k: u64) -> Mark {
    result.unwrap(Mark(id: (r + 1u64) * 100u64 + k))
}

fn on(r: u64, m: u64, p: u64) -> bool {
    r % m == p
}

fn pick(r: u64, m: u64, p: u64) -> Option[u64] {
    if on(r, m, p) {
        Some(r)
    } else {
        None
    }
}

fn settle(r: u64, last: u64) -> u64 {
    if r == last {
        let none: Option[u64] = None
        option.unwrap(none)
    } else {
        r
    }
}
";

struct Program {
    source: String,
    cases: Vec<Case>,
}

fn generate(seed: u64) -> Program {
    let mut rng = Rng(seed ^ 0xa4a4_a4a4_0068_0068);
    let mut cases = vec![];
    while cases.len() < CASES {
        let case = if cases.is_empty() && seed < 18 {
            Case::hand_law(seed)
        } else {
            Case::random(&mut rng)
        };
        // A run that drops no Mark checks no order.
        if !case.expect().1.is_empty() {
            cases.push(case);
        }
    }
    let mut source = format!("// A4 ownership shape seed {seed}\n{PRELUDE}\n");
    for (n, case) in cases.iter().enumerate() {
        case.write(n, &mut source);
    }
    Program { source, cases }
}

fn check(seeds: std::ops::Range<u64>) {
    let mut report = vec![];
    let mut keys = std::collections::BTreeSet::new();
    let mut reach_4407 = vec![];
    for seed in seeds.clone() {
        let program = generate(seed);
        for case in &program.cases {
            keys.extend(case.keys());
        }
        if program.cases.iter().any(Case::is_4407) {
            reach_4407.push(seed);
        }
        let path = PathBuf::from(format!("own-gen/seed-{seed}.hirsel"));
        let source = program.source.clone();
        let failures =
            std::panic::catch_unwind(|| run_source_case(&path, source)).unwrap_or_else(|fault| {
                vec![
                    fault
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| fault.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_else(|| "non-string fault".into()),
                ]
            });
        if !failures.is_empty() {
            report.push(format!(
                "seed {seed}:\n  {}\n{}",
                failures.join("\n  "),
                program.source
            ));
        }
    }
    eprintln!(
        "own shapes: seeds {seeds:?}, {} (init, bare, into, control, sink, failure) keys, 4407 shape on {} seeds, first {:?}",
        keys.len(),
        reach_4407.len(),
        &reach_4407[..reach_4407.len().min(8)]
    );
    assert!(report.is_empty(), "\n{}", report.join("\n"));
}

/// The PR smoke runs the fixed seeds, led by the 18 hand laws. The sentinel
/// campaign is this same test with `HIRSEL_OWN_SHAPE_SEEDS` set: that many
/// seeds, starting at `HIRSEL_OWN_SHAPE_FIRST` (default: just after the smoke
/// set).
#[test]
fn own_shapes_smoke() {
    let read = |name: &str| std::env::var(name).ok().map(|v| v.parse::<u64>().unwrap());
    match read("HIRSEL_OWN_SHAPE_SEEDS") {
        None => check(SMOKE_SEEDS),
        Some(count) => {
            let first = read("HIRSEL_OWN_SHAPE_FIRST").unwrap_or(SMOKE_SEEDS.end);
            check(first..first + count)
        }
    }
}
