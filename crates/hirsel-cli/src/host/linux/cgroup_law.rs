/// A lost launcher leaves cgroups as its process inventory. A direct child
/// exiting normally still owns its descendants until the launcher reaps them.
// The test uses systemd delegation and the cgroup v2 process inventory.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a delegated cgroup v2 scope"]
fn cgroup_lifecycle() {
    const IN_SCOPE: &str = "HIRSEL_LIFECYCLE_LAW_SCOPE";
    const LOSE_LAUNCHER: &str = "HIRSEL_LIFECYCLE_LAW_LOST";
    const LAW: &str = "launcher::laws::cgroup_lifecycle";
    let exe = std::env::current_exe().unwrap();
    let args = [LAW, "--exact", "--ignored", "--nocapture"];
    if std::env::var_os(IN_SCOPE).is_none() {
        let status = std::process::Command::new("systemd-run")
            .args(["--user", "--scope", "--quiet", "-p", "Delegate=yes", "-E"])
            .arg(format!("{IN_SCOPE}=1"))
            .arg("--")
            .arg(exe)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "delegated launcher law: {status}");
        return;
    }

    fn launcher(state: &Path, work: &Path) -> Launcher<Scripts> {
        Launcher::new(state, Managed, || {
            Ok(images(
                work,
                &[
                    "sleep 30 & printf '%s' \"$!\" > orphan; wait",
                    &format!(
                        "{}\ntest -S /proc/$$/fd/{} || exit 24\nsleep 30 & printf '%s' \"$!\" > orphan; exit 0\n",
                        crate::host::fixtures::SESSION_LEADER,
                        hirsel_core_ids::launch::FRONT_SESSION_FD,
                    ),
                ],
            ))
        })
        .unwrap()
    }

    if let Some(work) = std::env::var_os(LOSE_LAUNCHER) {
        let work = PathBuf::from(work);
        let mut first = launcher(&work.join("state"), &work);
        assert!(first.has_cgroup_root(), "scope did not delegate cgroup v2");
        first.handle(Request::Bind(group(), "127.0.0.1:0".into()));
        first.handle(launch(0, Mode::Serving(1, serve(1, None))));
        assert_eq!(
            first.wait_start_reply(&serving(1)),
            Event::Launched(serving(1), Phase::Started)
        );
        // The workload runs in its group's directory, `STATE/groups/g`.
        let orphan = work.join("state/groups/g/orphan");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fs::read_to_string(&orphan).is_ok_and(|s| !s.is_empty()) {
            assert!(Instant::now() < deadline);
            first.turn(Duration::from_millis(20)).unwrap();
        }
        // Model losing the launcher without running its Drop.
        std::process::exit(0);
    }

    let dir = tempfile::tempdir().unwrap();
    let work = dir.path();
    let state = work.join("state");
    fs::create_dir(&state).unwrap();
    let status = std::process::Command::new(exe)
        .args(args)
        .env(LOSE_LAUNCHER, work)
        .status()
        .unwrap();
    assert!(status.success(), "predecessor launcher: {status}");
    let root = super::cgroup::delegated(&state).unwrap();

    let directories = || -> BTreeSet<String> {
        fs::read_dir(&root)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_dir())
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect()
    };
    assert_eq!(directories(), BTreeSet::from(["c-67-1-1-serving".into()]));
    assert!(
        fs::read_to_string(root.join("c-67-1-1-serving/cgroup.events"))
            .unwrap()
            .lines()
            .any(|line| line == "populated 1"),
        "the predecessor left no live descendant"
    );

    let work = work.to_owned();
    let launcher = launcher(&state, &work);
    let mut rig = Rig { dir, launcher };
    let address = rig.bind();
    let (children, _) = rig.inventory();
    assert!(children.is_empty());
    assert!(directories().is_empty());

    // Start a new live child after recovery. Hello and cgroupfs describe the
    // same live inventory.
    assert!(
        rig.ask(launch(0, Mode::Serving(2, serve(2, None))))
            .contains(&Event::Launched(serving(2), Phase::Started))
    );
    let (children, _) = rig.inventory();
    assert_eq!(
        children,
        [ChildState {
            child: serving(2),
            phase: Phase::Started,
            selection: Some(Selection::new(2, vec![0; 32])),
            store_accepted: false,
            answer: None,
        }]
    );
    assert_eq!(directories(), BTreeSet::from(["c-67-1-2-serving".into()]));
    rig.ask(Request::Kill(serving(2)));
    rig.until(|events| ended(events, &serving(2)));
    fs::remove_file(rig.work().join("orphan")).unwrap();

    // A natural leader exit must kill and reap the left-behind grandchild.
    let work = rig.work();
    let queue = TcpStream::connect(address).unwrap();
    rig.ask(launch(1, Mode::Serving(3, serve(3, None))));
    let events = rig.until(|events| ended(events, &serving(3)));
    assert!(
        events.iter().any(|event| matches!(
            event,
            Event::Ended(child, End { status: Status::Code(0), readable: true, .. })
                if *child == serving(3)
        )),
        "{events:?}"
    );
    drop(queue);
    let pid = fs::read_to_string(work.join("orphan")).unwrap();
    assert!(
        crate::host::fixtures::zombie(pid.trim().parse().unwrap()).is_none(),
        "grandchild {pid} still exists"
    );
    assert!(directories().is_empty());
}

