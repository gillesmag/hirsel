use super::super::context::Target;
use crate::launcher::session::{Group, Wire};
use crate::operator::{self, Answer, Ask, Input, Pause, Phase, Preview, Report};
use serde_json::Value;
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::fd::AsRawFd,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const REQUEST: [u8; 16] = [0xab; 16];
const A: u128 = 0x123456789abcdef0123456789abcdef0;
const B: u128 = 0x123456789abcdef0123456789abcdef1;

fn frame(socket: &mut UnixStream) -> Option<Ask> {
    let mut size = [0; 4];
    if socket.read(&mut size[..1]).unwrap() == 0 {
        return None;
    }
    socket.read_exact(&mut size[1..]).unwrap();
    let mut body = vec![0; u32::from_le_bytes(size) as usize];
    socket.read_exact(&mut body).unwrap();
    Some(Ask::decode(&body).unwrap())
}
fn send(socket: &mut UnixStream, reply: Answer) {
    let bytes = reply.encode();
    socket
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .unwrap();
    socket.write_all(&bytes).unwrap();
}
fn listen(state: &Path) -> UnixListener {
    fs::create_dir_all(state).unwrap();
    fs::set_permissions(state, fs::Permissions::from_mode(0o700)).unwrap();
    crate::launcher::admit::write_envelope(
        &state,
        &hirsel_core_driver::code_admission::limits::control_limits(),
        Default::default(),
    )
    .unwrap();
    let path = state.join("operator.sock");
    let socket = UnixListener::bind(&path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    socket
}
fn host(listener: UnixListener, id: u128, read: bool) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        assert_eq!(frame(&mut socket), Some(Ask::Identify));
        let (hi, lo) = ((id >> 64) as u64, id as u64);
        send(&mut socket, Answer::Catalog(hi, lo));
        let received = frame(&mut socket);
        if !read {
            assert_eq!(received, None, "stale pin sent a domain request");
            return;
        }
        assert_eq!(
            received,
            Some(Ask::Pinned(hi, lo, Ask::Status(REQUEST.to_vec()).encode()))
        );
        let group = Group {
            name: "orders".into(),
            incarnation: u64::MAX,
        };
        let report = Report {
            pause: Pause::NotStarted,
            fetch_ns: Some(u64::MAX - 1),
            assemble_ns: None,
            preview: Preview::default(),
        };
        send(
            &mut socket,
            Answer::State(
                REQUEST.to_vec(),
                operator::Principal::Uid(operator::operator_uid()),
                group,
                Input::Publication(vec![4; 32]),
                Phase::Installed(u64::MAX, vec![5; 32], report),
            ),
        );
    })
}
fn document(bytes: &[u8], exit: i32) -> Value {
    assert_eq!(bytes.last(), Some(&b'\n'), "{bytes:?}");
    assert_eq!(bytes.iter().filter(|b| **b == b'\n').count(), 1);
    let v: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(v["v"], 2);
    assert_eq!(v["exit"], exit);
    for k in [
        "v",
        "command",
        "contract",
        "exit",
        "exit_class",
        "outcome",
        "result",
        "error",
        "diagnostics",
        "next",
    ] {
        assert!(v.get(k).is_some(), "{k}");
    }
    v
}

fn catalog_law(exe: &Path, tmp: &Path) {
    crate::openat2_required::require();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let inputs = tmp.join("inputs.json");
    let make = Command::new("python3").current_dir(&repo)
        .env("PYTHONPATH", repo.join("core/tools"))
        .args(["-c", "from store_tests import inputs, ROOT; import json; print(json.dumps(inputs(ROOT, tests=True, package='platform')))"])
        .stdout(fs::File::create(&inputs).unwrap()).status().unwrap();
    assert!(make.success());
    let fixture = "platform@1/platform/replaced_catalog";
    let result = Command::new(exe)
        .current_dir(tmp)
        .env("XDG_CONFIG_HOME", tmp.join("isolated-config"))
        .args(["test", "--source-core", "--source-std", "--inputs"])
        .arg(inputs)
        .args([
            "--grant", "Clock", "--grant", "Tasks", "--grant", "Random", "--dir",
        ])
        .arg(tmp)
        .args([
            "--set",
            "tests.root_limit=134217728",
            "--exact",
            fixture,
            "--rerun",
            "--json",
            "--runtime",
        ])
        .arg(repo.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap()))
        .arg("--cc")
        .arg(
            std::path::PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap())
                .join("bin/clang"),
        )
        .arg("--store")
        .arg(tmp.join("build-store"))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}: {}",
        String::from_utf8_lossy(&result.stderr),
        String::from_utf8_lossy(&result.stdout)
    );
    let report = serde_json::from_slice::<Value>(&result.stdout).unwrap()["result"].take();
    let rows = report["tests"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["definition"], fixture);
    assert_eq!(rows[0]["source"], "executed");
    assert_eq!(rows[0]["passed"], true);
}

