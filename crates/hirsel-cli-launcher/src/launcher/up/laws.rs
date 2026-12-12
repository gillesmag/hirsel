use super::ready::{MainProcess, ready_loop};
use super::reconcile::{apply_units, reconcile_units, unit_changes};
use super::*;
use crate::host::parse_proc_stat;
use crate::launcher::session::Wire;
use crate::operator::{Answer, Ask};
use crate::operator_cli::pairing;
use std::collections::BTreeMap;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn unit_map(list: Vec<(String, String)>) -> BTreeMap<String, String> {
    list.into_iter().collect()
}

#[test]
fn ports_parse_variants_and_reject_invalid() {
    assert_eq!(Ports::DEFAULT, Ports::parse("80,443").unwrap());
    assert_eq!(Ports::DEFAULT, Ports::parse("80,443,443").unwrap());
    assert_eq!(
        Ports::parse("8080").unwrap(),
        Ports {
            http: 8080,
            https: None,
            quic: None,
        }
    );
    assert_eq!(
        Ports::parse("8080,8443").unwrap(),
        Ports {
            http: 8080,
            https: Some(8443),
            quic: Some(8443),
        }
    );
    assert_eq!(
        Ports::parse("8080,8443,8444").unwrap(),
        Ports {
            http: 8080,
            https: Some(8443),
            quic: Some(8444),
        }
    );
    assert_eq!(Ports::parse("8080").unwrap().format_cli(), "8080");
    assert_eq!(Ports::parse("8080,8443").unwrap().format_cli(), "8080,8443");
    assert_eq!(
        Ports::parse("8080,8443,8444").unwrap().format_cli(),
        "8080,8443,8444"
    );

    for bad in [
        "",
        "0",
        "80,0",
        "80,80",
        "80,443,443,8443",
        "abc",
        "70000",
        "80,",
    ] {
        assert!(
            Ports::parse(bad).is_err(),
            "accepted invalid --ports {bad:?}"
        );
    }
}

#[test]
fn runner_profile_flag_requires_runner_installation() {
    use hirsel_cli_args::{Action, Invocation, UpOption, parse};
    let args = [
        "up",
        "--role",
        "runner",
        "--runner-profile",
        "limits.hcfg",
        "--units",
        "/srv/test-units",
    ]
    .map(str::to_owned);
    let Action::Invoke(Invocation::Up(request)) = parse(args).unwrap() else {
        panic!("expected up")
    };
    let config = UpConfig::parse(&request.options).unwrap();
    assert_eq!(config.runner_profile, Some(PathBuf::from("limits.hcfg")));
    assert_eq!(config.units, PathBuf::from("/srv/test-units"));
    let profile = UpOption::RunnerProfile("limits.hcfg".into());
    assert!(UpConfig::parse(&[profile.clone()]).is_err());
    assert!(
        UpConfig::parse(&[
            profile,
            UpOption::HostRole("runner".into()),
            UpOption::Join("ticket".into())
        ])
        .is_err()
    );
}

