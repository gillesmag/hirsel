//! Which slots a variant keeps in its record, and where.

use super::*;

/// The slots a variant keeps in its record: each one whose bytes or address
/// may be needed after one of its sites. A slot is needed at a site when
/// - its address leaves what provenance follows (`SlotFacts::escapes`);
/// - the site's own call uses it, since the callee is given the address again
///   at every resume;
/// - a value that may point into it is live after the site, since a pointer
///   kept across the wait must still reach the same bytes; or
/// - a use of it is reachable from the site, on a terminator or failure edge,
///   with no `StorageLive` or `StorageDead` of it between. Neither ends a need
///   that a marker does not reach: a `StorageLive` begins the slot unwritten,
///   and no use follows a `StorageDead` without one (crate docs, "Values, slots
///   and addresses").
///
/// Every other slot stays a frame slot of the variant, with its markers, so
/// the engine can still promote or share it.
pub(super) fn homed_slots(
    b: &Body,
    signatures: &[Signature],
    sites: &BTreeSet<usize>,
    live: &BTreeMap<usize, Set>,
) -> Vec<bool> {
    let facts = crate::extent::slot_facts(b, signatures);
    let k = b.slots.len();
    let words = k.div_ceil(64).max(1);
    let mut used: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    for (s, points) in facts.uses.iter().enumerate() {
        for &p in points {
            used.entry(p).or_default().push(s);
        }
    }
    let gen_at = |now: &mut Set, bi: usize, j: usize| {
        for &s in used.get(&(bi as u32, j as u32)).into_iter().flatten() {
            put(now, s);
        }
    };
    let n = b.blocks.len();
    let mut live_in: Vec<Set> = vec![vec![0; words]; n];
    let mut homed = facts.escapes.clone();
    let pass = |live_in: &mut Vec<Set>, homed: &mut Vec<bool>, record: bool| -> bool {
        let mut changed = false;
        for bi in (0..n).rev() {
            let mut now = vec![0; words];
            for t in successors(b, bi) {
                join(&mut now, &live_in[t]);
            }
            let range = b.blocks[bi].insts;
            let first = range.start as usize;
            let insts = range.get(&b.insts).unwrap_or_default();
            gen_at(&mut now, bi, insts.len());
            for (j, inst) in insts.iter().enumerate().rev() {
                match *inst {
                    Inst::StorageLive { slot } | Inst::StorageDead { slot } => {
                        cut(&mut now, slot.index())
                    }
                    _ => gen_at(&mut now, bi, j),
                }
                if let Some(f) = inst.fail(b) {
                    join(&mut now, &live_in[f.index()]);
                }
                if record && sites.contains(&(first + j)) {
                    // `now` holds what the site uses, what follows it, and what
                    // its failure continues with.
                    for (s, h) in homed.iter_mut().enumerate() {
                        *h |= has(&now, s);
                    }
                }
            }
            if now != live_in[bi] {
                live_in[bi] = now;
                changed = true;
            }
        }
        changed
    };
    while pass(&mut live_in, &mut homed, false) {}
    pass(&mut live_in, &mut homed, true);
    let nv = b.values.len();
    for set in live.values() {
        for v in (0..nv).filter(|&v| has(set, v)) {
            for &s in &facts.from[v] {
                homed[s as usize] = true;
            }
        }
    }
    homed
}

/// Places `slots` (slot, size, align) at or after `base`, so two slots share
/// bytes only when no point needs both ([`crate::extent::slot_conflicts`]) (rustc's generator
/// layout). First fit, largest first, ties in slot order: the same body
/// always gives the same layout. Returns (slot, offset, end) per slot.
pub(super) fn place(
    b: &Body,
    signatures: &[Signature],
    base: u64,
    slots: &[(usize, u64, u64)],
) -> Vec<(usize, u64, u64)> {
    let ids: Vec<usize> = slots.iter().map(|p| p.0).collect();
    let conflicts = crate::extent::slot_conflicts(b, signatures, &ids);
    let mut order: Vec<usize> = (0..slots.len()).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(slots[i].1), i));
    let mut placed: Vec<(usize, u64, u64)> = vec![];
    for i in order {
        let (_, size, align) = slots[i];
        let mut off = round(base, align);
        // Move past the conflicting slot that overlaps furthest, until none does.
        while let Some(end) = placed
            .iter()
            .filter(|&&(j, o, e)| conflicts[i][j] && off < e && o < off + size.max(1))
            .map(|p| p.2)
            .max()
        {
            off = round(end, align);
        }
        placed.push((i, off, off + size));
    }
    placed
        .into_iter()
        .map(|(i, off, end)| (slots[i].0, off, end))
        .collect()
}

