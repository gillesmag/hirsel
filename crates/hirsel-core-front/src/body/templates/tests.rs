use super::*;
use hirsel_core_ir::wf;
use hirsel_core_layout::Shape;

/// FAIL-11 through materialization: a resource argument's finalizer is its owner's
/// function row, which the generic's own module does not have, at an index of the
/// owner's numbering. The instance's shape must name the owner's finalizer by its
/// instance key; an unbuilt instance, or a row left at the owner's index (another
/// function, or none), loses the finalizer.
#[test]
fn resource_argument_keeps_its_finalizer() {
    let (index, modules) = crate::tests::program_inputs(
        "resource type R { id: u64, d: u64 }\n  drop(t) { let _ = 100 / t.d }\n\
         fn eat[T](take x: T) -> u64 { 5 }\n\
         fn go(d: u64) -> u64 { match R(id: 1, d: d) { Ok(take r) => eat(take r), Error(_) => 0 } }",
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
    // As the driver does: the generic's module holds only its own definition.
    let (mut generic, mut owner) = (Emitter::new(), Emitter::new());
    let mut eat = None;
    for (f, fd) in p.fns.iter().enumerate() {
        if !fd.path.package_is("app", "1") || !matches!(fd.path.0.name.as_str(), "eat" | "go") {
            continue;
        }
        let into = if fd.path.0.name == "eat" {
            &mut generic
        } else {
            &mut owner
        };
        let check = p.check_lower(f, into);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{check:?}"
        );
        if fd.path.0.name == "eat" {
            eat = Some((check.function.unwrap(), check.template.unwrap()));
        }
    }
    let (source, template) = eat.unwrap();
    let mut owner = owner.module;
    let instance = owner
        .instances
        .iter()
        .position(|k| k.definition.0.name == "eat" && !k.arguments.is_empty())
        .unwrap();
    let identity = owner.identity(InstanceId(instance as u32));
    let root = owner.instances[instance].arguments[0];
    // The owner's rows sit one function later than its own numbering would put them.
    owner.functions.insert(0, owner.functions[0].clone());
    for shape in owner.types.iter_mut().map(std::sync::Arc::make_mut) {
        if let Some(f) = &mut shape.finalizer {
            f.0 += 1;
        }
    }
    let finalizer = |m: &Module, ty: TypeId| {
        let f = m.types[ty.index()].finalizer.unwrap();
        m.render_instance(m.functions[f.0 as usize].instance)
    };
    let (module, target) = materialize(
        &generic.module,
        source,
        &template,
        &identity,
        &[&owner.closure(root)],
    )
    .unwrap();
    wf::module(&module).unwrap();
    let key = &module.instances[module.functions[target.index()].instance.index()];
    assert_eq!(
        finalizer(&module, key.arguments[0]),
        finalizer(&owner, root)
    );
}

#[test]
fn logical_and_storage_constants() {
    let (index, modules) = crate::tests::program_inputs("fn heft[T](x: T) -> u64 { 0 }");
    let p = Program::declare(&index, &modules);
    let f = p.fns.iter().position(|f| f.path.0.name == "heft").unwrap();
    let mut emitter = Emitter::new();
    let check = p.check_lower(f, &mut emitter);
    assert!(
        check.refusals.is_empty() && check.gaps.is_empty(),
        "{check:?}"
    );
    let source = check.function.unwrap();
    let mut template = check.template.unwrap();
    let body = emitter.module.functions[source.index()]
        .body
        .as_ref()
        .unwrap();
    let value = body
        .insts
        .iter()
        .find_map(|i| match i {
            Inst::Const { result, bits: 0 }
                if body.values[result.index()] == Ty::Scalar(Scalar::U64) =>
            {
                Some(*result)
            }
            _ => None,
        })
        .unwrap();
    let ty = template.parameters[0].unwrap();
    let shape = Shape {
        presentation: Default::default(),
        name: "Padded".into(),
        repr: LRepr::Own,
        carried: hirsel_core_layout::Carried::Address,
        body: ShapeBody::Record(vec![
            hirsel_core_layout::Field {
                name: "a".into(),
                ty: FieldTy::Scalar(Scalar::U8),
            },
            hirsel_core_layout::Field {
                name: "b".into(),
                ty: FieldTy::Scalar(Scalar::U64),
            },
        ]),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    };
    // This template constant is the producer's size query, independent of any
    // source-level sizeof feature. The record's logical 9 bytes pad to 16.
    for (logical, expected) in [(true, 9), (false, 16)] {
        template.copies = vec![CopySize { value, ty, logical }];
        let owner = Module {
            types: vec![hirsel_core_layout::Row::new(shape.clone())],
            ..Module::default()
        };
        let closure = owner.closure(TypeId(0));
        let identity = Identity {
            definition: p.fns[f].path.clone(),
            dictionaries: vec![],
            closures: vec![closure.hash],
        };
        let (module, target) =
            materialize(&emitter.module, source, &template, &identity, &[&closure]).unwrap();
        let report = hirsel_core_eval::run(&module, target, &[0], u64::MAX);
        assert_eq!(
            report.outcome,
            hirsel_core_eval::Outcome::Returned(vec![expected])
        );
    }

    let empty = Shape {
        presentation: Default::default(),
        name: "Empty".into(),
        repr: LRepr::Own,
        carried: hirsel_core_layout::Carried::Address,
        body: ShapeBody::Record(vec![]),
        finalizer: None,
        clone: None,
        codec: None,
        key_codec: None,
        grant: 0,
        send: false,
        held: None,
    };
    template.copies = vec![CopySize {
        value,
        ty,
        logical: true,
    }];
    let owner = Module {
        types: vec![hirsel_core_layout::Row::new(empty)],
        ..Module::default()
    };
    let closure = owner.closure(TypeId(0));
    let identity = Identity {
        definition: p.fns[f].path.clone(),
        dictionaries: vec![],
        closures: vec![closure.hash],
    };
    let (module, target) =
        materialize(&emitter.module, source, &template, &identity, &[&closure]).unwrap();
    assert_eq!(
        hirsel_core_eval::run(&module, target, &[0], u64::MAX).outcome,
        hirsel_core_eval::Outcome::Returned(vec![0])
    );
}