#[test]
fn up_config_defaults_and_exclusions() {
    use hirsel_cli_args::UpOption;

    let default = UpConfig::parse(&[]).unwrap();
    assert_eq!(default.state, PathBuf::from(STATE));
    assert_eq!(default.units, PathBuf::from(DEFAULT_UNITS));
    assert_eq!(default.ports, Ports::DEFAULT);
    assert_eq!(default.fleet_listen, None);
    assert!(default.invitation.is_none());
    assert!(!default.runner);

    let custom = UpConfig::parse(&[
        UpOption::HostState("/var/lib/cenote".into()),
        UpOption::UpUnits("/tmp/systemd-units".into()),
        UpOption::UpPorts("8080".into()),
        UpOption::UpFleetListen("10.0.0.1:7443".into()),
        UpOption::Invitation("invite".into()),
    ])
    .unwrap();
    assert_eq!(custom.state, PathBuf::from("/var/lib/cenote"));
    assert_eq!(custom.units, PathBuf::from("/tmp/systemd-units"));
    assert_eq!(
        custom.ports,
        Ports {
            http: 8080,
            https: None,
            quic: None
        }
    );
    assert_eq!(
        custom.fleet_listen,
        Some("10.0.0.1:7443".parse::<SocketAddr>().unwrap())
    );
    assert_eq!(custom.invitation, Some(PathBuf::from("invite")));

    // Runner conflicts with serving flags; join conflicts with founder --fleet-listen.
    assert!(
        UpConfig::parse(&[
            UpOption::HostRole("runner".into()),
            UpOption::Join("hj1_abc".into()),
        ])
        .is_err()
    );
    assert!(
        UpConfig::parse(&[
            UpOption::HostRole("runner".into()),
            UpOption::Invitation("invite".into()),
        ])
        .is_err()
    );
    assert!(
        UpConfig::parse(&[
            UpOption::HostRole("runner".into()),
            UpOption::UpPorts("8080".into()),
        ])
        .is_err()
    );
    assert!(
        UpConfig::parse(&[
            UpOption::Join("hj1_abc".into()),
            UpOption::UpFleetListen("127.0.0.1:7443".into()),
        ])
        .is_err()
    );
    assert!(UpConfig::parse(&[UpOption::HostState("relative/dir".into())]).is_err());
    assert!(UpConfig::parse(&[UpOption::HostState("/var/lib/../etc".into())]).is_err());
    assert!(UpConfig::parse(&[UpOption::HostState("/".into())]).is_err());
    assert!(UpConfig::parse(&[UpOption::UpUnits("relative/units".into())]).is_err());
    assert!(UpConfig::parse(&[UpOption::UpFleetListen("not-an-addr".into())]).is_err());
}

#[test]
fn units_preserve_defaults_and_support_custom_state_and_ports() {
    let exe = Path::new("/opt/hirsel/bin/hirsel");

    // Default single-host install preserves exact defaults (80/443/443, /var/lib/hirsel, no extra flags).
    let default = unit_map(units(exe, Path::new(STATE), Ports::DEFAULT, false, None).unwrap());
    assert_eq!(default.len(), 4);
    assert!(default.contains_key("hirsel-http.socket"));
    assert!(default.contains_key("hirsel-https.socket"));
    assert!(default.contains_key("hirsel-quic.socket"));
    assert!(!default.contains_key(FLEET_CONTROL_UNIT));
    let svc = &default["hirsel.service"];
    assert!(svc.starts_with(MANAGED_HEADER));
    assert!(svc.contains("\nDelegate=yes\nDelegateSubgroup=hirsel-launcher\n"));
    assert!(svc.contains("StateDirectory=hirsel hirsel-credentials\n"));
    assert!(!svc.contains("ReadWritePaths="));
    assert!(svc.contains("WorkingDirectory=/var/lib/hirsel\n"));
    assert!(svc.contains("ExecStart=\"/opt/hirsel/bin/hirsel\" host run\n"));
    assert!(svc.contains("ExecStartPost=\"/opt/hirsel/bin/hirsel\" host ready\n"));
    assert!(default["hirsel-http.socket"].contains("ListenStream=[::]:80\n"));
    assert!(
        default["hirsel-http.socket"]
            .contains("PropagatesStopTo=hirsel-https.socket hirsel-quic.socket\n")
    );
    assert!(default["hirsel-https.socket"].contains("ListenStream=[::]:443\n"));
    assert!(default["hirsel-quic.socket"].contains("ListenDatagram=[::]:443\n"));

    // Behind an existing LB/nginx: HTTP-only non-80 port + custom /var/lib/cenote state.
    let behind_lb = unit_map(
        units(
            exe,
            Path::new("/var/lib/cenote"),
            Ports::parse("8080").unwrap(),
            false,
            None,
        )
        .unwrap(),
    );
    assert_eq!(behind_lb.len(), 2);
    assert!(behind_lb.contains_key("hirsel-http.socket"));
    assert!(!behind_lb.contains_key("hirsel-https.socket"));
    assert!(!behind_lb.contains_key("hirsel-quic.socket"));
    assert!(behind_lb["hirsel-http.socket"].contains("ListenStream=[::]:8080\n"));
    let lb_svc = &behind_lb["hirsel.service"];
    assert!(lb_svc.contains("StateDirectory=cenote hirsel-credentials\n"));
    assert!(lb_svc.contains("WorkingDirectory=/var/lib/cenote\n"));
    assert!(lb_svc.contains("Requires=hirsel-http.socket\n"));
    assert!(lb_svc.contains("Sockets=hirsel-http.socket\n"));
    assert!(lb_svc.contains(
        "ExecStart=\"/opt/hirsel/bin/hirsel\" host run --state \"/var/lib/cenote\" --ports 8080\n"
    ));
    assert!(lb_svc.contains(
        "ExecStartPost=\"/opt/hirsel/bin/hirsel\" host ready --state \"/var/lib/cenote\"\n"
    ));

    // State outside /var/lib uses ReadWritePaths alongside ProtectSystem=strict.
    let outside = unit_map(
        units(
            exe,
            Path::new("/srv/app/hirsel"),
            Ports::parse("8080,8443,8444").unwrap(),
            true,
            None,
        )
        .unwrap(),
    );
    let out_svc = &outside["hirsel.service"];
    assert!(out_svc.contains("StateDirectory=hirsel-credentials\n"));
    assert!(out_svc.contains("ReadWritePaths=\"/srv/app/hirsel\"\n"));
    assert!(out_svc.contains("WorkingDirectory=/srv/app/hirsel\n"));
    assert!(out_svc.contains(
        "ExecStart=\"/opt/hirsel/bin/hirsel\" host run --joined --state \"/srv/app/hirsel\" --ports 8080,8443,8444\n"
    ));
    assert!(outside["hirsel-https.socket"].contains("ListenStream=[::]:8443\n"));
    assert!(outside["hirsel-quic.socket"].contains("ListenDatagram=[::]:8444\n"));
}