#[cfg(test)]
#[test]
fn projected_call_result_keeps_anchor_homed_over_join() {
    let source = r#"core v1
type t0 = own "Row" { first: u64, rest: array 511 u64 }
type t1 = own "Page" { row: t0 }
type t2 = own "Reply" { n: u64 }
sig g0 = (ptr, u64) -> (u64)
sig g1 = (&view t1) -> (ptr)
sig g2 = (ptr, &mut t2) -> (u8, ptr)
inst n0 = p@0/m/read [] []
inst n1 = p@0/m/row [] []
fn f0 = n0 g0 {
  slot s0 = t1
  slot s1 = t2
  addr a0 = s0 : t1
  addr a1 = a0 field 0 : t0
  addr a2 = a1 field 0 : u64
  addr a3 = s1 : t2
  addr a4 = v2 : t0
  addr a5 = a4 field 0 : u64
b0(v0: ptr, v1: u64):
  live s0
  address a0
  address a1
  address a2
  store a2, v1
  v2: ptr = call f1 g1 (&a0)
  live s1
  address a3
  v3: u8, v4: ptr = call rt.join[t2] g2 (v0, &a3)
  address a4
  address a5
  v5: u64 = read a5
  dead s1
  dead s0
  return v5
}
fn f1 = n1 g1 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 : t0
b0(v0: ptr):
  address a0
  address a1
  v1: ptr = pointer a1
  return v1
}
"#;
    let mut module = crate::text::parse(source).unwrap();
    crate::wf::module(&module).unwrap();
    module.signatures[1].anchors.push(0);
    let body = module.functions[0].body.as_ref().unwrap();
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let no = [false; 2];
    let transfers = BTreeSet::new();
    let calls = sites::Calling {
        ok: &no,
        owned: &no,
        transfers: &transfers,
    };
    let waits = sites::sites_of(body, calls, true);
    let plan = shape(
        &module,
        &recipes,
        body,
        &module.signatures[0],
        waits,
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(
        plan.slot_at[0].is_some(),
        "projected 4096-byte page lost at join: slot homes {:?}, pointer spill {} bytes",
        plan.slot_at,
        plan.sizes.demoted
    );
    // Suppose the field address is formed before joining and read after it.
    let early = source.replace(
        "  v3: u8, v4: ptr = call rt.join[t2] g2 (v0, &a3)\n  address a4\n  address a5",
        "  address a4\n  address a5\n  v3: u8, v4: ptr = call rt.join[t2] g2 (v0, &a3)",
    );
    let value = early
        .replace(
            "sig g1 = (&view t1) -> (ptr)",
            "sig g1 = (&view t1) -> () dest view t0 in (0)",
        )
        .replace("  slot s1 = t2", "  slot s1 = t2\n  slot s2 = t0")
        .replace(
            "  addr a5 = a4 field 0 : u64",
            "  addr a5 = a4 field 0 : u64\n  addr a6 = s2 : t0",
        )
        .replace(
            "  v2: ptr = call f1 g1 (&a0)",
            "  live s2\n  address a6\n  call f1 g1 (&a6, &a0)\n  v2: ptr = pointer a6",
        )
        .replace(
            "addr a1 = a0 field 0 : t0\nb0",
            "addr a1 = a0 field 0 : t0\n  addr a2 = v2 : t0\nb0",
        )
        .replace("b0(v0: ptr):", "b0(v2: ptr, v0: ptr):")
        .replace(
            "  v1: ptr = pointer a1\n  return v1",
            "  address a2\n  v1: u64 = held_size t0\n  copy a2, a1, v1\n  return",
        );
    for (label, source) in [("value", value), ("address", early)] {
        let mut m = crate::text::parse(&source).unwrap();
        crate::wf::module(&m).unwrap();
        if label == "address" {
            m.signatures[1].anchors.push(0);
        }
        let body = m.functions[0].body.as_ref().unwrap();
        let waits = sites::sites_of(body, calls, true);
        let layout = shape(
            &m,
            &recipes,
            body,
            &m.signatures[0],
            waits,
            &BTreeMap::new(),
        );
        eprintln!(
            "{label}: {:?}",
            layout.as_ref().map(|l| (&l.slot_at, l.sizes.demoted))
        );
        assert!(layout.is_ok(), "{label}: {layout:?}");
    }
}

