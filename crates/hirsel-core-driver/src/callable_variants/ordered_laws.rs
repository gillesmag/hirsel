use super::*;
use hirsel_core_ir::{BlockId, Static, text};
use hirsel_core_layout::FuncRef;

#[test]
fn ordered_join_resolves_forward_declarations_and_keeps_encounter_ordinals() {
    fn unit(name: &str, callee: &str, value: u64) -> Module {
        let ir = format!(
            r#"core v1
type t0 = own "Word" value u64 {{ 0: u64 }}
sig g0 = () -> (u64)
inst n0 = app@1/main/{name} [] []
inst n1 = app@1/main/{callee} [] []
fn f0 = n0 g0 {{
b0:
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

    let mut before = unit("zeta", "alpha", 1);
    let mut alpha = unit("alpha", "other", 2);
    let mut last = unit("omega", "other", 3);
    for (m, align) in [(&mut before, 1), (&mut alpha, 8), (&mut last, 2)] {
        m.statics.push(Static::Bytes {
            align,
            bytes: b"one shared literal".to_vec(),
        });
    }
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
    for conflict in [conflict, unit("alpha", "other", 4)] {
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
