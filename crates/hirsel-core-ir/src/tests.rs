//! Tests over the CoreIR samples. Every expected value is the hand-derived `run:`
//! line in the sample file, not output of this crate.

mod capture;
mod frame;
mod metering;
mod own;
mod own_proof;
mod own_remade_join;
mod own_view;
mod own_windows;

use crate::text::{parse, print};
use crate::*;

const SAMPLES: &[(&str, &str)] = &[
    ("arith", include_str!("../samples/arith.core")),
    (
        "compare-convert",
        include_str!("../samples/compare-convert.core"),
    ),
    ("control", include_str!("../samples/control.core")),
    ("slots", include_str!("../samples/slots.core")),
    ("calls", include_str!("../samples/calls.core")),
    ("failure", include_str!("../samples/failure.core")),
    ("cleanup", include_str!("../samples/cleanup.core")),
    ("admission", include_str!("../samples/admission.core")),
    ("box-chain", include_str!("../samples/box-chain.core")),
    (
        "closure-chain",
        include_str!("../samples/closure-chain.core"),
    ),
    (
        "finalizer-chain",
        include_str!("../samples/finalizer-chain.core"),
    ),
    ("seq-chain", include_str!("../samples/seq-chain.core")),
    (
        "seq-box-chain",
        include_str!("../samples/seq-box-chain.core"),
    ),
    (
        "resource-chain",
        include_str!("../samples/resource-chain.core"),
    ),
    (
        "receiver-chain",
        include_str!("../samples/receiver-chain.core"),
    ),
    ("counted", include_str!("../samples/counted.core")),
    (
        "counted-frames",
        include_str!("../samples/counted-frames.core"),
    ),
    ("custody", include_str!("../samples/custody.core")),
    ("variants", include_str!("../samples/variants.core")),
    ("sequences", include_str!("../samples/sequences.core")),
    ("strings", include_str!("../samples/strings.core")),
    ("providers", include_str!("../samples/providers.core")),
    ("stable-keys", include_str!("../samples/stable-keys.core")),
    ("scalar-rows", include_str!("../samples/scalar-rows.core")),
    ("kernel", include_str!("../samples/kernel.core")),
    ("isolate", include_str!("../samples/isolate.core")),
    ("log", include_str!("../samples/log.core")),
    ("steps", include_str!("../samples/steps.core")),
    ("int-widths", include_str!("../samples/int-widths.core")),
    (
        "packet-pointers",
        include_str!("../samples/packet-pointers.core"),
    ),
    ("zeroed", include_str!("../samples/zeroed.core")),
];

std::thread_local! {
    /// While `own_proof` runs an own test: the test's name and each body it loads.
    static LOADED: std::cell::RefCell<Option<(&'static str, Vec<(String, Module)>)>> =
        const { std::cell::RefCell::new(None) };
}

fn load(name: &str, text: &str) -> Module {
    let module = parse(text).unwrap_or_else(|e| panic!("{name}: line {}: {}", e.line, e.message));
    LOADED.with_borrow_mut(|loaded| {
        if let Some((test, bodies)) = loaded {
            bodies.push((format!("{test}/{name}"), module.clone()));
        }
    });
    module
}

/// A slot gets storage markers only if every use is under a begin on all paths
/// in and its address leaves only on a loan that lasts the call; it then ends
/// where no path reaches a use before its next begin or end. Expected answers
/// are read off each body by hand: a use reached on a path with no begin, a
/// failure edge leaving before the begin that follows its instruction, and a
/// `mut` loan to a direct call with a result (Ruling 7) are refused; a begin
/// round a loop with or without an end, and a channel receive's destination,
/// are admitted. The ends are listed as (block, instruction after which the
/// slot ends, or `None` at the block's entry); a slot lent `view` to a call
/// with a pointer result, which may be anchored to it (OWN-20), ends only at its
/// `StorageDead`. An end is kept only where a `StorageLive` may follow, since
/// only a later begin can take the bytes; elsewhere the return ends the slot.
#[test]
fn slot_markers_follow_liveness_round_loops_joins_and_failure_edges() {
    let begin = |v: u32| {
        format!("  live s0\n  address a0\n  store a0, v0\n  v{v}: ptr(place i32) = pointer a0\n")
    };
    /// A case's name, body, whether the slot is scoped, and its ends.
    type Case = (
        &'static str,
        String,
        bool,
        &'static [(usize, Option<usize>)],
    );
    let cases: [Case; 10] = [
        (
            "straight",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n{}  dead s0\n  return v0\n",
                begin(2)
            ),
            true,
            &[],
        ),
        (
            "loop with an end",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n  jump b1\nb1:\n  v2: bool = lt v0, v1\n  branch v2, b2, b3\nb2:\n{}  dead s0\n  jump b1\nb3:\n  return v0\n",
                begin(3)
            ),
            true,
            &[(2, Some(3))],
        ),
        (
            "begun again round a loop",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n  jump b1\nb1:\n  v2: bool = lt v0, v1\n  branch v2, b2, b3\nb2:\n{}  jump b1\nb3:\n  return v0\n",
                begin(3)
            ),
            true,
            &[(2, Some(3))],
        ),
        (
            "begun round a loop whose failure edge reaches a use",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n  jump b1\nb1:\n  v2: bool = lt v0, v1\n  branch v2, b2, b3\nb2:\n{}  v4: i32 = add v0, v1 fail b4\n  jump b1\nb3:\n  return v0\nb4:\n  address a0\n  v5: ptr(place i32) = pointer a0\n  propagate\n",
                begin(3)
            ),
            true,
            &[(2, Some(4))],
        ),
        (
            "used after a join with one unbegun path",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n{}  jump b3\nb2:\n  jump b3\nb3:\n  address a0\n  v4: ptr(place i32) = pointer a0\n  return v0\n",
                begin(3)
            ),
            false,
            &[],
        ),
        (
            "used where a failure before the begin lands",
            format!(
                "fn f0 = n0 g0 {{\nb0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n{}  return v2\nb1:\n  address a0\n  v4: ptr(place i32) = pointer a0\n  propagate\n",
                begin(3)
            ),
            false,
            &[],
        ),
        (
            "received into",
            "fn f0 = n0 g3 {\nb0(v0: i32, v1: i32, v2: ptr(token receiver)):\n  live s0\n  address a0\n  v3: bool = call rt.receive[t0] g2 (v2, &a0)\n  address a0\n  v4: ptr(place i32) = pointer a0\n  return v0\n".into(),
            true,
            &[],
        ),
        (
            "lent mut to a direct call with a result",
            "fn f0 = n0 g0 {\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: i32 = call f1 g1 (v0, &a0)\n  address a0\n  v3: ptr(place i32) = pointer a0\n  return v0\n".into(),
            false,
            &[],
        ),
        (
            "needed on one arm only, begun again after the join",
            "fn f0 = n0 g0 {\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  store a0, v0\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  v3: ptr(place i32) = pointer a0\n  dead s0\n  jump b3\nb2:\n  jump b3\nb3:\n  live s0\n  dead s0\n  return v0\n".into(),
            true,
            &[(1, Some(0)), (2, None)],
        ),
        (
            "lent view to a call with a pointer result",
            "fn f0 = n0 g0 {\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  store a0, v0\n  v2: ptr(place i32) = call f2 g4 (&a0)\n  v3: i32 = add v0, v1\n  dead s0\n  return v0\n".into(),
            true,
            &[],
        ),
    ];
    for (case, body, scoped, ends) in cases {
        let text = format!(
            "core v1\nsig g0 = (i32, i32) -> (i32)\nsig g1 = (i32, &mut i32) -> (i32)\nsig g2 = (ptr(token receiver), &mut i32) -> (bool)\nsig g3 = (i32, i32, ptr(token receiver)) -> (i32)\nsig g4 = (&view i32) -> (ptr(place i32))\ninst n0 = p@0/m/f [] []\n{}}}\nfn f1 = n0 g1 {{\nb0(v0: i32, v1: ptr(place i32)):\n  return v0\n}}\nfn f2 = n0 g4 {{\nb0(v0: ptr(place i32)):\n  return v0\n}}\n",
            body.replacen("{\n", "{\n  slot s0 = i32\n  addr a0 = s0 : i32\n", 1)
        );
        let m = parse(&text).unwrap_or_else(|e| panic!("{case}: {e:?}"));
        let b = m.functions[0].body.as_ref().unwrap();
        let answer = crate::extent::scoped_slots(b, &m.signatures);
        assert_eq!(answer.slots[0], scoped, "{case}");
        let mut placed = vec![];
        for (bi, blk) in b.blocks.iter().enumerate() {
            if answer.ends_at_entry(bi)[0] & 1 != 0 {
                placed.push((bi, None));
            }
            for j in 0..blk.insts.get(&b.insts).unwrap_or_default().len() {
                if answer
                    .ends_after(blk.insts.start as usize + j)
                    .any(|s| s == 0)
                {
                    placed.push((bi, Some(j)));
                }
            }
        }
        assert_eq!(placed, ends, "{case}");
    }
}

