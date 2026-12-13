use super::*;
use hirsel_core_ir::{BlockId, Static, text};
use hirsel_core_layout::FuncRef;

#[test]
fn ordered_join_resolves_forward_declarations_and_keeps_encounter_ordinals() {
    // Each unit reads one shared literal at its own alignment.
    fn unit(name: &str, callee: &str, value: u64, align: u32) -> Module {
        let ir = format!(
            r#"core v1
type t0 = own "Word" value u64 {{ 0: u64 }}
static d0 = align {align} hex 6f6e6520736861726564206c69746572616c
pointee p0 = static d0
sig g0 = () -> (u64)
inst n0 = app@1/main/{name} [] []
inst n1 = app@1/main/{callee} [] []
fn f0 = n0 g0 {{
b0:
    v1: ptr p0 = static d0
    v0: u64 = const {value}
    return v0
}}
fn f1 = n1 g0 {{
b0:
    v0: u64 = const 0
    return v0
}}
"#
        );
        let mut m = text::parse(&ir).unwrap();
        m.functions[1].body = None;
        m
    }

    fn join(modules: &[Module], originals: usize) -> Result<(Module, FuncId), NativeStop> {
        let identities = modules
            .iter()
            .take(originals)
            .map(|module| module.identity(module.functions[0].instance))
            .collect::<Vec<_>>();
        let mut staged = OrderedUnits::new(tempfile::tempfile().unwrap(), modules.len());
        // Physical pack order differs from semantic encounter order.
        for (index, module) in modules.iter().cloned().enumerate().rev() {
            staged.insert(index, module)?;
        }
        staged.join(&identities[0], &identities)
    }

    let before = unit("zeta", "alpha", 1, 1);
    let mut alpha = unit("alpha", "other", 2, 8);
    let mut last = unit("omega", "other", 3, 2);
    std::sync::Arc::make_mut(&mut alpha.types[0]).codec = Some(FuncRef(0));
    std::sync::Arc::make_mut(&mut last.types[0]).key_codec = Some(FuncRef(0));
    let body = alpha.functions[0].body.as_mut().unwrap();
    body.parked_returns.insert(BlockId(0));
    body.debug.statements.push(hirsel_core_ir::Anchor {
        item: hirsel_core_ir::ItemId(0),
        start: 5,
        end: 9,
    });
    alpha
        .items
        .push(DefPath::from_full("app@1/main/alpha").unwrap());

    let private = ContentHash::of_bytes(b"private alpha code");
    let mut variant = alpha.clone();
    variant.code_variants.insert(FuncId(0), private);
    let (joined, root) = join(&[before.clone(), alpha.clone(), last, variant], 3).unwrap();
    assert_eq!(joined.code_variants.get(&FuncId(4)), Some(&private));

    let names = joined
        .functions
        .iter()
        .map(|f| {
            joined.instances[f.instance.index()]
                .definition
                .0
                .name
                .as_str()
        })
        .collect::<Vec<_>>();
    assert_eq!(names, ["zeta", "alpha", "other", "omega", "alpha"]);
    assert_eq!(root, FuncId(0));
    assert!(joined.functions[2].body.is_none());
    let resolved = joined.functions[1].body.as_ref().unwrap();
    assert!(resolved.parked_returns.contains(&BlockId(0)));
    assert_eq!(
        resolved.debug.statements,
        alpha.functions[0].body.as_ref().unwrap().debug.statements,
    );
    assert_eq!(joined.types[0].codec, Some(FuncRef(1)));
    assert_eq!(joined.types[0].key_codec, Some(FuncRef(3)));
    assert_eq!(
        joined.statics,
        [Static::Bytes {
            align: 8,
            bytes: b"one shared literal".to_vec(),
        }],
    );

    let mut conflict = alpha.clone();
    conflict.signatures[0].never = true;
    for conflict in [conflict, unit("alpha", "other", 4, 8)] {
        let error = join(&[before.clone(), alpha.clone(), conflict], 3).unwrap_err();
        assert!(
            matches!(error, NativeStop::Emit { ref message, .. }
                     if message.contains("conflicting code identity")),
            "{error}",
        );
    }
}

#[test]
fn ordered_join_refuses_a_damaged_or_truncated_frame() {
    use std::os::unix::fs::FileExt;

    let module = text::parse(
        r#"core v1
sig g0 = () -> (u64)
inst n0 = app@1/main/main [] []
fn f0 = n0 g0 {
b0:
    v0: u64 = const 17
    return v0
}
"#,
    )
    .unwrap();
    let identity = module.identity(module.functions[0].instance);
    for truncate in [false, true] {
        let file = tempfile::tempfile().unwrap();
        let other = file.try_clone().unwrap();
        let mut prepared = OrderedUnits::new(file, 1);
        prepared.insert(0, module.clone()).unwrap();
        let len = other.metadata().unwrap().len();
        if truncate {
            other.set_len(len - 1).unwrap();
        } else {
            let mut last = [0];
            other.read_exact_at(&mut last, len - 1).unwrap();
            last[0] ^= 1;
            other.write_all_at(&last, len - 1).unwrap();
        }
        let error = prepared
            .join(&identity, std::slice::from_ref(&identity))
            .unwrap_err();
        let expected = if truncate {
            std::io::ErrorKind::UnexpectedEof
        } else {
            std::io::ErrorKind::InvalidData
        };
        assert!(
            matches!(error, NativeStop::Input(ref error) if error.kind() == expected),
            "{error}",
        );
    }
}