#[test]
fn units_generate_founder_fleet_controller_unit_and_wiring() {
    let exe = Path::new("/opt/hirsel/bin/hirsel");
    let listen: SocketAddr = "10.0.0.10:7443".parse().unwrap();
    let generated = unit_map(
        units(
            exe,
            Path::new("/var/lib/cenote"),
            Ports::parse("8080,8443").unwrap(),
            false,
            Some(listen),
        )
        .unwrap(),
    );
    assert_eq!(generated.len(), 5);
    let fleet = generated
        .get(FLEET_CONTROL_UNIT)
        .expect("missing fleet controller unit");
    assert!(fleet.starts_with(MANAGED_HEADER));
    assert!(fleet.contains("Description=Hirsel Fleet controller\n"));
    assert!(fleet.contains("User=hirsel\n"));
    assert!(fleet.contains("StateDirectory=cenote hirsel-credentials\n"));
    assert!(fleet.contains("WorkingDirectory=/var/lib/cenote\n"));
    assert!(fleet.contains(
        "ExecStart=\"/opt/hirsel/bin/hirsel\" fleet control --state \"/var/lib/cenote\" --listen 10.0.0.10:7443 --founder\n"
    ));
    let (unit, service) = fleet.split_once("\n[Service]\n").unwrap();
    assert!(unit.contains("\nStartLimitIntervalSec=60s\n"));
    assert!(unit.contains("\nStartLimitBurst=5\n"));
    assert!(service.contains("\nRestartPreventExitStatus=2 64 65 66 78\n"));
    assert!(service.contains(
        "\nExecStartPost=\"/opt/hirsel/bin/hirsel\" host ready --state \"/var/lib/cenote\" --fleet-only\n"
    ));

    let svc = &generated["hirsel.service"];
    let bucket_settings = "PassEnvironment=HIRSEL_FLEET_BUCKET_ENDPOINT HIRSEL_FLEET_BUCKET_REGION HIRSEL_FLEET_BUCKET_NAME HIRSEL_FLEET_BUCKET_PREFIX\n";
    assert!(fleet.contains(bucket_settings));
    assert!(svc.contains(bucket_settings));
    assert!(svc.contains("Requires=hirsel-http.socket hirsel-https.socket hirsel-quic.socket hirsel-fleet-control.service\n"));
    assert!(svc.contains("After=hirsel-http.socket hirsel-https.socket hirsel-quic.socket hirsel-fleet-control.service\n"));
    assert!(svc.contains("--external-controller\n"));
    assert!(svc.contains(
        "ExecStartPost=\"/opt/hirsel/bin/hirsel\" host ready --state \"/var/lib/cenote\"\n"
    ));
}

