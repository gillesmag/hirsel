//! A recording entry's private call slots reach its launch plan with the exact
//! bindings a tape's `Slot` grant is rebuilt from; the tape runtime, not the
//! plan, decides what it can record.
use crate::native::{Link, NativeOptions};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::normal::{EntryParameter, HubSchemas};
use hirsel_core_net::LaunchBinding;

#[test]
fn recording_plans_carry_each_call_slot_binding() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = NativeOptions::development(
        CompilerIdentity::new(ContentHash([0; 32])),
        crate::host::HOST_TARGET.triple().to_owned(),
        std::path::PathBuf::new(),
        Link::Driver(std::path::PathBuf::new()),
        dir.path().join("entry.o"),
        dir.path().join("cas"),
    );
    options.recording = true;
    options.hub_entries.insert("h".into(), "ping".into());
    options
        .child_calls
        .insert("c".into(), ("kids".into(), "wake".into()));
    options.delegated_places.insert("d".into(), "dst".into());
    let schemas = HubSchemas {
        argument: vec![1],
        result: vec![2],
    };
    let parameter = |ty: &str, name: &str, hub: Option<HubSchemas>| EntryParameter {
        ty: format!("core@1/places/{ty}"),
        name: name.into(),
        hub,
    };
    let parameters = [
        parameter("Places", "kids", None),
        parameter("Places", "d", None),
        parameter("Hub", "h", Some(schemas.clone())),
        parameter("ChildCall", "c", Some(schemas)),
    ];
    let plan = super::launch_plan("main", &parameters, &options).expect("a recordable plan");
    let bindings: Vec<_> = plan.parameters.into_iter().map(|p| p.binding).collect();
    assert_eq!(
        bindings,
        [
            LaunchBinding::Places,
            LaunchBinding::DelegatedPlaces("dst".into()),
            LaunchBinding::Hub(Some("ping".into())),
            LaunchBinding::ChildCall(Some(("kids".into(), "wake".into()))),
        ]
    );
}
