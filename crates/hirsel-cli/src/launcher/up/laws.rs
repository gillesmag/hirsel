use super::ready::{MainProcess, ready_loop};
use super::*;
use crate::host::parse_proc_stat;
use crate::launcher::session::Wire;
use crate::operator::{Answer, Ask};
use crate::operator_cli::pairing;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
fn up_config_defaults_and_exclusions() {
    use hirsel_cli_args::UpOption;

    let default = UpConfig::parse(&[]).unwrap();
    assert_eq!(default.state, PathBuf::from(STATE));
    assert_eq!(default.units, PathBuf::from(DEFAULT_UNITS));
    assert_eq!(default.ports, Ports::DEFAULT);
    assert_eq!(default.fleet_listen, None);
    assert!(!default.print_pin);
    assert!(!default.runner);

    let custom = UpConfig::parse(&[
        UpOption::HostState("/var/lib/cenote".into()),
        UpOption::UpUnits("/tmp/systemd-units".into()),
        UpOption::UpPorts("8080".into()),
        UpOption::UpFleetListen("10.0.0.1:7443".into()),
        UpOption::PrintPin,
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
    assert!(custom.print_pin);

    // Runner conflicts with serving flags; join conflicts with founder --fleet-listen.
    assert!(
        UpConfig::parse(&[
            UpOption::HostRole("runner".into()),
            UpOption::Join("hj1_abc".into()),
        ])
        .is_err()
    );
    assert!(UpConfig::parse(&[UpOption::HostRole("runner".into()), UpOption::PrintPin,]).is_err());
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
    assert!(svc.contains("StateDirectory=hirsel hirsel-credentials\n"));
    assert!(!svc.contains("ReadWritePaths="));
    assert!(svc.contains("WorkingDirectory=/var/lib/hirsel\n"));
    assert!(svc.contains("ExecStart=\"/opt/hirsel/bin/hirsel\" host run\n"));
    assert!(svc.contains("ExecStartPost=\"/opt/hirsel/bin/hirsel\" host ready\n"));
    assert!(default["hirsel-http.socket"].contains("ListenStream=[::]:80\n"));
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

    let svc = &generated["hirsel.service"];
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

    // 1. Fresh install writes all 4 units.
    let v1 = units(old_exe, Path::new(STATE), Ports::DEFAULT, false, None).unwrap();
    let first = apply_units(dir.path(), &v1, OPTIONAL_MANAGED_UNITS).unwrap();
    assert_eq!(first.changed.len(), 4);
    assert!(first.removed.is_empty());

    // 2. Identical re-run makes zero modifications.
    let repeat = apply_units(dir.path(), &v1, OPTIONAL_MANAGED_UNITS).unwrap();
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
    let upgraded = apply_units(dir.path(), &v2, OPTIONAL_MANAGED_UNITS).unwrap();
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
    let from_legacy = apply_units(dir.path(), &v2, OPTIONAL_MANAGED_UNITS).unwrap();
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
    let err = apply_units(dir.path(), &v3, OPTIONAL_MANAGED_UNITS).unwrap_err();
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
fn print_pin_reads_code_from_existing_pairing_socket_and_refuses_when_missing() {
    let state = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    fs::set_permissions(state.path(), fs::Permissions::from_mode(0o700)).unwrap();

    // Missing socket reports actionable configuration message.
    let missing = read_pairing_code(state.path(), Duration::from_millis(200)).unwrap_err();
    assert!(
        missing.to_string().contains("host.operator_listen"),
        "unexpected error: {missing}"
    );

    // Bind the real pairing socket path using the exact pairing::Codes custody generator.
    let sock_path = state.path().join(pairing::LOCAL_SOCKET);
    let listener = UnixListener::bind(&sock_path).unwrap();
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

    let codes = Arc::new(Mutex::new(pairing::Codes::default()));
    let issued = Arc::new(Mutex::new(String::new()));
    let codes_srv = codes.clone();
    let issued_srv = issued.clone();
    let server = std::thread::spawn(move || {
        // First connection simulates brief empty EOF before broker session attaches;
        // second connection issues the real SPAKE2 code.
        let (stream1, _) = listener.accept().unwrap();
        drop(stream1);
        let (mut stream2, _) = listener.accept().unwrap();
        let code = codes_srv.lock().unwrap().issue(Instant::now()).unwrap();
        *issued_srv.lock().unwrap() = code.clone();
        stream2.write_all(code.as_bytes()).unwrap();
    });

    let got = read_pairing_code(state.path(), Duration::from_secs(2)).unwrap();
    server.join().unwrap();
    let expected = issued.lock().unwrap().clone();
    assert_eq!(got, expected);
    assert!(is_valid_pairing_code(&got));

    // Insecure socket permissions (0644) must be refused.
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o644)).unwrap();
    let bad_mode = read_pairing_code(state.path(), Duration::from_millis(200)).unwrap_err();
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
    let main_proc = MainProcess::from_pid(child_pid).unwrap();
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
    let already_dead = MainProcess::from_pid(child_pid).unwrap_err();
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

    let self_proc = MainProcess::from_pid(std::process::id() as libc::pid_t).unwrap();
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