#[cfg(test)]
#[test]
fn joined_row_has_two_live_anchor_candidates() {
    let mut module = crate::text::parse(
        r#"core v1
type t0 = own "Row" { first: u64, rest: array 511 u64 }
type t1 = own "Page" { row: t0 }
type t2 = own "Reply" { n: u64 }
sig g0 = (ptr, u64, bool) -> (u64)
sig g1 = (&view t1) -> (ptr)
sig g2 = (ptr, &mut t2) -> (u8, ptr)
inst n0 = p@0/m/read [] []
inst n1 = p@0/m/row [] []
fn f0 = n0 g0 {
  slot s0 = t1
  slot s1 = t1
  slot s2 = t2
  addr a0 = s0 : t1
  addr a1 = a0 field 0 : t0
  addr a2 = a1 field 0 : u64
  addr a3 = s1 : t1
  addr a4 = a3 field 0 : t0
  addr a5 = a4 field 0 : u64
  addr a6 = s2 : t2
  addr a7 = v6 : t0
  addr a8 = a7 field 0 : u64
b0(v0: ptr, v1: u64, v2: bool):
  live s0
  address a0
  address a1
  address a2
  store a2, v1
  live s1
  address a3
  address a4
  address a5
  v3: u64 = const 7
  store a5, v3
  branch v2, b1, b2
b1:
  v4: ptr = call f1 g1 (&a0)
  jump b3(v4)
b2:
  v5: ptr = call f1 g1 (&a3)
  jump b3(v5)
b3(v6: ptr):
  address a7
  address a8
  live s2
  address a6
  v7: u8, v8: ptr = call rt.join[t2] g2 (v0, &a6)
  v9: u64 = read a8
  dead s2
  dead s1
  dead s0
  return v9
}
fn f1 = n1 g1 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 : t0
b0(v0: ptr):
  address a0
  address a1
  v1: ptr = pointer a1
  return v1
}
"#,
    )
    .unwrap();
    crate::wf::module(&module).unwrap();
    module.signatures[1].anchors.push(0);
    let b = module.functions[0].body.as_ref().unwrap();
    let sites: BTreeSet<_> = b
        .insts
        .iter()
        .enumerate()
        .filter_map(|(k, i)| {
            let Inst::Call { call } = i else { return None };
            matches!(
                b.calls[call.index()].callee,
                Callee::Runtime(RtOp::Join { .. })
            )
            .then_some(k)
        })
        .collect();
    let live = live_after(b, &sites);
    let address = b.values.len() + 8;
    assert!(live.values().any(|s| has(s, address)));
    let homes = homed_slots(b, &module.signatures, &sites, &live);
    assert!(
        homes[0] && homes[1],
        "either branch's page can be read after the join"
    );
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let ok = [false; 2];
    let transfers = BTreeSet::new();
    let calling = sites::Calling {
        ok: &ok,
        owned: &ok,
        transfers: &transfers,
    };
    let waits = sites::sites_of(b, calling, true);
    let sig = &module.signatures[0];
    let mut plan = shape(&module, &recipes, b, sig, waits, &BTreeMap::new()).unwrap();
    plan.slot_at[1] = None;
    assert_eq!(
        projected::verify(&module, b, sig, &plan, &BTreeMap::new(), None),
        Err(Refusal::LiveAddress),
        "the selected pointer can still name the second page"
    );
}

#[cfg(test)]
#[test]
fn child_reads_row_homed_by_its_returnable_caller() {
    let mut module = crate::text::parse(
        r#"core v1
type t0 = own "Row" { first: u64, rest: array 511 u64 }
type t1 = own "Page" { row: t0 }
type t2 = own "Reply" { n: u64 }
sig g0 = (ptr, u64) -> (u64)
sig g1 = (&view t1, ptr) -> (u64)
sig g2 = (&view t1) -> (ptr)
sig g3 = (ptr, &mut t2) -> (u8, ptr)
inst n0 = p@0/m/parent [] []
inst n1 = p@0/m/child [] []
inst n2 = p@0/m/row [] []
fn f0 = n0 g0 {
  slot s0 = t1
  addr a0 = s0 : t1
  addr a1 = a0 field 0 : t0
  addr a2 = a1 field 0 : u64
b0(v0: ptr, v1: u64):
  live s0
  address a0
  address a1
  address a2
  store a2, v1
  v2: u64 = call f1 g1 (&a0, v0)
  dead s0
  return v2
}
fn f1 = n1 g1 {
  slot s0 = t2
  addr a0 = v0 : t1
  addr a1 = s0 : t2
  addr a2 = v2 : t0
  addr a3 = a2 field 0 : u64
b0(v0: ptr, v1: ptr):
  address a0
  v2: ptr = call f2 g2 (&a0)
  live s0
  address a1
  v3: u8, v4: ptr = call rt.join[t2] g3 (v1, &a1)
  address a2
  address a3
  v5: u64 = read a3
  dead s0
  return v5
}
fn f2 = n2 g2 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 : t0
b0(v0: ptr):
  address a0
  address a1
  v1: ptr = pointer a1
  return v1
}
"#,
    )
    .unwrap();
    crate::wf::module(&module).unwrap();
    // The accessor returns Page.row from its sole view formal.
    module.signatures[2].anchors.push(0);
    let recipes = hirsel_core_layout::compute(&module.types).unwrap();
    let transfers = BTreeSet::new();
    let ok = [true, true, false];
    let calling = sites::Calling {
        ok: &ok,
        owned: &ok,
        transfers: &transfers,
    };
    let child = module.functions[1].body.as_ref().unwrap();
    let waits = sites::sites_of(child, calling, true);
    let live = live_after(child, &waits.keys().copied().collect());
    assert!(live.values().any(|set| has(set, 2)));
    let c = shape(
        &module,
        &recipes,
        child,
        &module.signatures[1],
        waits,
        &BTreeMap::new(),
    )
    .unwrap();
    // A task root cannot discharge this: its caller's frame is another task's.
    assert_eq!(
        c.required,
        BTreeSet::from([projected::Borrow {
            formal: 0,
            indirect: false
        }])
    );
    let parent = module.functions[0].body.as_ref().unwrap();
    let sites = sites::sites_of(parent, calling, true);
    assert!(sites.values().any(|s| *s == Site::Callee(FuncId(1))));
    let p = shape(
        &module,
        &recipes,
        parent,
        &module.signatures[0],
        sites,
        &BTreeMap::from([(1, c.clone())]),
    )
    .unwrap();
    let page = p.slot_at[0].expect("parent's argument needs a home at its child call");
    let child_area = CHILD..CHILD + c.area;
    eprintln!(
        "child area {child_area:?}; parent Page {page}..{}; parent record {} bytes; child reply {:?}; live row spill {} bytes",
        page + 4096,
        p.area,
        c.slot_at,
        c.sizes.demoted
    );
    assert!(page >= child_area.end && page + 4096 <= p.area);
    let mut missing_parent = p;
    missing_parent.slot_at[0] = None;
    assert_eq!(
        projected::verify(
            &module,
            parent,
            &module.signatures[0],
            &missing_parent,
            &BTreeMap::from([(1, c)]),
            None
        ),
        Err(Refusal::LiveAddress),
        "the child spill cannot outlive its parent's unhomed slot"
    );
}

