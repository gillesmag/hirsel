#[test]
fn fixed_class_projects_the_verified_secret_slots() {
    use crate::operator::FixedLine;
    use hirsel_core_driver::code_admission::{ObjectKind, limits::control_limits};
    use hirsel_core_driver::code_store::CodeStore;
    use hirsel_core_driver::native::recipe_grants::EntryBinding;
    use hirsel_core_driver::test_fixtures::{native_options, source_request};
    use hirsel_core_driver::{Backend, Driver, Meter};
    use hirsel_core_ids::DefPath;
    use hirsel_core_ids::launch::GrantKind;
    use std::sync::Arc;

    let mut rig = rig(&[SLEEP]);
    rig.bind();
    let work = rig.dir.path().to_owned();
    let state = work.join("state");
    let code = CodeStore::new(state.join("code"));
    let records = Arc::new(super::objects::Records::open(&work.join("objects")).unwrap());
    let limits = control_limits();
    let compiler = hirsel_compiler_id::IDENTITY;
    let admission = super::Admission::open(
        compiler,
        &state,
        records,
        limits,
        64 << 20,
        Default::default(),
    )
    .unwrap();
    rig.launcher.admit_with(admission).unwrap();

    let mut options = native_options(compiler, Backend::Cranelift, &work);
    for name in ["pin", "spare"] {
        options
            .secret_grants
            .push(hirsel_core_net::SecretGrant::new(name, "sealed:churn_pin", "mac").unwrap());
    }
    let source = "pub fn main(pin: Secret, spare: Secret) -> Result[(), Exit] { Ok(()) }";
    let inputs = hirsel_driver_fixtures::native_source_inputs(source, &work);
    let core = work.join("core.hirsel");
    let mut declarations = fs::read_to_string(&core).unwrap();
    declarations.push_str("pub opaque resource type Secret\n");
    fs::write(core, declarations).unwrap();
    let mut driver = Driver::new(compiler);
    let checked = driver
        .check(source_request(inputs, &work), &mut Meter::new(false))
        .unwrap();
    assert!(checked.accepted(), "{:?}", checked.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let reached = checked.reachable_recipe(&entry, &options).unwrap();
    let published = checked
        .publish_release(&entry, &reached, &options, &code, 1 << 16)
        .unwrap();
    let root = published.root();
    assert!(code.path(ObjectKind::Recipe, root).exists());
    drop(published);

    let mut line = FixedLine {
        recipe: root.0,
        bindings: Vec::new(),
    };
    line.resolve_bindings(&code, &control_limits()).unwrap();
    let id = attempt(51);
    rig.ask(Request::Admit(
        group(),
        id,
        Input::Publication(root.0.to_vec()),
        Approvals::default(),
        super::admit::fixture_deadline_ms(),
    ));
    let events = rig.until(|events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Admitted(..) | Event::AdmissionFailed(..)))
    });
    let summary = events
        .iter()
        .find_map(|e| match e {
            Event::Admitted(owner, digest, summary, _) if *owner == id && digest == &root.0 => {
                Some(summary)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("template publication was not admitted: {events:?}"));
    let expected = ["pin", "spare"]
        .into_iter()
        .enumerate()
        .map(|(slot, name)| EntryBinding {
            kind: GrantKind::Secret,
            slot: slot as u32,
            param: name.into(),
            values: vec!["sealed:churn_pin".into(), "mac".into()],
            policy: None,
        })
        .collect::<Vec<_>>();
    assert_eq!(line.bindings, expected);
    assert_eq!(summary.bindings, expected);
    assert_eq!(summary.dedicated.as_deref(), Some("Program"));
    assert_eq!(summary.grants.added.len(), 1);
}