#[test]
fn idempotent_managed_unit_upgrade_and_foreign_refusal() {
    let dir = tempfile::tempdir().unwrap();
    let old_exe = Path::new("/opt/hirsel/v0.4.2/bin/hirsel");
    let new_exe = Path::new("/opt/hirsel/v0.4.3/bin/hirsel");

    let apply = |desired: &[(String, String)]| {
        let changes = unit_changes(dir.path(), desired)?;
        apply_units(dir.path(), desired, &changes)?;
        Ok::<_, Error>(changes)
    };

    // 1. Fresh install writes all 4 units.
    let v1 = units(old_exe, Path::new(STATE), Ports::DEFAULT, false, None).unwrap();
    let first = apply(&v1).unwrap();
    assert_eq!(first.changed.len(), 4);
    assert!(first.removed.is_empty());

    // 2. Identical re-run makes zero modifications.
    let repeat = apply(&v1).unwrap();
    assert!(repeat.changed.is_empty());
    assert!(repeat.removed.is_empty());

    // 3. In-place upgrade to new binary + HTTP-only port updates managed units and prunes obsolete managed sockets.
    let v2 = units(
        new_exe,
        Path::new("/var/lib/cenote"),
        Ports::parse("8080").unwrap(),
        false,
        None,
    )
    .unwrap();
    let upgraded = apply(&v2).unwrap();
    assert!(upgraded.changed.contains(&"hirsel.service".to_owned()));
    assert!(upgraded.changed.contains(&"hirsel-http.socket".to_owned()));
    assert!(upgraded.removed.contains(&"hirsel-https.socket".to_owned()));
    assert!(upgraded.removed.contains(&"hirsel-quic.socket".to_owned()));
    assert!(!dir.path().join("hirsel-https.socket").exists());
    assert!(!dir.path().join("hirsel-quic.socket").exists());
    let svc = fs::read_to_string(dir.path().join("hirsel.service")).unwrap();
    assert!(svc.contains("/opt/hirsel/v0.4.3/bin/hirsel"));
    assert!(svc.contains("--ports 8080"));

    // 4. Pre-marker legacy Hirsel-managed units (without "# Managed by hirsel up") also upgrade cleanly.
    let legacy_svc = "[Unit]\nDescription=Hirsel host\n\n[Service]\nUser=hirsel\nExecStart=\"/old/bin/hirsel\" host run\n";
    fs::write(dir.path().join("hirsel.service"), legacy_svc).unwrap();
    let from_legacy = apply(&v2).unwrap();
    assert_eq!(from_legacy.changed, vec!["hirsel.service".to_owned()]);
    assert!(
        fs::read_to_string(dir.path().join("hirsel.service"))
            .unwrap()
            .starts_with(MANAGED_HEADER)
    );

    // 5. Foreign non-Hirsel unit file MUST be refused with zero partial writes to other units!
    let foreign_body = "[Unit]\nDescription=Custom site nginx proxy\n\n[Socket]\nListenStream=80\n";
    fs::write(dir.path().join("hirsel-http.socket"), foreign_body).unwrap();
    let svc_before = fs::read_to_string(dir.path().join("hirsel.service")).unwrap();
    let v3 = units(
        Path::new("/opt/hirsel/v0.4.4/bin/hirsel"),
        Path::new(STATE),
        Ports::DEFAULT,
        false,
        None,
    )
    .unwrap();
    let err = apply(&v3).unwrap_err();
    assert!(
        err.to_string().contains("contains a different unit"),
        "unexpected error: {err}"
    );
    // Preflight prevented mutating hirsel.service or creating new sockets!
    assert_eq!(
        fs::read_to_string(dir.path().join("hirsel.service")).unwrap(),
        svc_before
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("hirsel-http.socket")).unwrap(),
        foreign_body
    );
    assert!(!dir.path().join("hirsel-https.socket").exists());
}

#[test]
fn invitation_reads_file_from_existing_pairing_socket_and_refuses_when_missing() {
    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    fs::set_permissions(state.path(), fs::Permissions::from_mode(0o700)).unwrap();

    // Missing socket reports actionable configuration message.
    let missing = read_invitation(state.path(), Duration::from_millis(200))
        .err()
        .unwrap();
    assert!(
        missing.to_string().contains("host.operator_listen"),
        "unexpected error: {missing}"
    );

    let sock_path = state.path().join(pairing::LOCAL_SOCKET);
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();
    let invitation = pairing::Invitations::default()
        .issue(&vec![7; hirsel_core_net::mldsa65::KEY_LEN])
        .unwrap();
    let bytes = invitation.encode();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(&bytes).unwrap();
    });
    let got = read_invitation(state.path(), Duration::from_secs(2)).unwrap();
    server.join().unwrap();
    assert!(got.encode() == invitation.encode());

    // Insecure socket permissions (0644) must be refused.
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o644)).unwrap();
    let bad_mode = read_invitation(state.path(), Duration::from_millis(200))
        .err()
        .unwrap();
    assert!(
        bad_mode.to_string().contains("0600"),
        "unexpected error: {bad_mode}"
    );
}

