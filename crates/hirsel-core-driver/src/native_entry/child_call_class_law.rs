//! APP-8: a package launched directly checks each `ChildCall` against its manager class
//! before it runs. A slot whose class is not a manager `Places` parameter of the entry, is
//! delegated elsewhere, or is left ungranted refuses the launch plan; a valid one binds.
use crate::native::{Link, NativeOptions};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::normal::{EntryParameter, HubSchemas};
use hirsel_core_net::LaunchBinding;

#[test]
fn child_call_needs_its_manager_class_before_launch() {
    let dir = tempfile::tempdir().unwrap();
    let options = || {
        NativeOptions::development(
            CompilerIdentity::new(ContentHash([0; 32])),
            crate::host::HOST_TARGET.triple().to_owned(),
            std::path::PathBuf::new(),
            Link::Driver(std::path::PathBuf::new()),
            dir.path().join("entry.o"),
            dir.path().join("cas"),
        )
    };
    let parameter = |ty: &str, name: &str| EntryParameter {
        ty: format!("core@1/places/{ty}"),
        name: name.into(),
        hub: (ty == "ChildCall").then(|| HubSchemas {
            argument: vec![1],
            result: vec![2],
        }),
    };
    let parameters = [
        parameter("Places", "kids"),
        parameter("Hub", "h"),
        parameter("ChildCall", "c"),
    ];
    let plan = |class: &str, delegated: bool| {
        let mut options = options();
        options
            .child_calls
            .insert("c".into(), (class.into(), "wake".into()));
        if delegated {
            options.delegated_places.insert("kids".into(), "dst".into());
        }
        super::launch_plan("main", &parameters, &options)
    };

    let bound = plan("kids", false).expect("a ChildCall of a declared manager class");
    assert!(
        bound
            .parameters
            .iter()
            .any(|p| p.binding == LaunchBinding::ChildCall(Some(("kids".into(), "wake".into()))))
    );
    // A class the entry never declares, a parameter that is not a manager Places, and a
    // manager whose Places is delegated to another group each refuse before launch.
    for (class, delegated) in [("missing", false), ("h", false), ("kids", true)] {
        assert!(
            matches!(plan(class, delegated), Err(crate::native::NativeStop::Entry(why)) if why.starts_with("ChildCall:c ")),
            "ChildCall to {class} (delegated: {delegated}) was planned"
        );
    }
    // A ChildCall parameter with no valued grant is a missing composition fact.
    assert!(matches!(
        super::launch_plan("main", &parameters, &options()),
        Err(crate::native::NativeStop::Entry(why)) if why == "ChildCall:c requires a valued grant"
    ));
}