/// Regression for `specialize input: g844: static pointee p678 is not allowed in a
/// signature` (`//:mixed-place-llvm-starter`, `//:hirsel-starter-module-*`):
/// specialization drops the body no call reaches, here one that fails with a
/// literal, and the join kept every row of its unit, so the dropped body's
/// `rt.static_string` signature stayed as a row no call uses, naming its literal's
/// static pointee. The join keeps the rows its live bodies name and what those name:
/// the signature, both pointees it names and the static go, and the live body's
/// literal is renumbered to the one static left.
#[test]
fn a_join_keeps_only_the_rows_its_live_bodies_name() {
    let module = text::parse(
        r#"core v1
static d0 = align 1 hex 64656164
static d1 = align 1 hex 6b657074
pointee p0 = static d0
pointee p1 = static d1
pointee p2 = storage seq u8
sig g0 = () -> (u64)
sig g1 = (borrow view p0, u64) -> (own p2, u64)
inst n0 = app@1/main/main [] []
inst n1 = app@1/main/unreached [] []
fn f0 = n0 g0 {
b0:
    v0: ptr p1 = static d1
    v1: u64 = const 4
    return v1
}
fn f1 = n1 g0 {
b0:
    v0: ptr p0 = static d0
    v1: u64 = const 4
    v2: ptr p2, v3: u64 = call rt.static_string g1 (v0, v1)
    return v3
}
"#,
    )
    .unwrap();
    let identity = module.identity(module.functions[0].instance);
    let reached = std::slice::from_ref(&identity);
    let mut units = OrderedUnits::new(tempfile::tempfile().unwrap(), 1);
    units.insert(0, module).unwrap();
    units
        .specialize(
            reached,
            Roots::Entry(&identity.definition),
            crate::InstanceLimit::fixed(64),
            |_| Ok((FuncId(0), ContentHash::default(), false)),
        )
        .unwrap();
    let (joined, root) = units.join(&identity, reached).unwrap();

    hirsel_core_ir::wf::module(&joined).unwrap();
    assert!(
        joined.functions[1].body.is_none(),
        "the unreached body is dropped"
    );
    assert_eq!(
        joined.statics,
        [Static::Bytes {
            align: 1,
            bytes: b"kept".to_vec(),
        }],
    );
    assert_eq!(
        joined.pointees,
        [hirsel_core_ir::Pointee::Static(hirsel_core_ir::StaticId(0))],
    );
    assert_eq!(
        joined.signatures.len(),
        1,
        "only the functions' signature is named"
    );
    let body = joined.functions[root.index()].body.as_ref().unwrap();
    assert_eq!(
        body.values[0],
        hirsel_core_ir::Ty::Ptr(hirsel_core_layout::PtRef(0))
    );
    assert!(matches!(
        body.insts[0],
        hirsel_core_ir::Inst::ReadStatic {
            data: hirsel_core_ir::StaticId(0),
            ..
        },
    ));
}

#[test]
fn packed_join_batches_preserve_ordinals_across_workers_and_frame_errors() {
    use std::os::unix::fs::FileExt;
    let modules: Vec<_> = (0..130).map(|i| text::parse(&format!(
        "core v1\nsig g0 = () -> (u64)\ninst n0 = app@1/main/f{i} [] []\nfn f0 = n0 g0 {{\nb0:\n v0: u64 = const {i}\n return v0\n}}\n"
    )).unwrap()).collect();
    let reached: Vec<_> = modules
        .iter()
        .map(|m| m.identity(m.functions[0].instance))
        .collect();
    let join = |width, corrupt| {
        let file = tempfile::tempfile().unwrap();
        let mut units = OrderedUnits::new(file.try_clone().unwrap(), modules.len());
        for (i, module) in modules.iter().enumerate().rev() {
            units.insert(i, module.clone()).unwrap();
        }
        if corrupt {
            let mut first = [0];
            file.read_exact_at(&mut first, 0).unwrap();
            first[0] ^= 1;
            file.write_all_at(&first, 0).unwrap();
        }
        units.join_with_width(&reached[71], &reached, width)
    };
    let (serial, root) = join(1, false).unwrap();
    let (parallel, other) = join(2, false).unwrap();
    assert_eq!(root, other);
    assert_eq!(serial.functions, parallel.functions);
    assert_eq!(serial.instances, parallel.instances);
    assert!(
        matches!(join(2, true), Err(NativeStop::Input(e)) if e.kind() == std::io::ErrorKind::InvalidData)
    );
}