/// A row of an image constant is pinned by the generation of the activation
/// that evaluates its `static`. A pointer that arrives from elsewhere names
/// another generation's row, even at the same static ordinal.
#[cfg(test)]
#[test]
fn joined_image_row_needs_this_activations_generation() {
    let source = r#"core v1
type t0 = own "Row" { a: u64, b: u64, c: u64 }
type t1 = own "Page" { row: t0 }
type t2 = own "Reply" { n: u64 }
static d0 = aggregate t1 [[1, 2, 3]]
sig g0 = (ptr, ptr, bool) -> (u64)
sig g1 = (&view t1) -> (ptr)
sig g2 = (ptr, &mut t2) -> (u8, ptr)
inst n0 = p@0/m/read [] []
inst n1 = p@0/m/row [] []
fn f0 = n0 g0 {
  slot s0 = t2
  addr a0 = v3 : t1
  addr a1 = v5 : t1
  addr a2 = s0 : t2
  addr a3 = v7 : t0
  addr a4 = a3 field 0 : u64
b0(v0: ptr, v1: ptr, v2: bool):
  branch v2, b1, b2
b1:
  v3: ptr = static d0
  address a0
  v4: ptr = call f1 g1 (&a0)
  jump b3(v4)
b2:
  v5: ptr = static d0
  address a1
  v6: ptr = call f1 g1 (&a1)
  jump b3(v6)
b3(v7: ptr):
  live s0
  address a2
  v8: u8, v9: ptr = call rt.join[t2] g2 (v0, &a2)
  address a3
  address a4
  v10: u64 = read a4
  dead s0
  return v10
}
fn f1 = n1 g1 {
  addr a0 = v0 : t1
  addr a1 = a0 field 0 : t0
b0(v0: ptr):
  address a0
  address a1
  v1: ptr = pointer a1
  return v1
}
"#;
    let other_generation = source.replace("addr a1 = v5 : t1", "addr a1 = v1 : t1");
    for (source, expected) in [
        (source, None),
        (&*other_generation, Some(Refusal::LiveAddress)),
    ] {
        let mut module = crate::text::parse(source).unwrap();
        crate::wf::module(&module).unwrap();
        module.signatures[1].anchors.push(0);
        let b = module.functions[0].body.as_ref().unwrap();
        let recipes = hirsel_core_layout::compute(&module.types).unwrap();
        let no = [false; 2];
        let transfers = BTreeSet::new();
        let calling = sites::Calling {
            ok: &no,
            owned: &no,
            transfers: &transfers,
        };
        let waits = sites::sites_of(b, calling, true);
        let plan = shape(
            &module,
            &recipes,
            b,
            &module.signatures[0],
            waits,
            &BTreeMap::new(),
        );
        assert_eq!(
            plan.err(),
            expected,
            "the selected pointer can name the other arm's row"
        );
    }
}