#[test]
fn host_ready_fast_fails_when_mainpid_exits_and_succeeds_when_catalog_and_fleet_answer() {
    // 1. Parse /proc/<pid>/stat even when comm contains spaces and parentheses.
    let stat =
        "4242 (hirsel (host) run) Z 1 4242 4242 0 -1 4194304 10 0 0 0 0 0 0 0 20 0 1 0 987654 0 0";
    assert_eq!(parse_proc_stat(stat), Some(('Z', 987654)));

    // 2. Fast-fail when MAINPID exits early (both zombie before wait and reaped after wait).
    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    fs::set_permissions(state.path(), fs::Permissions::from_mode(0o700)).unwrap();

    let mut child = Command::new("/bin/sh")
        .args(["-c", "sleep 0.15; exit 1"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let child_pid = child.id() as libc::pid_t;
    let main_proc = MainProcess::from_pid(child_pid, HOST_UNIT).unwrap();
    let started = Instant::now();
    let err = ready_loop(
        state.path(),
        Some(&main_proc),
        Duration::from_millis(20),
        |_| Ok(false),
    )
    .unwrap_err();
    let elapsed = started.elapsed();
    let _ = child.wait();
    assert!(
        elapsed < Duration::from_secs(3),
        "host ready hung instead of fast-failing: {elapsed:?}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains(&child_pid.to_string()) && msg.contains("exited"),
        "diagnostic should name dead PID {child_pid}: {msg}"
    );

    // Reaped PID fails immediately in MainProcess::from_pid too.
    let already_dead = MainProcess::from_pid(child_pid, HOST_UNIT).unwrap_err();
    assert!(
        already_dead.to_string().contains(&child_pid.to_string()),
        "expected dead PID in diagnostic: {already_dead}"
    );

    // 3. Succeeds cleanly when live MAINPID + operator.sock (Ask::Identify -> Catalog) + fleet.sock answer.
    let envelope = hirsel_core_driver::code_admission::limits::control_limits();
    let policy =
        crate::launch_settings::HostPolicy::resolve(&mut Default::default(), None).unwrap();
    crate::launcher::admit::write_envelope(state.path(), &envelope, policy).unwrap();

    let op_sock = state.path().join(hirsel_bundled::OPERATOR_SOCKET);
    let listener = UnixListener::bind(&op_sock).unwrap();
    fs::set_permissions(&op_sock, fs::Permissions::from_mode(0o600)).unwrap();
    let fleet_sock = state.path().join("fleet.sock");
    let _fleet_listener = UnixListener::bind(&fleet_sock).unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = stop.clone();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut size_buf = [0u8; 4];
        stream.read_exact(&mut size_buf).unwrap();
        let size = u32::from_le_bytes(size_buf) as usize;
        let mut req_buf = vec![0u8; size];
        stream.read_exact(&mut req_buf).unwrap();
        assert!(matches!(Ask::decode(&req_buf).unwrap(), Ask::Identify));
        let reply = Answer::Catalog(1, 2).encode();
        stream
            .write_all(&(reply.len() as u32).to_le_bytes())
            .unwrap();
        stream.write_all(&reply).unwrap();
        stop_srv.store(true, Ordering::Relaxed);
    });

    let self_proc = MainProcess::from_pid(std::process::id() as libc::pid_t, HOST_UNIT).unwrap();
    let mut probed = false;
    ready_loop(
        state.path(),
        Some(&self_proc),
        Duration::from_millis(20),
        |dir| {
            probed = dir.join("fleet.sock").exists();
            Ok(probed)
        },
    )
    .unwrap();
    server.join().unwrap();
    assert!(stop.load(Ordering::Relaxed));
    assert!(probed);
}

