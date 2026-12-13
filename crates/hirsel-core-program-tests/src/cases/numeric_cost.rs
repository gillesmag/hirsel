use super::*;

#[test]
fn bounded_integer_controls() {
    use crate::numeric_oracle::{INTEGER_TYPES, integer_cases, integers};
    for ty in INTEGER_TYPES {
        let source = integers(ty);
        let checked = Checked::source(&source, None);
        let product = &checked.product;
        assert!(
            product.accepted(),
            "{ty}: {:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let roots = ["mono", "generic"].map(|name| {
            Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap())
        });
        let units = product
            .units(
                roots.to_vec(),
                hirsel_core_driver::InstanceLimit::fixed(256),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        for unit in &modules {
            wf::module(unit.module).unwrap();
        }
        let (module, _) = hirsel_core_materialize::join(&modules, &roots[0]).unwrap();
        let find = |key: &Identity| {
            FuncId(
                module
                    .functions
                    .iter()
                    .position(|f| module.identity(f.instance) == *key)
                    .unwrap() as u32,
            )
        };
        let functions = roots.each_ref().map(find);
        let anchor = |site: hirsel_core_ir::Anchor| {
            let path = &module.items[site.item.index()];
            let filename = if path.0.name == "exercise" {
                include_str!(
                    "../../../../core/front/fixtures/numeric-generics/oracle/arithmetic.hirsel"
                )
            } else {
                assert_eq!(path.0.name, "concrete");
                &source
            };
            let item = filename
                .split_once(&format!("fn {}", path.0.name))
                .unwrap()
                .1;
            let header = if path.0.name == "exercise" {
                "pub fn exercise"
            } else {
                "fn concrete"
            };
            let offset = site.start as usize - header.len();
            let prefix = &item[..offset];
            (
                prefix.matches('\n').count(),
                prefix.rsplit('\n').next().unwrap().len(),
            )
        };
        for (args, expected) in integer_cases(ty) {
            let signature =
                &module.signatures[module.functions[functions[0].index()].signature.index()];
            let words = signature
                .params
                .iter()
                .zip(args)
                .map(|(param, value)| {
                    let hirsel_core_ir::Param::Value(ty) = param else {
                        panic!("scalar argument")
                    };
                    eval::scalar(*ty, &value.to_string())
                })
                .collect::<Vec<_>>();
            let [mono, generic] = functions.map(|f| eval::run(&module, f, &words, 1 << 20));
            let scalar = signature.results[0].ty();
            let expected = match expected {
                Ok(value) => {
                    eval::Outcome::Returned(vec![eval::scalar(scalar, &value.to_string())])
                }
                Err(kind) => eval::Outcome::Failed(vec![kind.into()]),
            };
            assert_eq!(mono.outcome, expected, "{ty} {args:?}");
            assert_eq!(generic.outcome, mono.outcome, "{ty} {args:?}");
            assert_eq!(generic.steps, mono.steps, "{ty} {args:?}");
            assert_eq!(generic.used, 0, "{ty} {args:?}");
            assert_eq!(generic.trace, [7], "{ty} {args:?}");
            assert_eq!(generic.trace, mono.trace);
            let sites = |r: &eval::Report| {
                r.sites
                    .iter()
                    .map(|site| site.map(anchor))
                    .collect::<Vec<_>>()
            };
            assert_eq!(sites(&mono), sites(&generic), "{ty} {args:?}");
        }
    }
}

#[test]
fn bounded_numeric_words_and_diagnostics() {
    let mut errors = run_source_case(
        &root().join("fixtures/numeric-generics/consumer/words.hirsel"),
        crate::numeric_oracle::consumer(),
    );
    for name in [
        "numeric-generic-root",
        "numeric-rigid-refused",
        "numeric-checked",
    ] {
        errors.extend(run_case(&root().join(format!("cases/body/{name}.hirsel"))));
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

pub(super) fn closed_float_code(units: &[hirsel_core_materialize::Unit<'_>]) {
    use hirsel_core_ir::{BinaryOp, Callee, Inst};
    use hirsel_core_layout::Scalar;
    let mut checked = std::collections::BTreeSet::new();
    for unit in units {
        let module = unit.module;
        wf::module(module).unwrap();
        let function = &module.functions[unit.function.index()];
        let body = function.body.as_ref().unwrap();
        if !unit.identity.definition.package_is("arithmetic", "1") {
            continue;
        }
        for call in &body.calls {
            match call.callee {
                Callee::Direct(id) => {
                    let target =
                        &module.instances[module.functions[id.index()].instance.index()].definition;
                    assert!(!(target.package_is("core", "1") && target.0.modules == ["numeric"]));
                }
                Callee::Indirect(_) | Callee::Closure(_) | Callee::PackExport(_) => {
                    panic!("indirect call in {:?}", unit.identity)
                }
                Callee::Runtime(_) => {}
            }
        }
        let name = unit.identity.definition.0.name.as_str();
        if name != "separate" && name != "fused" {
            continue;
        }
        let [ty] = module.signatures[function.signature.index()]
            .results
            .as_slice()
        else {
            panic!("scalar float result")
        };
        let ty = &ty.ty();
        let width = match ty {
            Ty::Scalar(Scalar::F32) => 32,
            Ty::Scalar(Scalar::F64) => 64,
            _ => panic!("non-float result"),
        };
        let mut binary = Vec::new();
        let mut fused = 0;
        for inst in &body.insts {
            match *inst {
                Inst::Binary { result, op, .. } => {
                    assert_eq!(&body.values[result.index()], ty);
                    binary.push(op);
                }
                Inst::MulAdd { result, .. } => {
                    assert_eq!(&body.values[result.index()], ty);
                    fused += 1;
                }
                Inst::Convert { .. } => panic!("unexpected conversion in {name} at f{width}"),
                _ => {}
            }
        }
        if name == "fused" {
            assert!(binary.is_empty());
            assert_eq!(fused, 1);
        } else {
            assert_eq!(binary, [BinaryOp::Mul, BinaryOp::Sub]);
            assert_eq!(fused, 0);
        }
        checked.insert((name, width));
    }
    assert_eq!(
        checked,
        [
            ("separate", 32),
            ("separate", 64),
            ("fused", 32),
            ("fused", 64)
        ]
        .into_iter()
        .collect()
    );
}

pub(super) fn source_site(
    p: &Program,
    modules: &[ModuleInput],
    main: hirsel_core_resolve::ModuleId,
    qualified: bool,
    module: &Module,
    a: hirsel_core_ir::Anchor,
) -> String {
    let path = &module.items[a.item.index()];
    let Some(fd) = p.fns.iter().find(|fd| &fd.path == path) else {
        return format!("{path:?}");
    };
    let source = &modules[fd.at.module as usize];
    let syntax = &source.syntax;
    let at = (syntax.items[fd.at.item as usize].file_offset + a.start) as usize;
    let prefix = &syntax.source[..at];
    let line = prefix.lines().count() + usize::from(prefix.is_empty() || prefix.ends_with('\n'));
    let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    if source.id == main {
        format!("{line}:{column}")
    } else if !qualified {
        "core".into()
    } else {
        format!(
            "{}@{}/{}.hirsel:{line}:{column}",
            path.0.package.name,
            path.0.package.version,
            path.0.modules.join("/")
        )
    }
}