#[test]
fn closed_type_identity_has_one_row_and_keeps_its_package() {
    let mut m = load(
        "types",
        "core v1\ntype t0 = own \"a@1/m/Value\" { x: u8 }\n",
    );
    wf::module(&m).unwrap();
    // A producer creating the same row twice is a malformed module, even when
    // no call has yet exposed the unequal TypeIds.
    m.types.push(m.types[0].clone());
    assert!(
        wf::module(&m)
            .unwrap_err()
            .contains("duplicate closed type rows")
    );
    std::sync::Arc::make_mut(&mut m.types[1]).name = "b@1/m/Value".into();
    wf::module(&m).unwrap();
}

/// Bug: the printer drops or renames something the parser reads (a failure target,
/// an anchor, a flag result, an instance type), or the parser reads a field into
/// the wrong table. Law: print is the inverse of parse on canonical text, and
/// parse(print(m)) == m.
#[test]
fn text_round_trips_every_sample() {
    for (name, text) in SAMPLES {
        let m = load(name, text);
        let printed = print(&m);
        let canonical: String = text
            .lines()
            .map(|l| l.split(';').next().unwrap().trim_end())
            .filter(|l| !l.is_empty())
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(
            printed, canonical,
            "{name}: print(parse(text)) differs from the text"
        );
        assert_eq!(load(name, &printed), m, "{name}: parse(print(m)) != m");
    }
}

/// Bug: a sample (the producers' reference) is malformed: a wrong arity, a value
/// defined twice, a missing failure block.
#[test]
fn every_sample_is_well_formed() {
    for (name, text) in SAMPLES {
        wf::module(&load(name, text)).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// Bug: two slots share a home and the `dead` of one still ends it, so the other,
/// reached without its own `live` on that path, is used after the home's end.
/// Law: a body well formed before `share_slots` is well formed after it. s1 is
/// begun on b1 and s0 ends on b2. Their shared home stays live for s1's use in b3.
#[test]
fn shared_slots_keep_every_use_inside_its_storage() {
    let text = "core v1\nsig g0 = (i32, i32) -> (i32)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {\n  slot s0 = i32\n  slot s1 = i32\n  addr a0 = s0 : i32\n  addr a1 = s1 : i32\nb0(v0: i32, v1: i32):\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  live s1\n  jump b3\nb2:\n  live s0\n  address a0\n  store a0, v0\n  v3: i32 = read a0\n  dead s0\n  jump b3\nb3:\n  address a1\n  store a1, v1\n  v4: i32 = read a1\n  dead s1\n  return v4\n}\n";
    let mut m = parse(text).unwrap();
    wf::module(&m).expect("the unshared body is well formed");
    let signatures = m.signatures.clone();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &signatures);
    wf::module(&m).expect("sharing keeps it well formed");
}

#[test]
fn sharing_preserves_conditional_initialization() {
    let mut m = load(
        "flags",
        r#"core v1
sig g0 = (bool) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = bool
  slot s1 = bool
  slot s2 = u64
  addr a0 = s0 : bool
  addr a1 = s1 : bool
  addr a2 = s2 : u64
b0(v0: bool):
  live s0
  address a0
  store a0, v0
  dead s0
  live s1
  live s2
  address a1
  address a2
  v1: bool = const false
  store a1, v1
  v2: u64 = const 5
  branch v0, b1, b2
b1:
  store a2, v2
  v3: bool = const true
  store a1, v3
  jump b2
b2:
  v4: bool = read a1
  branch v4, b3, b4
b3:
  v5: u64 = read a2
  return v5
b4:
  return v2
}
"#,
    );
    wf::module(&m).unwrap();
    crate::extent::share_slots(m.functions[0].body.as_mut().unwrap(), &m.signatures);
    wf::module(&m).unwrap();
}