#[test]
fn legacy_sockets_pass_live_port_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let tcp = std::net::TcpListener::bind("[::]:0").unwrap();
    let tls = std::net::TcpListener::bind("[::]:0").unwrap();
    let quic = std::net::UdpSocket::bind("[::]:0").unwrap();
    let ports = Ports {
        http: tcp.local_addr().unwrap().port(),
        https: Some(tls.local_addr().unwrap().port()),
        quic: Some(quic.local_addr().unwrap().port()),
    };
    let desired = units(
        Path::new("/opt/hirsel/bin/hirsel"),
        Path::new(STATE),
        ports,
        false,
        None,
    )
    .unwrap();
    for (name, body) in &desired {
        fs::write(
            dir.path().join(name),
            body.strip_prefix(MANAGED_HEADER).unwrap(),
        )
        .unwrap();
    }
    let properties = |unit: &str| {
        let (kind, port) = match unit {
            "hirsel-http.socket" => ("Stream", ports.http),
            "hirsel-https.socket" => ("Stream", ports.https.unwrap()),
            "hirsel-quic.socket" => ("Datagram", ports.quic.unwrap()),
            _ => panic!("unexpected socket {unit}"),
        };
        Ok(format!(
            "BindIPv6Only=both\nListen=[::]:{port} ({kind})\nActiveState=active\nFragmentPath={}\n",
            dir.path().join(unit).display(),
        ))
    };
    check_ports(dir.path(), ports, properties).unwrap();
    assert!(
        check_ports(dir.path(), ports, |_| Ok("ActiveState=inactive\n".into()))
            .unwrap_err()
            .to_string()
            .contains("cannot reserve http port")
    );
    let other_fragment = dir.path().join("foreign.socket");
    fs::write(&other_fragment, "").unwrap();
    assert!(
        check_ports(dir.path(), ports, |unit| {
            Ok(properties(unit)?.replace(
                &dir.path().join(unit).display().to_string(),
                &other_fragment.display().to_string(),
            ))
        })
        .unwrap_err()
        .to_string()
        .contains("cannot reserve http port")
    );

    let changes = unit_changes(dir.path(), &desired).unwrap();
    apply_units(dir.path(), &desired, &changes).unwrap();
    for (name, body) in &desired {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), *body);
    }

    fs::write(
        dir.path().join("hirsel-http.socket"),
        format!("[Socket]\nListenStream=[::]:{}\n", ports.http),
    )
    .unwrap();
    assert!(check_ports(dir.path(), ports, properties).is_err());
}

#[test]
fn up_surfaces_an_exit_two_controller_refusal_before_starting_the_host() {
    const REFUSAL: &str = "hirsel fleet control: the Fleet bucket test cannot be inspected: grant the controller s3:GetBucketVersioning and s3:GetLifecycleConfiguration";
    const INVOCATION: &str = "b17298aaec614dbf89d500ee81e56a51";
    let dir = tempfile::tempdir().unwrap();
    let desired = units(
        Path::new("/opt/hirsel/bin/hirsel"),
        Path::new(STATE),
        Ports::DEFAULT,
        false,
        Some("127.0.0.1:7443".parse().unwrap()),
    )
    .unwrap();
    let changes = unit_changes(dir.path(), &desired).unwrap();
    let error = reconcile_units(
        dir.path(),
        &desired,
        changes,
        |args| match args {
            ["daemon-reload"] | ["stop", HTTP_SOCKET] => Ok(()),
            ["restart", FLEET_CONTROL_UNIT] => {
                Err("Controller start job failed with status=2/INVALIDARGUMENT".into())
            }
            _ => panic!("started or enabled a service after controller refusal: {args:?}"),
        },
        |program, args| match (program, args) {
            (
                "/usr/bin/systemctl",
                [
                    "show",
                    "--property=InvocationID",
                    "--value",
                    FLEET_CONTROL_UNIT,
                ],
            ) => Ok(format!("{INVOCATION}\n")),
            (
                "/usr/bin/journalctl",
                [
                    "--boot",
                    "--no-pager",
                    "--output=cat",
                    "--lines=1",
                    "--grep=^hirsel fleet control: ",
                    invocation,
                ],
            ) => {
                assert_eq!(*invocation, format!("_SYSTEMD_INVOCATION_ID={INVOCATION}"));
                Ok(format!("{REFUSAL}\n"))
            }
            _ => panic!("unexpected diagnostic command: {program} {args:?}"),
        },
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Controller start job failed with status=2/INVALIDARGUMENT\n{REFUSAL}")
    );
}

