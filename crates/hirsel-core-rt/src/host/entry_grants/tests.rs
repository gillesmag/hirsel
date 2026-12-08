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

#[test]
fn application_grants_cannot_cover_the_launcher_or_operator() {
    use std::os::unix::{fs::symlink, net::UnixListener};
    use std::path::Path;
    const CHILD: &str = "HIRSEL_PRIVATE_GRANTS_LAW";
    let Some(root) = std::env::var_os(CHILD) else {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let work = state.join("groups/app");
        std::fs::create_dir_all(&work).unwrap();
        let op = root.path().join("control/socket");
        std::fs::create_dir(op.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&op).unwrap();
        std::fs::hard_link(&op, work.join("alias.sock")).unwrap();
        symlink(&state, work.join("state-alias")).unwrap();
        symlink(op.parent().unwrap(), work.join("control-alias")).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!(
                    "{}::application_grants_cannot_cover_the_launcher_or_operator",
                    module_path!().split_once("::").unwrap().1
                ),
            ])
            .env(CHILD, root.path())
            .env("HIRSEL_LAUNCHER_PRIVATE_STATE", &state)
            .env("HIRSEL_LAUNCHER_OPERATOR_SOCKET", &op)
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        return;
    };
    let root = Path::new(&root);
    let work = root.join("state/groups/app");
    let private = hirsel_rt_host::os::launcher_paths::LauncherPaths {
        state: root.join("state"),
        operator: root.join("control/socket"),
    };
    let check = |plan: &LaunchPlan| {
        let admitted = private.check_plan(plan, &work).map_err(|why| why.kind());
        let installed = open(&work, plan);
        assert_eq!(
            admitted, installed,
            "admission and grant installation disagree"
        );
        installed
    };
    let mut plan = LaunchPlan {
        parameters: Vec::new(),
        net_rules: Vec::new(),
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        target: "test".into(),
    };
    let dir = |path: &str| LaunchParameter {
        index: 0,
        name: "dir".into(),
        binding: LaunchBinding::Dir(Some(path.into())),
    };
    plan.parameters = vec![dir(".")];
    assert_eq!(check(&plan), Ok(()));
    for path in [
        root.to_str().unwrap(),
        "state-alias",
        "control-alias",
        root.join("state/new").to_str().unwrap(),
    ] {
        plan.parameters = vec![dir(path)];
        assert_eq!(check(&plan), Err(io::ErrorKind::PermissionDenied), "{path}");
    }
    assert!(!root.join("state/new").exists());
    plan.parameters = vec![LaunchParameter {
        index: 0,
        name: "net".into(),
        binding: LaunchBinding::Masked {
            kind: MaskedGrant::Net,
            granted: true,
        },
    }];
    let mut grant = |base: &Path, path: &str| {
        let grants = hirsel_core_net::NetGrant::parse([
            format!("UnixRoot control {}", base.display()),
            format!("UnixConnect control {path}"),
        ])
        .unwrap();
        plan.net_rules = grants.rules;
        plan.unix_roots = grants.roots;
        check(&plan)
    };
    assert_eq!(grant(Path::new("."), "peer.sock"), Ok(()));
    assert_eq!(
        grant(Path::new("."), "alias.sock"),
        Err(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        grant(&work.join("control-alias"), "socket"),
        Err(io::ErrorKind::PermissionDenied)
    );
    assert_eq!(
        grant(&work.join("state-alias"), "operator.sock"),
        Err(io::ErrorKind::PermissionDenied)
    );
}

#[test]
fn ensure_receives_the_registry_durability_refusal() -> std::io::Result<()> {
    hirsel_rt_host::places::check_registry_durability_refusal()
}

#[test]
fn packed_starts_bind_only_their_own_typed_entry_rights() {
    use hirsel_core_net::{CredGrant, SecretGrant, secret_rights::*};
    use hirsel_rt_host::secret::rights::EntryRights;
    use std::io::Write;

    let dir = tempfile::tempdir().unwrap();
    let plan = LaunchPlan {
        parameters: vec![
            LaunchParameter {
                name: "key".into(),
                index: 0,
                binding: LaunchBinding::Secret(Some(
                    SecretGrant::new("key", "sealed:app", "tls_serve").unwrap(),
                )),
            },
            LaunchParameter {
                name: "environment_key".into(),
                index: 1,
                binding: LaunchBinding::Secret(Some(
                    SecretGrant::new("environment_key", "env:PATH", "tls_serve").unwrap(),
                )),
            },
            LaunchParameter {
                name: "aws".into(),
                index: 0,
                binding: LaunchBinding::Cred(Some(
                    CredGrant::new("aws", "sealed:app_aws", "kdf").unwrap(),
                )),
            },
        ],
        net_rules: vec![],
        unix_roots: Default::default(),
        env_patterns: None,
        root_limit: 1 << 20,
        place_allowance: None,
        target: "test".into(),
    };
    let start = |byte: u8, cred_index| {
        let records = [
            SecretRight {
                label: label(ENTRY_SECRET, 0),
                policy: "tls_serve".into(),
                material: vec![byte; 32].into(),
            },
            SecretRight {
                label: label(ENTRY_SECRET, 1),
                policy: "tls_serve".into(),
                material: vec![byte + 1; 32].into(),
            },
            SecretRight {
                label: label(ENTRY_CRED, cred_index),
                policy: "kdf".into(),
                material: b"fixture credential".to_vec().into(),
            },
        ];
        let (reader, writer) = pipe().unwrap();
        std::fs::File::from(writer)
            .write_all(&encode(&records).unwrap())
            .unwrap();
        let (entries, seat) = EntryRights::receive(reader, false).unwrap();
        let scope = ExecutionScope {
            workdir: std::fs::File::open(dir.path()).unwrap().into(),
            assets: None,
            args: vec![],
            launch: Metadata::source("test", 1, false),
            stdout: None,
            stderr: None,
            serving: None,
        };
        ExecutionGrants::open_serving(&plan, scope, seat, Default::default(), None, entries)
    };
    let first = start(17, 0).unwrap();
    assert!(
        matches!(start(51, 1), Err(ExecutionRefusal::Startup(error)) if error.kind() == io::ErrorKind::PermissionDenied)
    );
    let second = start(34, 0).unwrap();
    for (grants, expected) in [(&first, 17), (&second, 34)] {
        let config = grants.config();
        // SAFETY: the live Execution owns these published grant handles.
        let table =
            unsafe { std::slice::from_raw_parts(config.capabilities, config.capabilities_len) };
        let mut secrets = table.iter().filter(|row| row.is(GrantKind::Secret));
        assert!(table.iter().any(|row| row.is(GrantKind::Cred)));
        for material in [expected, expected + 1] {
            let row = secrets.next().unwrap();
            let secret = unsafe { &*(row.handle as *const hirsel_rt_host::secret::Granted) };
            assert_eq!(&secret.secret.bytes.as_ref().unwrap()[..], &[material; 32]);
        }
    }
}
