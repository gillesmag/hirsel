#[derive(Clone, Copy)]
struct HoldStep {
    call: u32,
    after: bool,
    step: u8,
}

const HOLD_HOOK: u8 = 0;
const HOLD_UNHOOK: u8 = 1;
const HOLD_REACH: u8 = 2;
const RL8_ITEM: u8 = 0;
const RL8_SEAL_ANSWER: u8 = 2;
const RL8_LAST_RELEASE: u8 = 6;
const RL8_SHARED_RELEASE: u8 = 7;

fn hold_before(call: u32, step: u8) -> HoldStep {
    HoldStep {
        call,
        after: false,
        step,
    }
}

fn hold_after(call: u32, step: u8) -> HoldStep {
    HoldStep {
        call,
        after: true,
        step,
    }
}

fn rl8_script(script: &[HoldStep]) -> String {
    let mut encoded = String::from("1");
    for step in script {
        assert!(step.call < 26);
        encoded.extend([
            char::from(b'A' + u8::try_from(step.call).unwrap()),
            char::from(b'0' + u8::from(step.after)),
            char::from(b'0' + step.step),
        ]);
    }
    encoded
}

const RL8_GOT: &str = r#"
fn wait_one(take i: Inbox[u64]) -> u64 waits {
    result.unwrap(conn.receive(i))
}

fn at_once(take n: u64) -> u64 { n }

type Held: cross {
    n: u64,
    s: Shared[u64],
}

fn got(r: Result[u64, InboxPoll]) -> u64 {
    match r {
        Ok(v) => v,
        Error(Empty) => 0,
        _ => 99,
    }
}
"#;

struct Rl8Case {
    name: &'static str,
    body: &'static str,
    script: Vec<HoldStep>,
    takes: Vec<(u64, hirsel_tape_format::TakePoint, u64, u8, u64)>,
    sent: (fn(u64) -> Vec<Vec<u8>>, u64),
    item: Option<fn(u64) -> Vec<u8>>,
}

fn rl8_word(v: u8) -> Vec<u8> {
    [vec![8, v], vec![0; 7], vec![0]].concat()
}

fn rl8_words(vs: &[u8]) -> Vec<Vec<u8>> {
    vs.iter().map(|&v| rl8_word(v)).collect()
}

fn rl8_shared_item(ordinal: Option<u8>, node: u8) -> Vec<u8> {
    let payload = hirsel_tape_format::encode_shared_payload(8, &[], &rl8_word(42));
    let digest =
        hirsel_tape_format::blob_digest(hirsel_tape_format::BlobKind::SharedPayload, &payload);
    let mut v = vec![8, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1];
    v.extend(ordinal);
    v.extend([0, 0, 0, 0, node]);
    v.extend_from_slice(&digest);
    if ordinal.is_some() {
        v.push(0);
    }
    v
}

fn rl8_held_item(ordinal: Option<u8>, node: u8) -> Vec<u8> {
    let mut v = vec![16, 7];
    v.extend([0; 15]);
    v.extend(&rl8_shared_item(ordinal, node)[9..]);
    v
}