#[test]
fn well_formedness_rejects_producer_mistakes() {
    let head = "core v1\ntype t0 = own \"Chain\" | End { } | Link { next: box t0 }\ntype t1 = own \"Holder\" { root: box t0 }\nsig g0 = (i32, i32) -> (i32)\nsig g1 = (u64) -> (ptr(token sender))\nsig g2 = (u64) -> never\nsig g3 = () -> (ptr(token causes))\nsig g4 = (&mut t0, &mut t0) -> ()\nsig g5 = (ptr(place u64)) -> ()\ninst n0 = p@0/m/f [] []\ninst n1 = p@0/m/stop [] []\ninst n2 = p@0/m/both [] []\ninst n3 = p@0/m/take_u64 [] []\nfn f0 = n0 g0 {\n";
    let tail = "fn f1 = n1 g2 extern\nfn f2 = n2 g4 extern\nfn f3 = n3 g5 extern\n";
    // s0 holds a box of a one-word Chain, allocated `size` bytes; `then` runs
    // while it is set.
    let boxed = |size: u64, then: &str| {
        format!(
            "slot s0 = t1\naddr a0 = s0 field 0 : ptr(node box t0)\naddr a1 = s0 field 0 deref : t0\naddr a2 = s0 field 0 deref : t0\naddr a3 = s0 : t1\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  address a3\n  v2: u64 = const {size}\n  v7: u64 = const 16\n  v3: ptr(node box t0), v4: u64 = alloc for box t0 v2 align 8 charge v7\n  v5: ptr(node box t0) = const 0x0\n  v6: bool = ne v3, v5\n  branch v6, b1, b2\nb1:\n  store a0, v3\n  address a1\n  address a2\n  set_case a1, 0\n{then}  drop a3 t1\n  dead s0\n  return v0\nb2:\n  dead s0\n  return v0\n}}\n"
        )
    };
    wf::module(&parse(&format!("{head}{}{tail}", boxed(8, ""))).unwrap())
        .expect("a box block the size of its payload is well formed");
    let short_box = boxed(1, "");
    // Bug (provenance 2): a resource block smaller than its row, which its
    // field stores and finalizer then write past.
    let resource = |size: u64| {
        format!(
            "core v1\ntype t0 = resource \"Res\" {{ id: u64 }}\nsig g0 = (u64) -> (ptr(node t0))\ninst n0 = p@0/m/mk [] []\nfn f0 = n0 g0 {{\n  addr a0 = v2 : t0\n  addr a1 = a0 field 0 : u64\nb0(v0: u64):\n  v1: u64 = const 40\n  v4: u64 = const {size}\n  v2: ptr(node t0), v3: u64 = alloc resource t0 grant 0 v4 align 8 charge v1\n  v5: ptr(node t0) = const 0x0\n  v6: bool = ne v2, v5\n  branch v6, b1, b2\nb1:\n  address a0\n  address a1\n  store a1, v0\n  return v2\nb2:\n  raise unwrap\n}}\n"
        )
    };
    wf::module(&parse(&resource(8)).unwrap())
        .expect("a resource block the size of its row is well formed");
    let short = wf::module(&parse(&resource(1)).unwrap()).unwrap_err();
    assert!(short.contains("does not cover its 8 bytes"), "{short}");
    // A `String` carrier's data word is reached by its `seq` word (FORM #113)
    // or a byte step over it; a bare field step names the whole 24-byte carrier.
    let carrier = |step: &str| {
        format!(
            "core v1\ntype t0 = own \"String\" {{ bytes: seq u8 }}\nsig g0 = () -> ()\ninst n0 = p@0/m/s [] []\nfn f0 = n0 g0 {{\n  slot s0 = t0\n  addr a0 = s0 field 0{step} : ptr(storage seq u8)\nb0:\n  live s0\n  v0: u64 = const 0\n  v1: ptr(storage seq u8) = const 0x0\n  address a0\n  store a0, v1\n  dead s0\n  return\n}}\n"
        )
    };
    for step in [" seq data", " byte v0"] {
        wf::module(&parse(&carrier(step)).unwrap())
            .expect("a carrier's data word through its seq word or a byte step");
    }
    // Bug (VCMP-01, producer): the data pointer stored over the carrier itself.
    let whole = wf::module(&parse(&carrier("")).unwrap()).unwrap_err();
    assert!(
        whole.contains("where its place is Field(Seq(Scalar(U8)))"),
        "{whole}"
    );
    let aliased_mut = boxed(8, "  call f2 g4 (&a1, &a2)\n");
    let ok =
        "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  return v2\nb1:\n  propagate\n}\n";
    wf::module(&parse(&format!("{head}{ok}{tail}")).unwrap())
        .expect("the base case is well formed");
    // s0 written on b1 or b2, s1 its drop flag, read under the flag after the join.
    let flagged = |arms: &str| {
        format!(
            "slot s0 = i32\nslot s1 = bool\naddr a0 = s0 : i32\naddr a1 = s1 : bool\nb0(v0: i32, v1: i32):\n  live s0\n  live s1\n  address a0\n  address a1\n  v2: bool = const false\n  store a1, v2\n  v3: bool = lt v0, v1\n  branch v3, b1, b2\n{arms}b3:\n  v5: bool = read a1\n  branch v5, b4, b5\nb4:\n  v6: i32 = read a0\n  return v6\nb5:\n  return v0\n}}\n"
        )
    };
    let unguarded = flagged(
        "b1:\n  store a0, v0\n  jump b3\nb2:\n  v4: bool = const true\n  store a1, v4\n  jump b3\n",
    );
    let cases = [
        // a failure path that returns would catch the failure (FAIL-14)
        (
            "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  return v2\nb1:\n  jump b2\nb2:\n  return v0\n}\n",
            "failure path",
        ),
        // a failure block receives no parameters: the cause is in the chain
        (
            "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  return v2\nb1(v3: i32):\n  propagate\n}\n",
            "parameters",
        ),
        // an engine operation called through a signature other than its row
        (
            "b0(v0: i32, v1: i32):\n  v2: u64 = const 4\n  v3: ptr(token sender) = call rt.channel_sender g1 (v2)\n  return v0\n}\n",
            "through another signature",
        ),
        // an edge passes the wrong number of arguments
        (
            "b0(v0: i32, v1: i32):\n  jump b1(v0, v1)\nb1(v2: i32):\n  return v2\n}\n",
            "arity",
        ),
        // branching on an integer instead of a bool
        (
            "b0(v0: i32, v1: i32):\n  branch v0, b1, b1\nb1:\n  return v0\n}\n",
            "non-bool",
        ),
        // returning a different type than the signature
        (
            "b0(v0: i32, v1: i32):\n  v2: bool = lt v0, v1\n  return v2\n}\n",
            "return",
        ),
        // an alloc's kind and place disagree (Cleanup classes): ordinary storage named
        // stable gets no prefix or cleanup, region storage named for an edge gets a
        // prefix and an edge's cleanup the region never runs
        (
            "b0(v0: i32, v1: i32):\n  v2: u64 = const 8\n  v3: ptr(storage seq u8), v4: u64 = alloc region v2 align 8 charge v2\n  free v3 charge v2\n  return v0\n}\n",
            "stable storage",
        ),
        (
            "b0(v0: i32, v1: i32):\n  v2: ptr(token region) = region_open\n  v3: u64 = const 8\n  v4: ptr(storage seq u8), v5: u64, v6: u64 = alloc for seq u8 capacity v3 align 8 charge v3 in v2\n  region_close v2\n  return v0\n}\n",
            "stable storage",
        ),
        // an alloc names an edge no block is owned through, so no class derives
        (
            "b0(v0: i32, v1: i32):\n  v2: u64 = const 8\n  v3: ptr(node u64), v4: u64 = alloc for u64 v2 align 8 charge v2\n  free v3 charge v2\n  return v0\n}\n",
            "invalid node pointee edge",
        ),
        // a catch past a block's first instruction runs after normal code there, so a
        // block entered by a normal edge would catch nothing (FAIL-16)
        (
            "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  return v2\nb1:\n  v3: u64 = const 0\n  v4: ptr(token causes) = call rt.isolate_catch g3 ()\n  return v0\n}\n",
            "not the block's first instruction",
        ),
        // a handler reached by a normal edge would catch with no failure in the chain
        (
            "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  jump b1\nb1:\n  v3: ptr(token causes) = call rt.isolate_catch g3 ()\n  return v0\n}\n",
            "a handler entered by an edge",
        ),
        // the entry block is reached by the call, never by a failure
        (
            "b0(v0: i32, v1: i32):\n  v2: ptr(token causes) = call rt.isolate_catch g3 ()\n  return v0\n}\n",
            "the entry block is a handler",
        ),
        // entry parameters must be the signature's
        ("b0(v0: i32):\n  return v0\n}\n", "entry"),
        // a call that returns Never followed by anything but `unreachable` (Q21)
        (
            "b0(v0: i32, v1: i32):\n  v2: u64 = const 1\n  call f1 g2 (v2)\n  propagate\n}\n",
            "never call",
        ),
        // mixed widths (SEM-1) never reach CoreIR
        (
            "b0(v0: i32, v1: i32):\n  v2: i64 = widen v0\n  v3: i64 = add v2, v1 fail b1\n  return v0\nb1:\n  return v0\n}\n",
            "binary operand types",
        ),
        // Engines read a value or address as computed on the path taken. Each use is
        // defined on every path to it, not just on some path that reaches it.
        // b0 -> b2 skips b1, where v3 is defined.
        (
            "b0(v0: i32, v1: i32):\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  v3: i32 = add v0, v1 fail b3\n  jump b2\nb2:\n  return v3\nb3:\n  propagate\n}\n",
            "b2: v3 is used on a path that does not define it",
        ),
        // b0 -> b2 skips b1, the only evaluation of a0 (the evaluator then reads 0x0)
        (
            "slot s0 = i32\naddr a0 = s0 : i32\nb0(v0: i32, v1: i32):\n  live s0\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  address a0\n  store a0, v0\n  jump b2\nb2:\n  v3: i32 = read a0\n  return v3\n}\n",
            "b2: a0 is used on a path that does not define it",
        ),
        // a failing instruction defines no result on its failure edge
        (
            "b0(v0: i32, v1: i32):\n  v2: i32 = add v0, v1 fail b1\n  return v2\nb1:\n  v3: i32 = add v2, v0 fail b2\n  propagate\nb2:\n  propagate\n}\n",
            "b1: v2 is used on a path that does not define it",
        ),
        // A slot's contents are read only where every path wrote them: engines give
        // an unwritten home's stack bytes (Cranelift), undef (LLVM) or 0 (evaluator).
        // b0 -> b2 skips b1, the only store to s0.
        (
            "slot s0 = i32\naddr a0 = s0 : i32\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  store a0, v0\n  jump b2\nb2:\n  v3: i32 = read a0\n  return v3\n}\n",
            "b2: s0 is read on a path that does not write it",
        ),
        // a drop flag set on the arm that does not write s0 guards nothing
        (
            unguarded.as_str(),
            "b4: s0 is read on a path that does not write it",
        ),
        // `dead` ends a slot's storage on every path through it: engines may give the
        // home to another slot from there. b0 -> b1 ends s0 before b2 writes it.
        (
            "slot s0 = i32\naddr a0 = s0 : i32\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  dead s0\n  jump b2\nb2:\n  store a0, v1\n  v3: i32 = read a0\n  return v3\n}\n",
            "b2: s0 is used after its storage ends",
        ),
        // Bug (VCMP-01): an address states a type its place does not have, so an
        // 8-byte store lands in a 1-byte slot
        (
            "slot s0 = u8\naddr a0 = s0 : u64\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: u64 = const 7\n  store a0, v2\n  dead s0\n  return v0\n}\n",
            "a0: the address states Value(Scalar(U64)) where its place is Value(Scalar(U8))",
        ),
        // Bug (VCMP-02): a box block smaller than its payload, which engines then
        // write past
        (short_box.as_str(), "does not cover its 8 bytes"),
        // Bug (VCMP-02, producer): a counted node sized by a run-time value, which
        // admission cannot hold to its row
        (
            "slot s0 = u64\naddr a0 = s0 : u64\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: u64 = const 64\n  store a0, v2\n  v3: u64 = read a0\n  v4: ptr(node rc t0), v5: u64 = alloc for rc t0 v3 align 8 charge v2\n  release v4 rc t0\n  dead s0\n  return v0\n}\n",
            "size v3 (not a constant)",
        ),
        // Bug (VCMP-04): `deref` of a u64 slot reads a stored integer as a pointer
        (
            "slot s0 = u64\naddr a0 = s0 : u64\naddr a1 = s0 deref : u64\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: u64 = const 7\n  store a0, v2\n  address a1\n  v3: u64 = read a1\n  dead s0\n  return v0\n}\n",
            "a1: deref of a place that holds no pointer",
        ),
        // Bug (VCMP-05): two `mut` loans of one place behind a box
        (aliased_mut.as_str(), "a mut place overlaps argument"),
        // Bug (provenance 1a): an integer constant typed `ptr` is any address, and a
        // store through it writes there
        (
            "addr a0 = v2 : u64\nb0(v0: i32, v1: i32):\n  v2: ptr(place u64) = const 0x4141\n  address a0\n  v3: u64 = const 7\n  store a0, v3\n  return v0\n}\n",
            "v2: a pointer constant is null",
        ),
        // Bug (provenance 1a): a conversion makes a pointer of an integer
        (
            "b0(v0: i32, v1: i32):\n  v2: u64 = const 16705\n  v3: ptr(place u64) = widen v2\n  return v0\n}\n",
            "Widen from Scalar(U64) to Ptr",
        ),
        // Bug (provenance 1b): reinterpret via `pointer` + `Value` address
        (
            "slot s0 = u64\naddr a0 = s0 : u64\naddr a1 = v2 : ptr(place u64)\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v3: u64 = const 7\n  store a0, v3\n  v2: ptr(place u64) = pointer a0\n  address a1\n  v4: ptr(place u64) = read a1\n  dead s0\n  return v0\n}\n",
            "a1: the address states",
        ),
        // Bug (provenance 1c): passing a `ptr(place u8)` where `ptr(place u64)` is expected
        (
            "slot s0 = u8\naddr a0 = s0 : u8\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: u8 = const 1\n  store a0, v2\n  v3: ptr(place u8) = pointer a0\n  call f3 g5 (v3)\n  dead s0\n  return v0\n}\n",
            "call argument differs from the signature",
        ),
        // Bug (provenance item 3): storing a storage pointer into a box word
        (
            "slot s0 = t1\naddr a0 = s0 field 0 : ptr(storage seq u8)\nb0(v0: i32, v1: i32):\n  live s0\n  address a0\n  v2: u64 = const 8\n  v3: ptr(storage seq u8), v4: u64 = alloc for seq u8 capacity v2 align 1 charge v2\n  store a0, v3\n  free v3 charge v2\n  dead s0\n  return v0\n}\n",
            "a0: the address states",
        ),
        // Bug (provenance item 4): indirect call with wrong signature
        (
            "b0(v0: i32, v1: i32):\n  v2: ptr(fn g0) = fnref f0\n  v3: u64 = const 1\n  call v2 g2 (v3)\n  unreachable\n}\n",
            "indirect call needs a function of its signature",
        ),
        // Byte step into a scalar or pointer word is refused.
        (
            "slot s0 = u64\naddr a0 = s0 byte v2 : u8\nb0(v0: i32, v1: i32):\n  live s0\n  v2: u64 = const 0\n  address a0\n  dead s0\n  return v0\n}\n",
            "a0: byte step into a word",
        ),
        (
            "slot s0 = t1\naddr a0 = s0 field 0 byte v2 : u8\nb0(v0: i32, v1: i32):\n  live s0\n  v2: u64 = const 0\n  address a0\n  dead s0\n  return v0\n}\n",
            "a0: byte step into a word",
        ),
    ];
    // An address evaluated on each arm before the join is defined on every path.
    let joined = "slot s0 = i32\naddr a0 = s0 : i32\nb0(v0: i32, v1: i32):\n  live s0\n  v2: bool = lt v0, v1\n  branch v2, b1, b2\nb1:\n  address a0\n  store a0, v0\n  jump b3\nb2:\n  address a0\n  store a0, v1\n  jump b3\nb3:\n  v3: i32 = read a0\n  return v3\n}\n";
    wf::module(&parse(&format!("{head}{joined}{tail}")).unwrap())
        .expect("an address evaluated on both arms is defined at the join");
    // A drop flag stored true only where s0 is written: its yes edge reads s0.
    let guarded = flagged(
        "b1:\n  store a0, v0\n  v4: bool = const true\n  store a1, v4\n  jump b3\nb2:\n  jump b3\n",
    );
    wf::module(&parse(&format!("{head}{guarded}{tail}")).unwrap())
        .expect("a read under the drop flag of its writes is written");
    for (body, why) in cases {
        let m = parse(&format!("{head}{body}{tail}")).unwrap();
        let err = wf::module(&m).expect_err(why);
        assert!(err.contains(why), "expected `{why}`, got `{err}`");
    }
    let twice =
        "b0(v0: i32, v1: i32):\n  v1: i32 = add v0, v0 fail b1\n  return v1\nb1:\n  propagate\n}\n";
    assert!(
        parse(&format!("{head}{twice}"))
            .unwrap_err()
            .message
            .contains("defined twice")
    );
    // Bug (provenance 3b): two equal signature rows make index equality wrong.
    let dup_sigs = "core v1\nsig g0 = (u64) -> (u64)\nsig g1 = (u64) -> (u64)\n";
    let err = wf::module(&parse(dup_sigs).unwrap()).expect_err("duplicate signature rows");
    assert!(err.contains("duplicate signature rows"), "{err}");
    // Bug (provenance 3b): a row names a signature that is not there.
    let oob_sig = "core v1\ntype t0 = own \"F\" { f: fn g9 }\nsig g0 = (ptr(token env)) -> ()\n";
    let err = wf::module(&parse(oob_sig).unwrap()).expect_err("out-of-range signature ref");
    assert!(err.contains("unknown signature"), "{err}");
    // Bug (provenance 3c): duplicate pointee rows.
    let dup_pts = "core v1\npointee p0 = token env\npointee p1 = token env\n";
    let err = wf::module(&parse(dup_pts).unwrap()).expect_err("duplicate pointee rows");
    assert!(err.contains("duplicate pointee rows"), "{err}");
    // Bug (provenance 3c): pointee/signature cycle.
    let pt_cycle = "core v1\nsig g0 = (ptr p0) -> ()\npointee p0 = fn g0\n";
    let err = wf::module(&parse(pt_cycle).unwrap()).expect_err("pointee/signature cycle");
    assert!(err.contains("cycle"), "{err}");
    // Bug (provenance 3c): Static pointee in a signature.
    let static_sig =
        "core v1\nstatic d0 = align 1 hex 01\nsig g0 = (ptr p0) -> ()\npointee p0 = static d0\n";
    let err = wf::module(&parse(static_sig).unwrap()).expect_err("static pointee in sig");
    assert!(err.contains("static pointee"), "{err}");
    // Bug (provenance 3c): FieldTy::Ptr in a non-scoped row.
    let own_ptr = "core v1\ntype t0 = own \"Bad\" { p: ptr p0 }\npointee p0 = place u64\n";
    let err = wf::module(&parse(own_ptr).unwrap()).expect_err("FieldTy::Ptr in own row");
    assert!(err.contains("scoped"), "{err}");
    // Bug (provenance 3c): closure with mismatched env row, and OwnFn given stack Place.
    let bad_closure_env = "core v1
type t0 = own \"EnvA\" { x: u64 }
type t1 = own \"EnvB\" { y: u64 }
type t2 = own \"Cl\" { f: ownfn g0 }
sig g0 = (ptr(token env)) -> ()
sig g1 = (ptr(env t0)) -> ()
sig g2 = () -> ()
inst n0 = p@0/m/main [] []
inst n1 = p@0/m/body [] []
fn f0 = n0 g2 {
  slot s0 = t2
  addr a0 = s0 : t2
b0:
  live s0
  address a0
  v0: ptr(fn g1) = fnref f1
  v1: ptr(env t1) = const 0x0
  closure a0, v0, v1
  dead s0
  return
}
fn f1 = n1 g1 extern
";
    let err = wf::module(&parse(bad_closure_env).unwrap()).expect_err("mismatched closure env");
    assert!(err.contains("closure env type"), "{err}");
    let bad_ownfn_place = "core v1
type t0 = scoped \"EnvS\" { x: u64 }
type t1 = own \"Cl\" { f: ownfn g0 }
sig g0 = (ptr(token env)) -> ()
sig g1 = (ptr(place t0)) -> ()
sig g2 = () -> ()
inst n0 = p@0/m/main [] []
inst n1 = p@0/m/body [] []
fn f0 = n0 g2 {
  slot s0 = t1
  slot s1 = t0
  addr a0 = s0 : t1
  addr a1 = s1 : t0
b0:
  live s0
  live s1
  address a0
  address a1
  v0: ptr(fn g1) = fnref f1
  v1: ptr(place t0) = pointer a1
  closure a0, v0, v1
  dead s1
  dead s0
  return
}
fn f1 = n1 g1 extern
";
    let err = wf::module(&parse(bad_ownfn_place).unwrap()).expect_err("ownfn given stack place");
    assert!(err.contains("incompatible with ownfn"), "{err}");
}