#[test]
fn interrupted_upgrade_restarts_changed_units_and_then_becomes_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new("/opt/hirsel/bin/hirsel");
    let state = Path::new(STATE);
    let old = units(
        exe,
        state,
        Ports::parse("8080").unwrap(),
        false,
        Some("127.0.0.1:7443".parse().unwrap()),
    )
    .unwrap();
    let old_changes = unit_changes(dir.path(), &old).unwrap();
    apply_units(dir.path(), &old, &old_changes).unwrap();
    let desired = units(
        exe,
        state,
        Ports::parse("8081").unwrap(),
        false,
        Some("127.0.0.1:7444".parse().unwrap()),
    )
    .unwrap();
    let reconcile = |systemctl: &mut dyn FnMut(&[&str]) -> Result<(), Error>| {
        let changes = unit_changes(dir.path(), &desired)?;
        reconcile_units(dir.path(), &desired, changes, systemctl, |_, _| {
            panic!("unexpected controller diagnostic request")
        })
    };
    let err = reconcile(&mut |args| {
        assert_eq!(args, ["daemon-reload"]);
        Err("interrupted before daemon-reload".into())
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "interrupted before daemon-reload");
    for (name, body) in &desired {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), *body);
    }

    let err = reconcile(&mut |args| {
        if args == ["daemon-reload"] {
            return Ok(());
        }
        assert_eq!(args, ["stop", HTTP_SOCKET]);
        Err("interrupted after daemon-reload".into())
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "interrupted after daemon-reload");

    let mut commands = Vec::new();
    reconcile(&mut |args| {
        commands.push(args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        commands,
        [
            vec!["daemon-reload"],
            vec!["stop", HTTP_SOCKET],
            vec!["restart", FLEET_CONTROL_UNIT],
            vec!["start", "hirsel.service"],
            vec!["enable", FLEET_CONTROL_UNIT],
            vec!["enable", "hirsel.service"],
        ]
    );

    reconcile(&mut |args| {
        assert!(!matches!(args[0], "restart" | "stop"), "{args:?}");
        Ok(())
    })
    .unwrap();
}

#[test]
fn published_custom_join_state_is_transferred_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("host");
    fs::create_dir_all(state.join("fleet")).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(state.join("fleet/enrollment"), "enrollment").unwrap();
    fs::write(state.join("catalog"), "catalog").unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("untouched"), "").unwrap();
    std::os::unix::fs::symlink(&outside, state.join("link")).unwrap();

    let (uid, gid) = (crate::operator::operator_uid() ^ 1, 21);
    let mut transferred = Vec::new();
    ensure_custom_state_dir(
        &state,
        true,
        || Ok((uid, gid)),
        |path, got_uid, got_gid| {
            assert_eq!((got_uid, got_gid), (uid, gid));
            transferred.push(path.strip_prefix(&state).unwrap().to_owned());
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(transferred.last(), Some(&PathBuf::new()));
    transferred.sort();
    assert_eq!(
        transferred,
        ["", "catalog", "fleet", "fleet/enrollment", "link"].map(PathBuf::from)
    );
}

#[test]
fn invitation_waits_for_the_pairing_listener() {
    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = state.path().join(pairing::LOCAL_SOCKET);
    let invite = pairing::Invitations::default()
        .issue(&vec![3; hirsel_core_net::mldsa65::KEY_LEN])
        .unwrap();
    let bytes = invite.encode();
    drop(UnixListener::bind(&path).unwrap());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let server = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        fs::remove_file(&path).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let staged = path.with_extension("staged");
        let listener = UnixListener::bind(&staged).unwrap();
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(staged, path).unwrap();
        let (mut client, _) = listener.accept().unwrap();
        client.write_all(&bytes).unwrap();
    });
    let received = read_invitation(state.path(), Duration::from_secs(2)).unwrap();
    assert!(received.encode() == invite.encode());
    server.join().unwrap();
}