fn rl8_cases() -> Vec<Rl8Case> {
    use hirsel_tape_format::TakePoint::{Operation, Pump};
    vec![
        Rl8Case {
            name: "two_receives",
            body: r#"
    let (c, i): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    result.unwrap(conn.try_send(c, 10))
    result.unwrap(conn.try_send(c, 11))
    let a = got(conn.try_receive(i))
    let b = got(conn.try_receive(i))
    task.check_cancel()
    task.check_cancel()
    let d = got(conn.try_receive(i))
    if a != 0 || b != 10 || d != 11 { return Error(Exit(status: 3)) }
"#,
            script: vec![
                hold_before(0, HOLD_HOOK),
                hold_before(3, HOLD_REACH),
                hold_after(4, HOLD_REACH),
                hold_after(6, HOLD_UNHOOK),
            ],
            takes: vec![
                (2, Operation, 2, RL8_ITEM, 1),
                (2, Operation, 1, RL8_ITEM, 1),
            ],
            sent: (|_| rl8_words(&[10, 11]), 1),
            item: None,
        },
        Rl8Case {
            name: "release",
            body: r#"
    let (c1, i1): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    let (c2, i2): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    {
        let gone = take i1
    }
    result.unwrap(conn.try_send(c2, 20))
    {
        let gone = take c1
    }
    let a = got(conn.try_receive(i2))
    if a != 20 { return Error(Exit(status: 3)) }
"#,
            script: vec![
                hold_before(0, HOLD_HOOK),
                hold_after(0, HOLD_REACH),
                hold_before(1, HOLD_UNHOOK),
            ],
            takes: vec![
                (0, Operation, 1, RL8_SEAL_ANSWER, 1),
                (2, Operation, 1, RL8_ITEM, 3),
                (0, Operation, 1, RL8_LAST_RELEASE, 1),
            ],
            sent: (|_| rl8_words(&[20]), 3),
            item: None,
        },
        Rl8Case {
            name: "single_item",
            body: r#"
    let (c, i): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    result.unwrap(conn.try_send(c, 5))
    let a = got(conn.try_receive(i))
    if a != 5 { return Error(Exit(status: 3)) }
"#,
            script: vec![],
            takes: vec![(2, Operation, 1, RL8_ITEM, 1)],
            sent: (|_| rl8_words(&[5]), 1),
            item: None,
        },
        Rl8Case {
            name: "reached_before_receive",
            body: r#"
    let (c, i): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    result.unwrap(conn.try_send(c, 9))
    let a = got(conn.try_receive(i))
    if a != 9 { return Error(Exit(status: 3)) }
"#,
            script: vec![
                hold_before(0, HOLD_HOOK),
                hold_after(0, HOLD_REACH),
                hold_after(1, HOLD_UNHOOK),
            ],
            takes: vec![(2, Operation, 1, RL8_ITEM, 1)],
            sent: (|_| rl8_words(&[9]), 1),
            item: None,
        },
        Rl8Case {
            name: "parked_receiver_at_pump",
            body: r#"
    let (c, i): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(4, bytes 0))
    let w = task.spawn(tasks, bytes 65536, take i, wait_one)
    let y = task.spawn(tasks, bytes 65536, 0, at_once)
    let z = result.unwrap(task.join(take y))
    result.unwrap(conn.try_send(c, 7))
    let a = result.unwrap(task.join(take w))
    if z != 0 || a != 7 { return Error(Exit(status: 3)) }
"#,
            script: vec![hold_before(0, HOLD_HOOK), hold_after(0, HOLD_UNHOOK)],
            takes: vec![
                (2, Pump, 0, RL8_ITEM, 1),
                (0, Operation, 1, RL8_SEAL_ANSWER, 1),
            ],
            sent: (|_| rl8_words(&[7]), 1),
            item: None,
        },
        Rl8Case {
            name: "shared_at_home",
            body: r#"
    let s: Shared[u64] = shared.new(42)
    let (c, i): (Client[Shared[u64]], Inbox[Shared[u64]]) = result.unwrap(conn.new(4, bytes 0))
    result.unwrap(conn.try_send(c, shared.share(s)))
    let t = result.unwrap(conn.try_receive(i))
    {
        let gone = take t
    }
    {
        let gone = take s
    }
"#,
            script: vec![],
            takes: vec![
                (2, Operation, 1, RL8_ITEM, 2),
                (0, Operation, 3, RL8_SHARED_RELEASE, 1),
            ],
            sent: (|g| vec![rl8_shared_item(None, g as u8 + 1)], 2),
            item: Some(|g| {
                let g = g as u8;
                let mut body = vec![RL8_ITEM, g + 2, 0, 0, 0, 0, 0];
                body.extend(rl8_shared_item(Some(g + 4), g + 1));
                body
            }),
        },
        Rl8Case {
            name: "shared_in_a_field",
            body: r#"
    let s: Shared[u64] = shared.new(42)
    let (c, i): (Client[Held], Inbox[Held]) = result.unwrap(conn.new(4, bytes 0))
    result.unwrap(conn.try_send(c, Held(n: 7, s: shared.share(s))))
    let t = result.unwrap(conn.try_receive(i))
    {
        let gone = take t
    }
    {
        let gone = take s
    }
"#,
            script: vec![],
            takes: vec![
                (2, Operation, 1, RL8_ITEM, 2),
                (0, Operation, 3, RL8_SHARED_RELEASE, 1),
            ],
            sent: (|g| vec![rl8_held_item(None, g as u8 + 1)], 2),
            item: Some(|g| {
                let g = g as u8;
                let mut body = vec![RL8_ITEM, g + 2, 0, 0, 0, 0, 0];
                body.extend(rl8_held_item(Some(g + 4), g + 1));
                body
            }),
        },
    ]
}

