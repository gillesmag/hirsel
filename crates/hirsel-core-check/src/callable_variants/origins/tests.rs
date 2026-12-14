use super::*;
#[test]
fn carrier_reassignment_and_mutable_escape_never_bind_the_old_code_word() {
    let text = r#"core v1
sig g0 = () -> ()
sig g1 = (borrow mut(place ptr(fn g0))) -> ()
inst n0 = app@1/main/root [] []
inst n1 = app@1/main/a [] []
inst n2 = app@1/main/b [] []
inst n3 = app@1/main/mutate [] []
fn f0 = n0 g0 {
 slot s0 = ptr(fn g0)
 addr a0 = s0 : ptr(fn g0)
b0:
 v0: ptr(fn g0) = fnref f1
 v1: ptr(fn g0) = fnref f2
 store a0, v0
 v2: ptr(fn g0) = read a0
 return
}
fn f1 = n1 g0 extern
fn f2 = n2 g0 extern
fn f3 = n3 g1 extern
"#;
    let origin = |m: &Module| {
        let recipes = hirsel_core_layout::compute(&m.types).unwrap();
        let f = &m.functions[0];
        let b = f.body.as_ref().unwrap();
        Origins::new(m, &recipes, &m.signatures[f.signature.index()], b).value(ValueId(2))
    };
    let mut m = hirsel_core_ir::text::parse(text).unwrap();
    assert_eq!(origin(&m), Some(Origin::Function(FuncId(1))));
    m.functions[0].body.as_mut().unwrap().insts.insert(
        3,
        Inst::Store {
            address: AddressId(0),
            value: ValueId(1),
        },
    );
    assert_ne!(origin(&m), Some(Origin::Function(FuncId(1))));
    m.functions[0].body.as_mut().unwrap().insts.remove(3);
    let Param::Borrow {
        pt,
        loan: Loan::Mut,
    } = m.signatures[1].params[0]
    else {
        panic!("expected a mutable pointer loan");
    };
    let b = m.functions[0].body.as_mut().unwrap();
    let v = ValueId(b.values.len() as u32);
    b.values.push(Ty::Ptr(pt));
    b.insts.insert(
        3,
        Inst::Pointer {
            result: v,
            address: AddressId(0),
        },
    );
    let args = PoolRange::push(&mut b.pools.args, [Arg::Value(v)]);
    b.calls.push(CallSite {
        callee: Callee::Direct(FuncId(3)),
        signature: SigId(1),
        args,
        results: PoolRange::EMPTY,
        fail: None,
        cold: false,
    });
    b.insts.insert(4, Inst::Call { call: CallId(0) });
    assert_eq!(origin(&m), None);
}
