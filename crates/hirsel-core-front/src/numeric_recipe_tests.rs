//! Check recipe decoding and the width selected by the materializer independently of the parser.
use super::*;

#[test]
fn checked_numeric_sites_reject_damage() {
    let (index, modules) = program_inputs(
        "fn unit[F:float]() -> F { 1.0000000596046447753906250001 }\nfn closed()->f32 { unit() }\nfn order[F:float](x:F,y:F)->Order { float.total_order(x,y) }\nfn ord32(x:f32)->Order { order(x,x) }",
    );
    let p = Program::declare(&index, &modules);
    let lower = |name: &str| {
        let f = p
            .fns
            .iter()
            .position(|f| f.path.package_is("app", "1") && f.path.0.name == name)
            .unwrap();
        let mut e = Emitter::new();
        let check = p.check_lower(f, &mut e);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{check:?}"
        );
        (e.module, check)
    };
    let (owner, _) = lower("closed");
    let (source, check) = lower("unit");
    let f = check.function.unwrap();
    let template = check.template.unwrap();
    wf::module(&source).unwrap();
    let call = owner
        .functions
        .iter()
        .find(|f| owner.instances[f.instance.index()].definition.0.name == "unit")
        .unwrap();
    let identity = owner.identity(call.instance);
    let arg = owner.closure(owner.instances[call.instance.index()].arguments[0]);
    let close = |template: &GenericTemplate| materialize(&source, f, template, &identity, &[&arg]);
    let (unit, id) = close(&template).unwrap();
    wf::module(&unit).unwrap();
    assert_eq!(
        eval::run(&unit, id, &[], 1 << 20).outcome,
        eval::Outcome::Returned(vec![0x3f80_0001])
    );
    let (owner, _) = lower("ord32");
    let call = owner
        .functions
        .iter()
        .find(|f| owner.instances[f.instance.index()].definition.0.name == "order")
        .unwrap();
    let (src, check) = lower("order");
    let (ordered, _) = materialize(
        &src,
        check.function.unwrap(),
        &check.template.unwrap(),
        &owner.identity(call.instance),
        &[&arg],
    )
    .unwrap();
    wf::module(&ordered).unwrap();
    for damage in 0..5 {
        let mut bad = template.clone();
        let site = &mut bad.numeric_sites[0];
        match damage {
            0 => site.words[0].0 = hirsel_core_layout::Scalar::Bool,
            1 => {
                site.words.pop();
            }
            2 => site.next_block = u32::MAX,
            3 => site.call = hirsel_core_ir::CallId(u32::MAX),
            _ => bad.numeric_sites.clear(),
        }
        assert!(close(&bad).is_err(), "accepted damaged recipe {damage}");
    }
    let mut damaged = source.clone();
    let body = damaged.functions[f.index()].body.as_mut().unwrap();
    body.calls[template.numeric_sites[0].call.index()].fail =
        Some(hirsel_core_ir::BlockId(u32::MAX));
    assert!(materialize(&damaged, f, &template, &identity, &[&arg]).is_err());

    let mut wrong_kind = arg.clone();
    wrong_kind.rows[0].shape.body = hirsel_core_layout::Body::Variant(vec![]);
    assert!(materialize(&source, f, &template, &identity, &[&wrong_kind]).is_err());

    let mut wrong_row = arg.clone();
    let row = &mut wrong_row.rows[0].shape;
    row.name = "bool".into();
    row.carried = hirsel_core_layout::Carried::Value(Ty::Scalar(hirsel_core_layout::Scalar::Bool));
    assert!(materialize(&source, f, &template, &identity, &[&wrong_row]).is_err());
}