#[test]
fn joined_host_retries_enroll_after_a_read_timeout() {
    use crate::operator::{BucketCoordinates, Node, Seed};

    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    crate::launcher::admit::write_envelope(
        state.path(),
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let seed = Seed {
        controller: vec![1; 32],
        fleet_key: vec![2; 32],
        bucket: BucketCoordinates {
            endpoint: "https://s3.example".into(),
            aws_region: "auto".into(),
            name: "places".into(),
            prefix: "fleet/".into(),
        },
    };
    let ask = Ask::Enroll(7, seed.clone(), vec![3; 32], vec![4; 64]);
    fs::create_dir(state.path().join("fleet")).unwrap();
    fs::write(
        state.path().join("fleet/enrollment"),
        serde_json::to_vec(&serde_json::json!({
            "invitation": vec![0; 32], "listen": "127.0.0.1:7443", "request": ask.encode()
        }))
        .unwrap(),
    )
    .unwrap();
    let path = state.path().join(hirsel_bundled::OPERATOR_SOCKET);
    let listener = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    let server = std::thread::spawn(move || {
        let read = |client: &mut UnixStream| {
            let mut size = [0; 4];
            client.read_exact(&mut size).unwrap();
            let mut bytes = vec![0; u32::from_le_bytes(size) as usize];
            client.read_exact(&mut bytes).unwrap();
            assert_eq!(Ask::decode(&bytes).unwrap(), ask);
        };
        let (mut slow, _) = listener.accept().unwrap();
        read(&mut slow);
        // Keep the first exchange open without answering. The retry must send
        // the same stored enrollment on a new connection.
        let (mut retry, _) = listener.accept().unwrap();
        read(&mut retry);
        let reply = Answer::Node(Node {
            enrolled: Some(7),
            incarnation: 1,
            max_places: 1,
            places: 0,
            reserved: 0,
            reservations: vec![],
            assignments: vec![],
            seed: Some(seed),
            link_identity_missing: false,
            stream_owed: vec![],
            owed_count: 0,
            asking: 0,
            asking_oldest_ms: 0,
            refused: 0,
            hot: 0,
            resident_bytes: 0,
            wanted_bytes: 0,
            capacity_bytes: 0,
            awake: vec![],
            region: None,
            journal_ready: false,
            dedicated_total: 0,
            net: crate::operator::NodeNetCapabilities {
                tcp_kernel_bytes_total: 0,
                udp_kernel_bytes_total: 0,
                busy_poll_us_max: 0,
                hw_timestamps: false,
            },
        })
        .encode();
        retry
            .write_all(&(reply.len() as u32).to_le_bytes())
            .unwrap();
        retry.write_all(&reply).unwrap();
    });

    ready_loop(state.path(), None, Duration::from_millis(20), |_| {
        panic!("joined readiness waits for an enrolled Node");
    })
    .unwrap();
    server.join().unwrap();
}

#[test]
fn inactive_host_replaces_surviving_sockets_and_disables_removed_units() {
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new("/opt/hirsel/bin/hirsel");
    let state = Path::new(STATE);
    let old = units(
        exe,
        state,
        Ports::parse("8080").unwrap(),
        false,
        Some("127.0.0.1:7443".parse().unwrap()),
    )
    .unwrap();
    let old_changes = unit_changes(dir.path(), &old).unwrap();
    apply_units(dir.path(), &old, &old_changes).unwrap();
    let desired = units(exe, state, Ports::parse("8081").unwrap(), false, None).unwrap();
    let changes = unit_changes(dir.path(), &desired).unwrap();
    let fleet_unit = dir.path().join(FLEET_CONTROL_UNIT);
    let mut commands = Vec::new();
    reconcile_units(
        dir.path(),
        &desired,
        changes,
        |args| {
            if args.ends_with(&[FLEET_CONTROL_UNIT]) {
                assert!(fleet_unit.is_file(), "{args:?} requires the installed unit");
            }
            if args == ["daemon-reload"] {
                assert!(!fleet_unit.exists());
            }
            commands.push(args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
            Ok(())
        },
        |_, _| panic!("unexpected controller diagnostic request"),
    )
    .unwrap();
    assert_eq!(
        commands,
        [
            vec!["stop", FLEET_CONTROL_UNIT],
            vec!["disable", FLEET_CONTROL_UNIT],
            vec!["daemon-reload"],
            vec!["stop", HTTP_SOCKET],
            vec!["start", "hirsel.service"],
            vec!["enable", "hirsel.service"],
        ]
    );
}

#[test]
fn fleet_readiness_does_not_wait_for_a_stalled_probe() {
    let child = Command::new("/bin/sleep").arg("3").spawn().unwrap();
    assert!(!super::ready::wait_for_fleet_status(child, None).unwrap());
}