fn workload(observed_at: u64, age_ms: u64) -> Answer {
    Answer::Workload(operator::Workload {
        group: Group {
            name: "orders".into(),
            incarnation: 7,
        },
        observed_at,
        age_ms,
        activation: 1,
        assembly: vec![7; 32],
        generation: Some(1),
        store_id: None,
        health: operator::Health::Serving,
        operation: None,
        class_rollouts: Vec::new(),
        template_failure: None,
        rss: None,
        mailbox_depth: None,
        last_exit: None,
        owed: vec![
            operator::Owing {
                duty: operator::Duty::Projector("search".into()),
                cause: operator::OwedCause::Capacity,
                for_ms: 4_000,
            },
            operator::Owing {
                duty: operator::Duty::Scrub,
                cause: operator::OwedCause::Transient,
                for_ms: 250,
            },
        ],
    })
}

fn pin_file(path: &Path, state: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let document = serde_json::json!({"active":"test","entries":{"test":{
        "kind":"local", "state":state, "authority":format!("{A:032x}"),
    }}});
    fs::write(path, document.to_string()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn status_host(
    listener: UnixListener,
    id: u128,
    rows: Vec<(u64, u64)>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let (hi, lo) = ((id >> 64) as u64, id as u64);
        for (observed_at, age_ms) in rows {
            let (mut socket, _) = listener.accept().unwrap();
            assert_eq!(frame(&mut socket), Some(Ask::Identify));
            send(&mut socket, Answer::Catalog(hi, lo));
            assert_eq!(
                frame(&mut socket),
                Some(Ask::Pinned(
                    hi,
                    lo,
                    Ask::Workload("orders".into(), None).encode()
                ))
            );
            send(&mut socket, workload(observed_at, age_ms));
        }
    })
}