/// Bug: a constant silently truncated to its type (300 read as 44 in a u8).
#[test]
fn constants_out_of_range_are_refused() {
    let m = |c: &str| {
        let t = format!(
            "core v1\nsig g0 = () -> (u8)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {{\nb0:\n  v0: u8 = const {c}\n  return v0\n}}\n"
        );
        parse(&t)
    };
    assert!(m("255").is_ok());
    assert!(m("256").is_err());
    assert!(m("-1").is_err());
}

/// Bug: two instances of one generic share a link name (closures or dictionaries left
/// out of the digest, or the boundary between them not encoded).
#[test]
fn instance_identity_separates_closures_and_dictionaries() {
    let path = hirsel_core_ids::DefPath::from_full("p@0/m/f").unwrap();
    let closure = |b: u8| hirsel_core_ids::ContentHash([b; 32]);
    let id = |closures: &[u8], dicts: &[&str]| Identity {
        definition: path.clone(),
        closures: closures.iter().map(|&b| closure(b)).collect(),
        dictionaries: dicts.iter().map(|s| s.to_string()).collect(),
    };
    let ids = [
        id(&[1], &[]),
        id(&[2], &[]),
        id(&[1, 2], &[]),
        id(&[1], &["eq"]),
        id(&[], &["eq"]),
        id(&[], &["eq", "eq"]),
    ];
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            assert_ne!(a.digest(), b.digest(), "{a:?} and {b:?} collide");
        }
    }
}