/// A system manager marks delegated system units. A user manager can delegate
/// the same controllers without setting the marker, so the local gate marks
/// its own freshly-created test service after checking its exact membership.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires systemd delegation with the memory controller"]
fn workload_exit_counters_survive_group_removal() {
    const LAW: &str = "launcher::laws::workload_exit_counters_survive_group_removal";
    const TEST_UNIT: &str = "HIRSEL_OOM_LAW_UNIT";
    let membership = hirsel_core_ids::cgroup::resolve(
        &hirsel_host_tools::mountinfo().unwrap(),
        &hirsel_host_tools::cgroup_membership(None).unwrap(),
    )
    .unwrap();
    if let Some(unit) = std::env::var_os(TEST_UNIT) {
        use std::os::fd::AsRawFd;
        let parent = membership.parent().unwrap();
        assert_eq!(membership.file_name().unwrap(), "hirsel-launcher");
        assert_eq!(parent.file_name().unwrap(), unit);
        let directory = fs::File::open(parent).unwrap();
        if crate::host::workload_delegation(&membership).is_none() {
            // SAFETY: both the attribute name and its one-byte value are live for the call.
            let marked = unsafe {
                libc::fsetxattr(
                    directory.as_raw_fd(),
                    c"user.delegate".as_ptr(),
                    b"1".as_ptr().cast(),
                    1,
                    libc::XATTR_CREATE,
                )
            };
            assert_eq!(
                marked,
                0,
                "mark test delegation: {}",
                std::io::Error::last_os_error()
            );
        }
    } else if crate::host::workload_delegation(&membership).is_none() {
        let unit = format!("hirsel-oom-law-{}.service", std::process::id());
        let mut service = std::process::Command::new("systemd-run");
        service
            .args([
                "--user",
                "--pipe",
                "--wait",
                "--collect",
                "--quiet",
                "-p",
                "Type=exec",
                "-p",
                "Delegate=yes",
                "-p",
                "DelegateSubgroup=hirsel-launcher",
                "-p",
                "ExecStartPost=/usr/bin/grep -q -E /[.]control$ /proc/self/cgroup",
            ])
            .arg(format!("--unit={unit}"))
            .arg(format!("--setenv={TEST_UNIT}={unit}"))
            .arg(format!(
                "--working-directory={}",
                std::env::current_dir().unwrap().display()
            ));
        for name in ["HIRSEL_TEST_SUPERVISOR", "TMPDIR"] {
            if std::env::var_os(name).is_some() {
                service.arg(format!("--setenv={name}"));
            }
        }
        let status = service
            .arg("--")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", LAW, "--ignored", "--nocapture"])
            .status()
            .unwrap();
        assert!(status.success(), "delegated memory law: {status}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let state = super::private_dir(dir.path().join("state")).unwrap();
    let scripts = [
        "while ! test -f release-1; do sleep .01; done; exit 23",
        "while ! test -f release-2; do sleep .01; done; exec python3 -c 'a = bytearray(64 * 1024 * 1024)'",
        SINGLE,
    ];
    let launcher = Launcher::new(&state, Managed, || Ok(images(dir.path(), &scripts))).unwrap();
    let root = super::cgroup::delegated(&state).unwrap();
    assert_eq!(membership.file_name().unwrap(), "hirsel-launcher");
    assert_eq!(root.parent(), membership.parent());
    // With memory enabled in the root's subtree_control, cgroup v2 refuses a
    // process in the root itself (EBUSY); the service preflight must use a leaf.
    assert!(
        fs::read_to_string(root.join("cgroup.subtree_control"))
            .unwrap()
            .split_whitespace()
            .any(|controller| controller == "memory")
    );
    super::cli::preflight_child(&state, &root).unwrap();
    assert!(!root.join("preflight").exists());
    let mut rig = Rig { dir, launcher };
    rig.bind();
    let work = rig.work();
    for (generation, expected, kills) in [
        (1, Status::Code(23), 0),
        (2, Status::Signal(libc::SIGKILL), 1),
        (3, Status::Signal(libc::SIGKILL), 0),
    ] {
        let child = serving(generation);
        let path = root.join(format!("c-67-1-{generation}-serving"));
        let events = rig.ask(launch(
            (generation - 1) as u8,
            Mode::Serving(generation, serve(1, None)),
        ));
        assert!(
            events.contains(&Event::Launched(child.clone(), Phase::Started)),
            "{events:?}"
        );
        if generation == 2 {
            fs::write(path.join("memory.max"), b"33554432").unwrap();
            fs::write(path.join("memory.swap.max"), b"0").unwrap();
        }
        if generation == 3 {
            rig.ask(Request::Kill(child.clone()));
        } else {
            fs::write(work.join(format!("release-{generation}")), b"").unwrap();
        }
        let end = End {
            status: expected,
            report: None,
            readable: false,
            oom_kills: Some(kills),
        };
        let observed = rig.until(|events| ended(events, &child));
        assert!(
            observed.contains(&Event::Ended(child.clone(), end.clone())),
            "{observed:?}"
        );
        assert!(!path.exists());
        assert!(
            rig.inventory()
                .0
                .iter()
                .any(|entry| entry.child == child && entry.phase == Phase::Exited(end.clone()))
        );
        rig.ask(Request::Acknowledge(child));
    }
}
