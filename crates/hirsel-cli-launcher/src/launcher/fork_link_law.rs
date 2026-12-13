#[test]
fn fork_dispatch_unsupported_before_any_offer() {
    const LAW: &str = "launcher::laws::fork_dispatch_unsupported_before_any_offer";
    const CASE: &str = "HIRSEL_LAW_FORK_DISPATCH_CASE";
    let Some(case) = std::env::var_os(CASE) else {
        for (case, recorded) in [("recorded", true), ("foreign", false), ("served", false)] {
            let dir = tempfile::tempdir_in("/tmp").unwrap();
            let xdg = dir.path().join("xdg");
            fs::create_dir_all(&xdg).unwrap();
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", LAW, "--nocapture"])
                .env(CASE, case)
                .env("HIRSEL_LAW_FORK_DISPATCH_ROOT", dir.path())
                .env("XDG_CONFIG_HOME", &xdg)
                .env_remove("HIRSEL_RECORD")
                .env_remove("HIRSEL_RECORD_ID")
                .env_remove("HIRSEL_REPLAY");
            if recorded {
                command.env("HIRSEL_RECORD", dir.path().join("tape"));
            }
            let status = command.status().unwrap();
            assert!(
                status.success(),
                "fork dispatch case {case} failed: {status}"
            );
        }
        return;
    };
    let case = case.to_string_lossy().into_owned();
    let root = PathBuf::from(std::env::var_os("HIRSEL_LAW_FORK_DISPATCH_ROOT").unwrap());
    let state = super::private_dir(root.join("state")).unwrap();
    let vault = crate::sealed_store::Vault::at(&state);
    vault.init([7u8; 32]).unwrap();
    crate::operator_cli::store_custody::custody_init(&state, "deploy-a", "acme", &[], false)
        .unwrap();
    let mut launcher = Launcher::new(&state, Leader, || Ok(images(&root, &[SLEEP]))).unwrap();
    launcher.supervisor.bucket = Some(super::seat::Credentials::Sealed("fleet_bucket".into()));
    launcher.supervise_journal(
        root.join("no-helper"),
        super::journal::Config::fixture(),
        state.clone(),
    );
    let class = |tail: u8| Group {
        name: format!("caaaaaaaa{}", (tail as char).to_string().repeat(32)),
        incarnation: 3,
    };
    let (source, target) = (class(b'b'), class(b'c'));
    let source_child = Child {
        group: source.clone(),
        role: Role::Serving(1),
    };
    let bound = launcher.ask_request(Request::Bind(source.clone(), "127.0.0.1:0".into()));
    assert!(
        matches!(bound.as_slice(), [Event::Bound(g, _)] if g == &source),
        "{case}: source bind failed: {bound:?}"
    );
    let started = launcher.ask_request(Request::Start(Launch {
        group: source.clone(),
        assembly: vec![0; 32],
        args: vec!["app".into()],
        mode: Mode::Serving(1, serve(1, None)),
        recording: None,
        generation: [0; 32],
        place: None,
        seat: None,
        memory: None,
        net_allowances: None,
        core_allowances: None,
    }));
    assert_eq!(
        started,
        [Event::Launched(source_child.clone(), Phase::Started)],
        "{case}: source start failed"
    );
    launcher
        .supervisor
        .set_child_place(source_child.clone(), (17, 1));
    assert!(
        launcher.supervisor.serves_fork_source(&source_child, 17),
        "{case}: source child not serving Place 17"
    );
    let tag: [u8; 16] = {
        use sha2::{Digest, Sha256};
        Sha256::digest(target.name.as_bytes())[..16]
            .try_into()
            .unwrap()
    };
    let attempt = Attempt {
        hi: u64::from_le_bytes(tag[..8].try_into().unwrap()),
        lo: u64::from_le_bytes(tag[8..].try_into().unwrap()),
    };
    let mut job = tag.to_vec();
    job.extend(target.incarnation.to_le_bytes());
    job.extend(b"plan");
    let mut selection = tag.to_vec();
    selection.extend(target.incarnation.to_le_bytes());
    selection.extend(b"select");
    let tenant = if case == "foreign" { "other" } else { "acme" };

    let read_events = launcher.ask_request(Request::ReadForkPoint(ForkPointRequest {
        source: source_child.clone(),
        target: target.clone(),
        attempt,
        generation: 5,
        place: 17,
        tenant: tenant.into(),
        image: b"i".to_vec(),
        selection: selection.clone(),
        pool: String::new(),
    }));
    assert!(
        !read_events
            .iter()
            .any(|e| matches!(e, Event::ForkLinkOffered(..))),
        "{case} (read): a fork link was offered: {read_events:?}"
    );
    let read_answers: Vec<&Vec<u8>> = read_events
        .iter()
        .filter_map(|e| match e {
            Event::ForkPointRead(a, 5, answer) if *a == attempt => Some(answer),
            _ => None,
        })
        .collect();
    let read_digest = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&selection).to_vec()
    };
    let want_read = if case == "served" {
        Vec::new()
    } else {
        read_digest
    };
    assert_eq!(
        read_answers,
        vec![&want_read],
        "{case} (read): {read_events:?}"
    );

    let events = launcher.ask_request(Request::FoundBucketFork(BucketFounderRequest {
        source: source_child.clone(),
        target,
        attempt,
        generation: 5,
        parent: 17,
        place: 18,
        tenant: tenant.into(),
        image: b"i".to_vec(),
        keys: vec!["head".into()],
        job: job.clone(),
        pool: String::new(),
    }));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ForkLinkOffered(..))),
        "{case} (found): a fork link was offered: {events:?}"
    );
    let answers: Vec<&Vec<u8>> = events
        .iter()
        .filter_map(|e| match e {
            Event::BucketForkFounded(a, 5, 18, answer) if *a == attempt => Some(answer),
            _ => None,
        })
        .collect();
    let digest = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&job).to_vec()
    };
    let want = if case == "served" { Vec::new() } else { digest };
    assert_eq!(answers, vec![&want], "{case} (found): {events:?}");

    launcher.ask_request(Request::Kill(source_child));
}