/// Bug: a core crate links old semantic code (LIR, TIR, the old request sum,
/// TypeInterner), so the old and new pipelines stop being separable at M3. Law:
/// the normal-dependency closure of every `hirsel-core-*` crate stays inside the
/// neutral crates below both pipelines.
#[test]
fn coreir_data_crates_depend_only_on_neutral_crates() {
    const NEUTRAL: &[&str] = &[
        "hirsel-core-ids",
        "hirsel-core-layout",
        "hirsel-core-ir",
        "hirsel-core-net",
        "hirsel-intern",
        "hirsel-guard",
    ];
    let deps = |name: &str| -> Vec<String> {
        // Embed the manifest inputs so the law also runs in a hermetic test sandbox.
        let manifest = match name {
            "hirsel-core-ids" => include_str!("../../hirsel-core-ids/Cargo.toml"),
            "hirsel-core-layout" => include_str!("../../hirsel-core-layout/Cargo.toml"),
            "hirsel-core-ir" => include_str!("../Cargo.toml"),
            "hirsel-core-net" => include_str!("../../hirsel-core-net/Cargo.toml"),
            "hirsel-intern" => include_str!("../../hirsel-intern/Cargo.toml"),
            "hirsel-guard" => include_str!("../../hirsel-guard/Cargo.toml"),
            _ => panic!("non-neutral data dependency {name}"),
        };
        let mut in_deps = false;
        let mut out = Vec::new();
        for line in manifest.lines() {
            if line.starts_with('[') {
                in_deps = line.trim() == "[dependencies]";
            } else if in_deps && line.starts_with("hirsel-") {
                out.push(line.split([' ', '=']).next().unwrap().to_owned());
            }
        }
        out
    };
    // The CoreIR data crates (decision 14); front-end crates such as
    // `hirsel-core-syntax` may depend on them, never the other way round.
    let roots: Vec<String> = ["hirsel-core-ids", "hirsel-core-layout", "hirsel-core-ir"]
        .map(String::from)
        .to_vec();
    let mut stack = roots.clone();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        for d in deps(&c) {
            assert!(
                NEUTRAL.contains(&d.as_str()),
                "{c} depends on {d}, outside the neutral crates"
            );
            stack.push(d);
        }
    }
}

