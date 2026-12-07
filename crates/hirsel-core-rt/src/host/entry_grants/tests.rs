use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ids::launch::Metadata;
use hirsel_core_ids::launch::READ_ONLY_DIR_PREFIX;
use hirsel_core_net::{LaunchBinding, LaunchParameter, LaunchPlan, MaskedGrant};
use std::io;
use std::os::unix::net::UnixStream;

fn open(workdir: &std::path::Path, plan: &LaunchPlan) -> Result<(), io::ErrorKind> {
    let scope = ExecutionScope {
        workdir: std::fs::File::open(workdir).unwrap().into(),
        assets: None,
        args: Vec::new(),
        launch: Metadata::source("test", 1, false),
        stdout: None,
        stderr: None,
        serving: None,
    };
    match ExecutionGrants::open(plan, scope) {
        Ok(_) => Ok(()),
        Err(ExecutionRefusal::Startup(error)) => Err(error.kind()),
        Err(other) => panic!("{other:?}"),
    }
}

/// A relative designation resolves in the Execution's workdir, never in
/// the process's working directory.
#[test]
fn relative_directories_resolve_in_each_workdir() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::create_dir(first.path().join("seen")).unwrap();
    let slots = [format!("{READ_ONLY_DIR_PREFIX}seen"), "made".into()];
    let plan = LaunchPlan {
        parameters: slots
            .into_iter()
            .enumerate()
            .map(|(index, slot)| LaunchParameter {
                index: index as u64,
                name: format!("dir{index}"),
                binding: LaunchBinding::Dir(Some(slot)),
            })
            .collect(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        target: "test".into(),
    };
    assert_eq!(open(first.path(), &plan), Ok(()));
    assert!(first.path().join("made").is_dir());
    // The read-only directory exists only in the first workdir.
    assert_eq!(open(second.path(), &plan), Err(io::ErrorKind::NotFound));
    assert!(!second.path().join("made").exists());
    std::fs::create_dir(second.path().join("seen")).unwrap();
    assert_eq!(open(second.path(), &plan), Ok(()));
    assert!(second.path().join("made").is_dir());
}

fn serve(plan: &LaunchPlan, places: bool) -> Result<(), ExecutionRefusal> {
    let dir = tempfile::tempdir().unwrap();
    let ((front, _f), (control, _c)) = (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
    let (stream, _p) = UnixStream::pair().unwrap();
    let scope = ExecutionScope {
        workdir: std::fs::File::open(dir.path()).unwrap().into(),
        assets: None,
        args: Vec::new(),
        launch: Metadata::source("test", 1, false),
        stdout: None,
        stderr: None,
        serving: Some(ServingScope {
            front,
            control,
            places: places.then_some(stream),
            scratch: dir.path().into(),
        }),
    };
    ExecutionGrants::open(plan, scope).map(drop)
}

/// A packed Hub's `Places` grant is served from the `places` stream its start
/// carries, as a dedicated child's is from `HIRSEL_PLACES`: without the stream the
/// grant has no service, and a stream with no grant that uses it is refused.
#[test]
fn a_packed_places_grant_takes_the_stream_of_its_start() {
    let plan = |binding| LaunchPlan {
        parameters: vec![LaunchParameter {
            index: 0,
            name: "rooms".into(),
            binding,
        }],
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        target: "test".into(),
    };
    assert!(serve(&plan(LaunchBinding::Places), true).is_ok());
    assert!(serve(&plan(LaunchBinding::Places), false).is_err());
    assert!(
        serve(
            &plan(LaunchBinding::Masked {
                kind: MaskedGrant::Random,
                granted: false,
            }),
            true
        )
        .is_err()
    );
}
