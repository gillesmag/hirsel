use super::*;
use hirsel_core_ir::wf;
use hirsel_core_layout::Shape;

#[test]
fn resource_argument_keeps_its_finalizer() {
    let (index, modules) = crate::tests::program_inputs(
        "resource type R { id: u64, d: u64 }\n  drop(t) { let _ = 100 / t.d }\n\
         fn eat[T](take x: T) -> u64 { 5 }\n\
         fn go(d: u64) -> u64 { match R(id: 1, d: d) { Ok(take r) => eat(take r), Error(_) => 0 } }",
    );
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);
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

#[test]
fn materialize_installs_codec_on_preexisting_row() {
    let source = r#"
        fn decode_any[A: codec](raw: Bytes) -> Result[A, std.codec.DecodeError] {
            let c: std.codec.Codec[A] = std.codec.of()
            std.codec.decode(c, raw)
        }
        fn recorded[R: codec, E: codec](raw: Bytes) -> Result[Result[R, E], std.codec.DecodeError] {
            // Ensure closed `Result[(), ()]` already exists in this template's module
            // with `codec: None` before `Result[R, E]` is substituted at `((), ())`.
            let _seed: Result[(), ()] = Ok(())
            decode_any(raw)
        }
        fn key_any[K: key](x: K) -> Bytes {
            let k: std.codec.Key[K] = std.codec.key_of()
            let mut out: Bytes = list.new()
            std.codec.encode_key(k, mut out, x)
            take out
        }
        fn encode_pair[A: key, B: key](take a: A, take b: B) -> Bytes {
            let _seed: (u64, u64) = (0u64, 0u64)
            key_any((take a, take b))
        }
        fn caller(raw: Bytes) -> Result[Result[(), ()], std.codec.DecodeError] {
            let _ = encode_pair(1u64, 2u64)
            recorded(raw)
        }
    "#;
    let (index, modules) = crate::tests::inputs_with_std(source, "main");
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);

    let lower_one = |name: &str| {
        let f = p
            .fns
            .iter()
            .position(|f| f.path.package_is("app", "1") && f.path.0.name == name)
            .unwrap();
        let mut emitter = Emitter::new();
        let check = p.check_lower(f, &mut emitter);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{name}: {check:?}"
        );
        (emitter.module, check.function.unwrap(), check.template)
    };
    let (decode_mod, decode_fn, decode_tpl) = lower_one("decode_any");
    let (recorded_mod, recorded_fn, recorded_tpl) = lower_one("recorded");
    let (key_mod, key_fn, key_tpl) = lower_one("key_any");
    let (pair_mod, pair_fn, pair_tpl) = lower_one("encode_pair");
    let (caller_mod, _, _) = lower_one("caller");

    let rec_inst = caller_mod
        .instances
        .iter()
        .position(|k| k.definition.0.name == "recorded" && !k.arguments.is_empty())
        .unwrap();
    let rec_key = &caller_mod.instances[rec_inst];
    let rec_args: Vec<_> = rec_key
        .arguments
        .iter()
        .enumerate()
        .map(|(i, &ty)| {
            caller_mod.closure_with_kind(ty, caller_mod.instance_arg_closure_kind(rec_key, i))
        })
        .collect();
    let rec_refs: Vec<_> = rec_args.iter().collect();
    let (rec_mat, _) = materialize(
        &recorded_mod,
        recorded_fn,
        recorded_tpl.as_ref().unwrap(),
        &caller_mod.identity(InstanceId(rec_inst as u32)),
        &rec_refs,
    )
    .unwrap();
    wf::module(&rec_mat).unwrap();

    let dec_inst = rec_mat
        .instances
        .iter()
        .position(|k| {
            k.definition.0.name == "decode_any"
                && !k.arguments.is_empty()
                && k.arguments
                    .iter()
                    .all(|a| !rec_mat.types[a.index()].name.contains('$'))
        })
        .unwrap();
    let dec_key = &rec_mat.instances[dec_inst];
    let dec_arg = rec_mat.closure_with_kind(
        dec_key.arguments[0],
        rec_mat.instance_arg_closure_kind(dec_key, 0),
    );
    let (dec_mat, _) = materialize(
        &decode_mod,
        decode_fn,
        decode_tpl.as_ref().unwrap(),
        &rec_mat.identity(InstanceId(dec_inst as u32)),
        &[&dec_arg],
    )
    .expect("Result[(), ()] must keep its codec maker when pre-existing in module");
    wf::module(&dec_mat).unwrap();

    let pair_inst = caller_mod
        .instances
        .iter()
        .position(|k| k.definition.0.name == "encode_pair" && !k.arguments.is_empty())
        .unwrap();
    let pair_key = &caller_mod.instances[pair_inst];
    let pair_args: Vec<_> = pair_key
        .arguments
        .iter()
        .enumerate()
        .map(|(i, &ty)| {
            caller_mod.closure_with_kind(ty, caller_mod.instance_arg_closure_kind(pair_key, i))
        })
        .collect();
    let pair_refs: Vec<_> = pair_args.iter().collect();
    let (pair_mat, _) = materialize(
        &pair_mod,
        pair_fn,
        pair_tpl.as_ref().unwrap(),
        &caller_mod.identity(InstanceId(pair_inst as u32)),
        &pair_refs,
    )
    .unwrap();
    wf::module(&pair_mat).unwrap();

    let key_inst = pair_mat
        .instances
        .iter()
        .position(|k| {
            k.definition.0.name == "key_any"
                && !k.arguments.is_empty()
                && k.arguments
                    .iter()
                    .all(|a| !pair_mat.types[a.index()].name.contains('$'))
        })
        .unwrap();
    let key_key = &pair_mat.instances[key_inst];
    let key_arg = pair_mat.closure_with_kind(
        key_key.arguments[0],
        pair_mat.instance_arg_closure_kind(key_key, 0),
    );
    let (key_mat, _) = materialize(
        &key_mod,
        key_fn,
        key_tpl.as_ref().unwrap(),
        &pair_mat.identity(InstanceId(key_inst as u32)),
        &[&key_arg],
    )
    .expect("(u64, u64) must keep its key_codec maker when pre-existing in module");
    wf::module(&key_mat).unwrap();
}