/// Bug: a producer other than core's kernels emits `mark` or gives an own row a
/// finalizer, so a user type gets cleanup that bypasses its recipe.
#[test]
fn only_core_marks_slots_and_finalizes_own_rows() {
    let kernel = include_str!("../samples/kernel.core");
    let m = load("kernel", kernel);
    wf::module(&m).expect("core's kernels are well formed");
    for (edits, why) in [
        (
            &[(
                "inst n2 = core@1/deque/push_back",
                "inst n2 = samples@0/deque/push_back",
            )][..],
            "only core's slot kernels emit `mark`",
        ),
        (
            &[
                ("own \"Deque[Res]\" drop f1", "own \"Deque[Res]\" drop f3"),
                (
                    "inst n3 = core@1/deque/pop_front",
                    "inst n3 = samples@0/deque/pop_front",
                ),
            ][..],
            "only core declares a finalizer",
        ),
        // An own row's finalizer runs where nothing can resume a failure, so it may
        // not fail itself (its step count checked) or through what it calls (reverse).
        (
            &[(
                "v20: u64 = wrapping_add v15, v19",
                "v20: u64 = add v15, v19",
            )][..],
            "an own row's finalizer may fail",
        ),
        (
            &[("v6: u64 = wrapping_add v3, v5", "v6: u64 = add v3, v5")][..],
            "an own row's finalizer may fail",
        ),
    ] {
        let mut text = kernel.to_string();
        for (from, to) in edits {
            assert!(text.contains(from));
            text = text.replace(from, to);
        }
        let err = wf::module(&load("kernel", &text)).expect_err(why);
        assert!(err.contains(why), "expected `{why}`, got `{err}`");
    }
}