pub(super) fn ready_age_survives_backward_wall_step() {
    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();
    let state = root.join("authority");
    let listener = listen(&state);
    let wall_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let first_stamp = wall_ms + 3_600_000;
    let second_stamp = wall_ms + 1_800_000;
    let peer = status_host(
        listener,
        A,
        vec![(first_stamp, 1_000), (second_stamp, 6_000)],
    );

    let config = root.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(config.join("hirsel"), fs::Permissions::from_mode(0o700)).unwrap();
    pin_file(&config.join("hirsel/contexts.json"), &state);

    let run = |exit: i32| {
        let out = Command::new(&exe)
            .current_dir(&root)
            .env("XDG_CONFIG_HOME", &config)
            .args(["status", "--group", "orders", "--ready", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(exit),
            "{}: {}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        document(&out.stdout, exit)
    };
    let first = run(0);
    let second = run(75);
    assert_eq!(first["result"]["age_ms"], "1000");
    assert_eq!(first["result"]["stale"], false);
    assert_eq!(
        first["result"]["owed"],
        serde_json::json!([
            {"duty":"projector", "projector":"search", "cause":"capacity", "for_ms":"4000"},
            {"duty":"scrub", "cause":"transient", "for_ms":"250"},
        ])
    );
    assert_eq!(second["result"]["age_ms"], "6000");
    assert_eq!(second["result"]["stale"], true);
    peer.join().unwrap();
}

pub(super) fn resolve_identify_read() {
    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();
    let project = root.join("project");
    let route = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let unwanted = listen(&project);
    let control = UnixListener::bind(project.join("launcher.sock")).unwrap();
    fs::write(
        project.join("hirsel.hcfg"),
        format!(
            "[operator]\nstate={project:?}\n[registry]\nurl='http://{}'\n",
            route.local_addr().unwrap()
        ),
    )
    .unwrap();
    let config = root.join("config");
    let cli = |args: &[&str]| {
        let mut cmd = Command::new(&exe);
        cmd.current_dir(&project)
            .env("XDG_CONFIG_HOME", &config)
            .args(args);
        cmd
    };
    let run = |args: &[&str], exit: i32| {
        let out = cli(args).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(exit),
            "{args:?}: {}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        document(&out.stdout, exit)
    };
    let unknown = run(&["no-such-command", "--json"], 2);
    let (master, slave) = hirsel_driver_fixtures::pty();
    let status = cli(&["no-such-command", "--json"])
        .stdin(slave.try_clone().unwrap())
        .stderr(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2), "{status}");
    // Darwin can discard unread output when the last slave closes. Keep ours
    // open while draining the master after the child exits.
    // SAFETY: the test owns the live PTY master.
    assert_eq!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    let mut bytes = Vec::new();
    let result = fs::File::from(master).read_to_end(&mut bytes);
    assert!(result.is_ok() || result.unwrap_err().kind() == std::io::ErrorKind::WouldBlock);
    drop(slave);
    assert_eq!(document(&bytes, 2), unknown);
    let guest = cli(&["no-such-command", "--", "--json"]).output().unwrap();
    assert_eq!(guest.status.code(), Some(2));
    assert!(guest.stdout.is_empty());
    let spec = run(&["help", "op", "get", "--json"], 0)["result"].clone();
    assert!(spec["$defs"].is_object());
    let mut spec_entry = spec.clone();
    spec_entry.as_object_mut().unwrap().remove("$defs");
    let all = run(&["help", "--json"], 0);
    assert!(all["result"]["defs"].is_object());
    assert!(
        all["result"]["commands"]
            .as_array()
            .unwrap()
            .contains(&spec_entry)
    );
    assert_eq!(
        spec["operands"],
        "host/CATALOG/REQUEST, store/ATTEMPT or @RECEIPT.json"
    );
    assert_eq!(spec["result"]["target_kind"], "host");
    assert_eq!(spec["result"]["credential_bearing"], false);
    let names: Vec<_> = spec["options"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|v| v["names"].as_array().unwrap())
        .collect();
    for expected in ["--json", "--context", "--help"] {
        assert!(names.iter().any(|v| **v == expected));
    }
    let id = format!("host/{A:032x}/{}", hirsel_core_ids::hex::encode(&REQUEST));
    let args = ["op", "get", &id, "--json"];
    run(&args, 2);
    run(&["op", "get", &id, "--context", "--json"], 2);
    assert_eq!(run(&["--json", "no-such-command"], 2), unknown);
    run(&["op", "get", "bad", "--json"], 2);
    run(
        &[
            "op",
            "get",
            &id,
            "--state",
            project.to_str().unwrap(),
            "--json",
        ],
        2,
    );
    for probe in [&unwanted, &control] {
        probe.set_nonblocking(true).unwrap();
        assert_eq!(
            probe.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
    route.set_nonblocking(true).unwrap();
    assert_eq!(
        route.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let state = root.join("authority");
    let retired = root.join("job-context.hcfg");
    fs::write(&retired, br#"user_v1.Config(default_context: Some("job"), contexts: [("job", Host(state: "/srv/host", catalog_id: "00000000000000000000000000000001", principal: Uid(1001)))], routes: [])"#).unwrap();
    fs::set_permissions(&retired, fs::Permissions::from_mode(0o600)).unwrap();
    let invalid = run(
        &[
            "op",
            "get",
            &id,
            "--context",
            retired.to_str().unwrap(),
            "--json",
        ],
        2,
    );
    assert_eq!(invalid["error"]["field"], "context");
    pin_file(&config.join("hirsel/contexts.json"), &state);
    let peer = host(listen(&state), A, true);
    let observed = run(&args, 0);
    peer.join().unwrap();
    assert_eq!(observed["operation"]["id"], id);
    assert_eq!(observed["target"]["group"], "orders");
    assert_eq!(observed["target"]["incarnation"], u64::MAX.to_string());
    assert_eq!(observed["outcome"]["effect"], "committed");
    assert_eq!(
        observed["result"]["report"]["fetch_ns"],
        (u64::MAX - 1).to_string()
    );
    fs::rename(&state, root.join("old")).unwrap();
    let replaced = listen(&state);
    let peer = host(replaced.try_clone().unwrap(), B, false);
    let pin = root.join("contexts.json");
    pin_file(&pin, &state);
    let refused = run(
        &[
            "op",
            "get",
            &id,
            "--context",
            pin.to_str().unwrap(),
            "--json",
        ],
        2,
    );
    assert_eq!(refused["error"]["field"], "context");
    peer.join().unwrap();
    let peer = host(replaced, B, false);
    let target = Target::resolve(pin.to_str()).ok().unwrap();
    let write = Ask::Confirm(
        REQUEST.to_vec(),
        crate::launcher::session::Attempt { hi: 1, lo: 2 },
        vec![1; 32],
    );
    assert!(target.exchange(A, &write).is_err());
    peer.join().unwrap();
    assert_eq!(
        route.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    catalog_law(&exe, &root);
}

pub(super) fn builtin_certs_group_parity_across_ps_status_and_logs() {
    use crate::operator::{EventPage, Health, Lifecycle, LifecycleEvent, Workload};

    let exe = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").expect("bare driver"))
        .canonicalize()
        .unwrap();
    let temp = crate::operator_cli::test_root::operator_test_root();
    let root = temp.path().to_owned();
    let state = root.join("authority");
    let listener = listen(&state);

    let certs_row = || Workload {
        group: Group {
            name: "certs@1".into(),
            incarnation: 2,
        },
        observed_at: 1_700_000_000_000,
        age_ms: 250,
        activation: 1,
        assembly: crate::launcher::CERTS_ASSEMBLY.to_vec(),
        generation: Some(3),
        store_id: None,
        health: Health::Serving,
        operation: None,
        class_rollouts: Vec::new(),
        template_failure: None,
        last_exit: Some(operator::WorkloadExit {
            generation: 2,
            status: crate::launcher::session::Status::Signal(9),
            oom_kills: Some(1),
        }),
        rss: Some(operator::ResidentMemory {
            sampled_at: 1_700_000_000_007,
            bytes: 32_768,
        }),
        mailbox_depth: Some(operator::MailboxDepth {
            sampled_at: 1_700_000_000_005,
            depth: 0,
        }),
        owed: Vec::new(),
    };

    let peer = std::thread::spawn(move || {
        let (hi, lo) = ((A >> 64) as u64, A as u64);
        for _ in 0..8 {
            let (mut socket, _) = listener.accept().unwrap();
            assert_eq!(frame(&mut socket), Some(Ask::Identify));
            send(&mut socket, Answer::Catalog(hi, lo));
            let Some(Ask::Pinned(got_hi, got_lo, inner)) = frame(&mut socket) else {
                panic!("expected pinned operator ask");
            };
            assert_eq!((got_hi, got_lo), (hi, lo));
            match Ask::decode(&inner).unwrap() {
                Ask::Workloads(None) => {
                    send(&mut socket, Answer::Workloads(vec![certs_row()], None))
                }
                Ask::Workload(name, inc)
                    if name == "certs@1" && (inc.is_none() || inc == Some(2)) =>
                {
                    send(&mut socket, Answer::Workload(certs_row()));
                }
                Ask::Workload(_, _) => send(
                    &mut socket,
                    Answer::Error(operator::Class::UnknownGroup, "unknown group".into()),
                ),
                Ask::Events(group, None) => {
                    assert_eq!(group.name, "certs@1");
                    assert_eq!(group.incarnation, 2);
                    send(
                        &mut socket,
                        Answer::Events(EventPage {
                            stream: 1,
                            observed_at: 1_700_000_000_000,
                            oldest: 1,
                            through: 2,
                            latest: 2,
                            gap: false,
                            events: vec![
                                LifecycleEvent {
                                    sequence: 1,
                                    incarnation: 2,
                                    observed_at: 1_700_000_000_000,
                                    generation: Some(2),
                                    activation: Some(1),
                                    request: None,
                                    kind: Lifecycle::StartFailed,
                                },
                                LifecycleEvent {
                                    sequence: 2,
                                    incarnation: 2,
                                    observed_at: 1_700_000_000_100,
                                    generation: Some(3),
                                    activation: Some(1),
                                    request: None,
                                    kind: Lifecycle::Ready,
                                },
                            ],
                        }),
                    );
                }
                Ask::TelemetryTail(name, inc, cursor, max_bytes) => {
                    assert_eq!(name, "certs@1");
                    assert_eq!(inc, None);
                    assert!(cursor.is_empty());
                    assert_eq!(
                        max_bytes,
                        hirsel_rt_kernel::telemetry::MAX_TAIL_BYTES as u64
                    );
                    send(
                        &mut socket,
                        Answer::TelemetryTail(operator::TelemetryTail {
                            group: Group {
                                name: "certs@1".into(),
                                incarnation: 2,
                            },
                            generation: Some(3),
                            cursor: vec![0x0a, 0x0b],
                            gap: false,
                            records: Vec::new(),
                        }),
                    );
                }
                other => panic!("unexpected ask: {other:?}"),
            }
        }
    });

    let config = root.join("config");
    fs::create_dir_all(config.join("hirsel")).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(config.join("hirsel"), fs::Permissions::from_mode(0o700)).unwrap();
    pin_file(&config.join("hirsel/contexts.json"), &state);

    let run = |args: &[&str], exit: i32| {
        let out = Command::new(&exe)
            .current_dir(&root)
            .env("XDG_CONFIG_HOME", &config)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(exit),
            "{args:?}: {}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        out.stdout
    };

    let ps_all = document(&run(&["ps", "--json"], 0), 0);
    assert_eq!(ps_all["result"]["groups"][0]["group"], "certs@1");

    let ps_one = document(&run(&["ps", "--group", "certs@1", "--json"], 0), 0);
    assert_eq!(ps_one["result"]["groups"][0]["group"], "certs@1");
    assert_eq!(ps_one["result"]["groups"][0]["incarnation"], "2");

    let status = document(&run(&["status", "--group", "certs@1", "--json"], 0), 0);
    assert_eq!(status["target"]["group"], "certs@1");
    assert_eq!(status["target"]["incarnation"], "2");
    assert_eq!(status["result"]["group"], "certs@1");
    assert_eq!(status["result"]["health"], "Serving");
    for row in [&status["result"], &ps_all["result"]["groups"][0]] {
        assert_eq!(row["rss"]["sampled_at"], "1700000000007");
        assert_eq!(row["rss"]["bytes"], "32768");
        assert_eq!(row["mailbox_depth"]["sampled_at"], "1700000000005");
        assert_eq!(row["mailbox_depth"]["depth"], "0");
        assert_eq!(row["last_exit"]["status"]["signal"], 9);
        assert_eq!(row["last_exit"]["oom_kills"], "1");
    }

    let status_inc = document(&run(&["status", "--group", "certs@1@2", "--json"], 0), 0);
    assert_eq!(status_inc["target"]["group"], "certs@1");
    assert_eq!(status_inc["target"]["incarnation"], "2");

    let status_wrong = document(&run(&["status", "--group", "certs@1@99", "--json"], 1), 1);
    assert_eq!(status_wrong["error"]["code"], "unknown_group");

    let logs_bytes = run(&["logs", "--group", "certs@1"], 0);
    let lines: Vec<Value> = String::from_utf8(logs_bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 4, "{lines:?}");
    for record in &lines {
        hirsel_envelope::schema::validate_stream_record(record).unwrap();
    }
    assert_eq!(lines[0]["kind"], "snapshot");
    assert_eq!(lines[0]["subject"]["group"], "certs@1");
    assert_eq!(lines[0]["subject"]["incarnation"], "2");
    assert_eq!(lines[1]["kind"], "event");
    assert_eq!(lines[1]["payload"]["kind"], "StartFailed");
    assert_eq!(lines[2]["kind"], "event");
    assert_eq!(lines[2]["payload"]["kind"], "Ready");
    assert_eq!(lines[3]["kind"], "end");
    assert_eq!(lines[3]["payload"]["exit"], 0);
    assert!(lines[3]["cursor"].is_string());
    assert_eq!(lines[3]["cursor"], lines[2]["cursor"]);
    assert_eq!(lines[3]["cursor"], lines[3]["payload"]["result"]["cursor"]);

    let tail_bytes = run(&["tail", "--group", "certs@1", "--json"], 0);
    let tail_lines: Vec<Value> = String::from_utf8(tail_bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(tail_lines.len(), 1, "{tail_lines:?}");
    hirsel_envelope::schema::validate_stream_record(&tail_lines[0]).unwrap();
    assert_eq!(tail_lines[0]["kind"], "end");
    assert_eq!(tail_lines[0]["subject"]["group"], "certs@1");
    assert_eq!(tail_lines[0]["subject"]["incarnation"], "2");
    assert_eq!(tail_lines[0]["cursor"], "0a0b");
    assert_eq!(tail_lines[0]["payload"]["result"]["serving"], true);
    assert_eq!(tail_lines[0]["payload"]["result"]["generation"], "3");

    peer.join().unwrap();
}