#[test]
fn materialize_generic_clone_syncs_signature_for_non_region_type() {
    let source = r#"
        fn dup[T: inert](x: T) -> T {
            clone(x)
        }
        fn caller(s: String) -> String {
            dup(s)
        }
    "#;
    let (index, modules) = crate::tests::program_inputs(source);
    let p = Program::declare(&index, &modules);
    assert!(p.refusals.is_empty(), "{:?}", p.refusals);

    let (mut dup_emitter, mut caller_emitter) = (Emitter::new(), Emitter::new());
    let mut dup_info = None;
    for (f, fd) in p.fns.iter().enumerate() {
        if !fd.path.package_is("app", "1") {
            continue;
        }
        let target = if fd.path.0.name == "dup" {
            &mut dup_emitter
        } else {
            &mut caller_emitter
        };
        let check = p.check_lower(f, target);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{check:?}"
        );
        if fd.path.0.name == "dup" {
            dup_info = Some((check.function.unwrap(), check.template.unwrap()));
        }
    }
    let (dup_fn, dup_tpl) = dup_info.unwrap();
    let inst = caller_emitter
        .module
        .instances
        .iter()
        .position(|k| k.definition.0.name == "dup" && !k.arguments.is_empty())
        .unwrap();
    let arg = caller_emitter
        .module
        .closure(caller_emitter.module.instances[inst].arguments[0]);
    let (mat, _) = materialize(
        &dup_emitter.module,
        dup_fn,
        &dup_tpl,
        &caller_emitter.module.identity(InstanceId(inst as u32)),
        &[&arg],
    )
    .unwrap();
    wf::module(&mat).unwrap_or_else(|e| {
        panic!(
            "materialized dup[String] failed wf: {e}\n{}",
            hirsel_core_ir::text::print(&mat)
        )
    });
}