/// A guard at one call site cannot make a signed-to-unsigned narrow safe at
/// another entry. The negative arm remains reachable with i32::MIN.
#[test]
fn residue_joins_private_inputs_and_keeps_open_entries_unrestricted() {
    let m = load(
        "signed calls",
        "core v1
sig g0 = (i32) -> (u64)
inst n0 = app@1/range/root [] []
inst n1 = app@1/range/guarded [] []
inst n2 = app@1/range/either [] []
fn f0 = n0 g0 {
b0(v0: i32):
  v1: i32 = const 0
  v2: bool = ge v0, v1
  branch v2, b1, b2
b1:
  v3: u64 = call f1 g0 (v0)
  v4: u64 = call f2 g0 (v0)
  return v3
b2:
  v5: u64 = call f2 g0 (v0)
  return v5
}
fn f1 = n1 g0 {
b0(v0: i32):
  v1: u64, v2: bool = try_narrow v0
  return v1
}
fn f2 = n2 g0 {
b0(v0: i32):
  v1: u64, v2: bool = try_narrow v0
  return v1
}
",
    );
    wf::module(&m).unwrap();
    let implied = |roots: &[FuncId]| {
        let mut implied = std::collections::BTreeMap::new();
        residue::report(&m, roots, |row| {
            if row.kind == "narrow" {
                implied.insert(row.function, row.proven);
            }
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
        implied
    };
    let private = implied(&[FuncId(0)]);
    assert!(private[&FuncId(1)]);
    assert!(!private[&FuncId(2)]);
    assert!(!implied(&[FuncId(0), FuncId(1)])[&FuncId(1)]);
}

/// Bug (S02-F1): `wf::Ctx::root` chased `Inst::Pointer` chains before the
/// dominance check with no visited set and no `Debit` charge, so a cyclic
/// pointer chain hung (or grew `path` without bound) in the budgeted verifier,
/// and a long acyclic chain was walked uncharged. Oracle: CoreIR places are
/// acyclic (a pointer's value is defined after the address it is taken from),
/// and every verifier walk answers to the `Debit` depth limit.
#[test]
fn wf_pointer_root_refuses_cycles_and_charges_depth_budget() {
    use crate::decode::{DecodeBudget, DecodeLimit, DecodeLimits};
    use std::time::{Duration, Instant};

    let run_bounded = |name: &'static str, module: Module, depth: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let limits = DecodeLimits {
                bytes: 1 << 20,
                members: usize::MAX,
                slots: usize::MAX,
                depth,
                deadline: Some(Instant::now() + Duration::from_secs(2)),
            };
            let budget = DecodeBudget::new(limits);
            let result = wf::module_with_budget(&module, &budget.debit());
            budget
                .debit()
                .charge_bytes(limits.bytes)
                .expect("all wf scratch is released");
            let _ = tx.send(result);
        });
        rx.recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|_| panic!("{name}: wf::module_with_budget hung past budget"))
    };

    // Self-pointer cycle: a0 = v1, v1 = pointer a0, store a0, v0.
    let self_cycle = load(
        "self-cycle",
        "core v1
sig g0 = (u64) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  addr a0 = v1 : u64
b0(v0: u64):
  v1: ptr(place u64) = pointer a0
  store a0, v0
  return v0
}
",
    );
    assert!(
        matches!(
            run_bounded("self-cycle", self_cycle, 64),
            Err(wf::Error::Invalid(ref msg)) if msg.contains("cyclic pointer base")
        ),
        "self-pointer cycle must be refused as ill-formed"
    );

    // Two-instruction pointer cycle with a byte step (would OOM-grow `path`
    // without cycle detection): a0 = v1 byte v0, a1 = v2, v1 = pointer a1, v2 = pointer a0.
    let two_cycle = load(
        "two-cycle",
        "core v1
type t0 = own \"B\" { x: u64 }
sig g0 = (u64) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  addr a0 = v1 byte v0 : t0
  addr a1 = v2 : t0
  addr a2 = a0 field 0 : u64
b0(v0: u64):
  v1: ptr(place t0) = pointer a1
  v2: ptr(place t0) = pointer a0
  store a2, v0
  return v0
}
",
    );
    assert!(
        matches!(
            run_bounded("two-cycle", two_cycle, 64),
            Err(wf::Error::Invalid(ref msg)) if msg.contains("cyclic pointer base")
        ),
        "two-instruction pointer cycle must be refused as ill-formed"
    );

    // Long acyclic pointer chain past the depth budget: valid under an
    // unlimited budget, refused with DecodeLimit::Depth under a tight budget.
    let chain_len = 24usize;
    let mut text = String::from(
        "core v1\nsig g0 = (u64) -> (u64)\ninst n0 = p@0/m/f [] []\nfn f0 = n0 g0 {\n  slot s0 = u64\n  addr a0 = s0 : u64\n",
    );
    for i in 1..=chain_len {
        text.push_str(&format!("  addr a{i} = v{i} : u64\n"));
    }
    text.push_str("b0(v0: u64):\n  live s0\n  address a0\n");
    for i in 1..=chain_len {
        text.push_str(&format!(
            "  v{i}: ptr(place u64) = pointer a{}\n  address a{i}\n",
            i - 1
        ));
    }
    text.push_str(&format!(
        "  store a{chain_len}, v0\n  dead s0\n  return v0\n}}\n"
    ));
    let long_chain = load("long-chain", &text);
    wf::module(&long_chain).expect("acyclic chain is well-formed without a tight depth cap");
    assert!(
        matches!(
            run_bounded("long-chain", long_chain, 8),
            Err(wf::Error::Limit(DecodeLimit::Depth { used: 9, limit: 8 }))
        ),
        "acyclic chain past depth budget must be refused by the budget"
    );
}