#[test]
#[ignore = "explicit native integration target"]
fn rl8_take_positions_natively() {
    crate::openat2_required::require();
    use hirsel_tape_format::{Args, Arrival, Frame, op};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let runtime = root
        .join(std::env::var_os("HIRSEL_RL8_RUNTIME").expect("scripted recording runtime archive"));
    for case in rl8_cases() {
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "{RL8_GOT}\npub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {{{}    result.unwrap(stdout.write(out, \"rl8\"))\n    Ok(())\n}}\n",
            case.body
        );
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{}: {:?}",
            case.name,
            product.diagnostics
        );
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let script = rl8_script(&case.script);
        let link = fault_fixture::installed_link(dir.path());
        for backend in [Backend::Cranelift, Backend::Llvm] {
            let at = format!("{}/{backend:?}", case.name);
            let mut options = native_options(backend, dir.path());
            options.link = link.clone();
            options.runtime = runtime.clone();
            options.standalone = true;
            options.debug_lines = matches!(backend, Backend::Cranelift);
            options.recording = true;
            options.grant_mask = ["Tasks", "Stdout"]
                .iter()
                .fold(0, |m, g| m | 1 << grant_kind(g).unwrap());
            options.output = dir.path().join(format!("rl8-{backend:?}"));
            let program = product.build(&entry, &options).unwrap().executable;
            fault_fixture::qualify_link(&program);
            let path = dir.path().join(format!("rl8-{backend:?}.tape"));
            let (run, expired) = fault_fixture::run(
                Command::new(&program).env("HIRSEL_RECORD", &path),
                &[&script],
                |command| {
                    hirsel_test_runner::test_run::capture(
                        command,
                        Some(std::time::Duration::from_secs(60)),
                    )
                    .unwrap()
                },
            );
            assert!(!expired, "{at}: held arrival did not complete");
            let (code, out, err) = (
                run.status.code(),
                String::from_utf8(run.stdout).unwrap(),
                String::from_utf8(run.stderr).unwrap(),
            );
            assert_eq!((code, out.as_str()), (Some(0), "rl8"), "{at}: {err}");

            let frames = rl8_root_frames(&path);
            let grants = frames
                .iter()
                .filter(|f| matches!(f, Frame::Grant { .. }))
                .count() as u64;
            let write = frames
                .iter()
                .position(|f| match f {
                    Frame::Op { op: o, .. } | Frame::Issue { op: o, .. } => {
                        ![op::CONN_TRY_SEND, op::CLOSE].contains(o)
                    }
                    _ => false,
                })
                .expect("the stdout write");
            let takes: Vec<_> = frames[..write]
                .iter()
                .filter_map(|f| match f {
                    Frame::Take {
                        gap,
                        point,
                        count,
                        body,
                    } => {
                        let conn = match body.arrival() {
                            Arrival::Item(inbox, ..) | Arrival::SealAnswer(inbox) => inbox,
                            Arrival::LastRelease(0, conn, ..) => conn,
                            Arrival::SharedRelease(0, node) => node,
                            a => panic!("{at}: {a:?}"),
                        };
                        Some((*gap, *point, *count, body.bytes()[0], conn))
                    }
                    _ => None,
                })
                .collect();
            let want: Vec<_> = case
                .takes
                .iter()
                .map(|&(g, p, n, tag, conn)| (g, p, n, tag, grants + conn))
                .collect();
            assert_eq!(takes, want, "{at}: takes");

            let want = (case.sent.0)(grants);
            let sends: Vec<_> = frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Op {
                        op: o, args, out, ..
                    } if *o == op::CONN_TRY_SEND && out.value == 0 => Some(args.clone()),
                    _ => None,
                })
                .collect();
            let sent: Vec<_> = want.iter().map(|w| Args::of_parts(&[w])).collect();
            assert_eq!(sends, sent, "{at}: sent items");
            let conn = grants + case.sent.1;
            let taken: Vec<_> = frames
                .iter()
                .filter_map(|f| match f {
                    Frame::Take { body, .. } => match body.arrival() {
                        Arrival::Item(inbox, _, _, value) if inbox == conn => {
                            Some(value.canonical())
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            assert_eq!(taken, want, "{at}: taken items");
            if let Some(item) = case.item {
                let first = frames.iter().find_map(|f| match f {
                    Frame::Take { body, .. } if body.bytes()[0] == RL8_ITEM => Some(body.bytes()),
                    _ => None,
                });
                assert_eq!(first, Some(&item(grants)[..]), "{at}: item take");
            }
        }
    }
}