#[test]
fn injected_native_entry_failure_reaches_direct_callers() {
    let mut module = text::parse(
        "core v1
sig g0 = (ptr(token env)) -> ()
inst n0 = store@1/store/teardown_hook [] []
inst n1 = test@0/status/call_hook [] []
fn f0 = n0 g0 {
b0(v0: ptr(token env)):
  return
}
fn f1 = n1 g0 {
b0(v0: ptr(token env)):
  call f0 g0 (v0)
  return
}
",
    )
    .unwrap();
    assert_eq!(
        crate::failure::Failures::new(&module).may_fail,
        [false, false]
    );
    module.store_teardown = true;
    assert_eq!(
        crate::failure::Failures::new(&module).may_fail,
        [true, true]
    );
}

#[test]
fn mechanical_drop_proof_stops_at_handles_and_finalizers() {
    let mut module = text::parse(
        r#"core v1
type t0 = own "List" { items: seq u64 }
type t1 = own "Aggregate" { list: t0, more: array 2 t0 }
type t2 = resource "Finalized" drop f0 { id: u64 }
type t3 = own "FinalizedSequence" { items: seq t2 }
type t4 = own "HeldValue" { handle: held }
type t5 = own "UnknownClosure" { callback: ownfn g1 }
type t6 = own "store@1/store/Db" { items: seq u8 }
sig g0 = (ptr(node t2)) -> ()
sig g1 = (ptr(token env)) -> ()
inst n0 = test@0/status/finalize [] []
fn f0 = n0 g0 {
b0(v0: ptr(node t2)):
  step
  return
}
"#,
    )
    .unwrap();
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let proof = crate::failure::Failures::with_recipes(&module, &recipes, |_| false);
    assert_eq!(
        proof.mechanical_drops,
        [true, true, false, false, false, false, true]
    );
    assert!(proof.may_fail[0]);
    assert!(!proof.drop_is_mechanical(TypeId(7)));
    module.store_teardown = true;
    let proof = crate::failure::Failures::with_recipes(&module, &recipes, |_| false);
    assert!(!proof.drop_is_mechanical(TypeId(6)));
}

#[test]
fn residue_admits_byte_step_into_vector_places() {
    let imports = crate::extent::ViewImports::new();
    for v in Vector::ALL {
        let vec_ty = format!("v{}x{}", v.lanes(), v.lane().name());
        let lane_ty = v.lane().name();
        let last_offset = (v.lanes() - 1) * v.lane().size();
        // Indirect vector loan read lane-by-lane at byte offsets (codec_glue::encode_lanes).
        let loan = format!(
            "core v1\nsig g0 = (&view {vec_ty}) -> ({lane_ty})\ninst n0 = sample@1/vec/lane [] []\nfn f0 = n0 g0 {{\n  addr a0 = v0 : {vec_ty}\n  addr a1 = a0 byte v1 : {lane_ty}\nb0(v0: ptr(place {vec_ty})):\n  address a0\n  v1: u64 = const {last_offset}\n  address a1\n  v2: {lane_ty} = read a1\n  return v2\n}}\n"
        );
        let mut unit = load("vector loan byte step", &loan);
        residue::specialize_unit(&mut unit, &imports);
        let mut closed = load("vector loan byte step", &loan);
        residue::specialize(&mut closed, None);
        // Typed stack slot of every vector shape accepts lane byte steps too.
        let slot = format!(
            "core v1\nsig g0 = (&view {vec_ty}) -> ({lane_ty})\ninst n0 = sample@1/vec/slot_lane [] []\nfn f0 = n0 g0 {{\n  slot s0 = {vec_ty}\n  addr a0 = v0 : {vec_ty}\n  addr a1 = s0 : {vec_ty}\n  addr a2 = s0 byte v2 : {lane_ty}\nb0(v0: ptr(place {vec_ty})):\n  live s0\n  address a0\n  address a1\n  v1: {vec_ty} = read a0\n  store a1, v1\n  v2: u64 = const {last_offset}\n  address a2\n  v3: {lane_ty} = read a2\n  dead s0\n  return v3\n}}\n"
        );
        let mut unit = load("vector slot byte step", &slot);
        residue::specialize_unit(&mut unit, &imports);
        let mut closed = load("vector slot byte step", &slot);
        residue::specialize(&mut closed, None);
    }
    // A second byte step into the extracted scalar lane is still a byte step into a word.
    let nested = load(
        "nested scalar byte step",
        "core v1\nsig g0 = (&view v4xf32) -> (u8)\ninst n0 = sample@1/vec/bad [] []\nfn f0 = n0 g0 {\n  addr a0 = v0 : v4xf32\n  addr a1 = a0 byte v1 : f32\n  addr a2 = a1 byte v1 : u8\nb0(v0: ptr(place v4xf32)):\n  address a0\n  v1: u64 = const 0\n  address a1\n  address a2\n  v2: u8 = read a2\n  return v2\n}\n",
    );
    let err = wf::module(&nested).expect_err("byte step into scalar lane must be refused");
    assert!(err.contains("a2: byte step into a word"), "{err}");
}
