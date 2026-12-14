use super::roots::{rl9_record_configured, rl9_record_net, rl9_record_with, rl9_streams};
use hirsel_core_driver::native::Backend;
use hirsel_driver_fixtures::recording::{rl8_root_frames, u4_replay};
use hirsel_test_platform::imds::fake_imds;

const RL9_NET: &str = r#"
fn holder(take n: Net) -> u64 {
    7
}

pub fn main(n: Net, tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let ip = V4(127, 0, 0, 1)
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, Rule(dir: Listen, prefix: ip, bits: 32, ports: (0, 65535), reach: Any))
    let narrowed = result.unwrap(net.narrow(n, rules))
    let (c, i): (Client[Net], Inbox[Net]) = result.unwrap(conn.new(2, bytes 0))
    result.unwrap(conn.try_send(c, n))
    result.unwrap(conn.try_send(c, narrowed))
    let granted = result.unwrap(conn.try_receive(i))
    let taken = result.unwrap(conn.try_receive(i))
    let mut apart: List[Rule] = list.new()
    list.push(mut apart, Rule(dir: Listen, prefix: V4(10, 0, 0, 1), bits: 32, ports: (0, 65535), reach: Any))
    let empty = result.unwrap(net.narrow(n, apart))
    result.unwrap(conn.try_send(c, empty))
    let none = result.unwrap(conn.try_receive(i))
    result.unwrap(conn.try_send(c, none))
    let _again = result.unwrap(conn.try_receive(i))
    let (listener, _) = result.unwrap(host.listen(taken, Addr(ip: ip, port: 0), 1))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, narrowed, holder))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "net"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_net_crosses_in_an_item_and_an_entry() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Args, Arrival, Frame, Value, op};

    let rule = |lo: u8, bits: u8| -> Vec<u8> {
        [
            vec![1, 0],
            vec![0; 8],
            vec![lo, 0, 0, 0x7f, 0, 0, 0, 0],
            vec![bits, 0, 0, 0xff, 0xff],
        ]
        .concat()
    };
    let granted = [vec![1], rule(0, 8)].concat();
    let narrowed = [vec![1], rule(1, 32)].concat();
    let empty = vec![0];
    let net = |ordinal: u8, stored: &[u8]| -> Vec<u8> {
        [
            vec![8],
            vec![0; 8],
            vec![1, 1, 5, ordinal, 1, stored.len() as u8],
            stored.to_vec(),
        ]
        .concat()
    };
    let canonical = |stored: &[u8]| Value::decode(&net(1, stored)).unwrap().canonical();
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_net(
            RL9_NET,
            dir.path(),
            "net",
            backend,
            "net",
            &["Net", "Tasks", "Stdout"],
            &["Listen 127.0.0.0/8 0-65535"],
        );
        let streams = rl9_streams(&path, &format!("{backend:?}"));
        let (code, out, err) = u4_replay(&path.with_extension(""), &path, Some("root"));
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (Some(0), "", ""),
            "{backend:?}: replay"
        );
        let root = &streams[0].1;
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let takes: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            takes,
            [
                [vec![0, g + 2, 0, 0, 0, 0, 0], net(g + 4, &granted)].concat(),
                [vec![0, g + 2, 0, 0, 0, 0, 1], net(g + 5, &narrowed)].concat(),
                [vec![0, g + 2, 0, 0, 0, 0, 2], net(g + 7, &empty)].concat(),
                [vec![0, g + 2, 0, 0, 0, 0, 3], net(g + 8, &empty)].concat(),
            ],
            "{backend:?}: takes"
        );
        let sends: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, args, .. } if *o == op::CONN_TRY_SEND => Some(args.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            sends,
            [
                Args::of_parts(&[&canonical(&granted)]),
                Args::of_parts(&[&canonical(&narrowed)]),
                Args::of_parts(&[&canonical(&empty)]),
                Args::of_parts(&[&canonical(&empty)]),
            ],
            "{backend:?}: sends"
        );
        let listens: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } | Frame::Issue { op: o, object, .. }
                    if *o == op::LISTEN =>
                {
                    Some(*object)
                }
                _ => None,
            })
            .collect();
        assert_eq!(listens, [u64::from(g + 5)], "{backend:?}: listen");
        let entry = streams[1].0.as_ref().expect("a helper entry");
        assert_eq!(
            entry.body().value.bytes(),
            net(1, &narrowed).as_slice(),
            "{backend:?}: entry"
        );
    }
}

const RL9_HOST: &str = r#"
fn fetcher(take p: (Env, Cred)) -> u64 waits {
    let (e, c) = take p
    let mut key_id = string.with_capacity(64)
    let mut token = string.with_capacity(64)
    let (_key, _expires) = result.unwrap(cred.fetch(c, mut key_id, mut token, Never))
    match env.get(e, "APPENV_U3F") {
        Ok(Some(_)) => 7,
        _ => 8,
    }
}

pub fn main(e: Env, c: Cred, tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let narrowed = result.unwrap(env.narrow(e, "APPENV_U3F"))
    let (ec, ei): (Client[Env], Inbox[Env]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(ec, narrowed))
    let read = result.unwrap(conn.try_receive(ei))
    let value = match env.get(read, "APPENV_U3F") {
        Ok(Some(s)) => s,
        _ => return Error(Exit(status: 4)),
    }
    let (cc, ci): (Client[Cred], Inbox[Cred]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(cc, c))
    let fetch = result.unwrap(conn.try_receive(ci))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, (e, fetch), fetcher))
    if result.unwrap(task.join(take h)) != 7 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, value))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_env_and_cred_cross_in_an_item_and_an_entry() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, op};

    let field = |text: &str| [vec![text.len() as u8], text.as_bytes().to_vec()].concat();
    let env = [
        field("APPENV_U3F"),
        vec![1],
        field("APPENV_U3F"),
        field("env"),
    ]
    .concat();
    assert_eq!(env.len(), 27);
    let granted = [
        field("APPENV_U3F,APPENV_U3G"),
        vec![1],
        field("APPENV_U3F"),
        field("env"),
    ]
    .concat();
    assert_eq!(granted.len(), 38);
    let value = |ordinal: u8, kind: u8, stored: &[u8]| -> Vec<u8> {
        [
            vec![8],
            vec![0; 8],
            vec![1, 1, 5, ordinal, kind, stored.len() as u8],
            stored.to_vec(),
        ]
        .concat()
    };
    let fetches = |frames: &[Frame]| -> Vec<u64> {
        frames
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } | Frame::Issue { op: o, object, .. }
                    if *o == op::CRED_FETCH =>
                {
                    Some(*object)
                }
                _ => None,
            })
            .collect()
    };
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let (port, server) = fake_imds(
            b"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            b"T".to_vec(),
            1,
        );
        let source = format!("imds:127.0.0.1:{port}");
        let cred = [field("c"), field(&source), field("mac")].concat();
        let path = rl9_record_configured(
            RL9_HOST,
            dir.path(),
            "host",
            (backend, "env"),
            &["Env", "Tasks", "Stdout"],
            |options| {
                options.env_patterns = hirsel_core_net::EnvPatterns::parse("APPENV_U3F,APPENV_U3G");
                options.cred_grants =
                    vec![hirsel_core_net::CredGrant::new("c", &source, "mac").unwrap()];
            },
            &[("APPENV_U3F", "env")],
        );
        server.join().unwrap();
        let streams = rl9_streams(&path, &format!("{backend:?}"));
        let root = &streams[0].1;
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let takes: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            takes,
            [
                [vec![0, g + 1, 0, 0, 0, 0, 0], value(g + 3, 7, &env)].concat(),
                [vec![0, g + 4, 0, 0, 0, 0, 0], value(g + 6, 14, &cred)].concat(),
            ],
            "{backend:?}: takes"
        );
        let entry = streams[1].0.as_ref().expect("a helper entry");
        let handle = |ordinal: u8, kind: u8, stored: &[u8]| -> Vec<u8> {
            [
                vec![1, 5, ordinal, kind, stored.len() as u8],
                stored.to_vec(),
            ]
            .concat()
        };
        let pair = [
            vec![16],
            vec![0; 16],
            vec![2],
            handle(1, 7, &granted),
            handle(2, 14, &cred),
        ]
        .concat();
        assert_eq!(
            entry.body().value.bytes(),
            pair.as_slice(),
            "{backend:?}: entry"
        );
        assert_eq!(fetches(root), [] as [u64; 0], "{backend:?}: root fetches");
        assert_eq!(fetches(&streams[1].1), [2], "{backend:?}: helper fetch");
    }
}

pub(super) const RL9_RESULT: &str = r#"
fn keeper(take p: (Random, Client[u64])) -> (Random, Client[u64]) {
    p
}

pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let (c, i): (Client[u64], Inbox[u64]) = result.unwrap(conn.new(2, bytes 0))
    let p: (Random, Client[u64]) = (r, take c)
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take p, keeper))
    let (back, client) = result.unwrap(task.join(take h))
    let mut b: Bytes = list.with_capacity(8)
    host.random(back, mut b)
    result.unwrap(conn.try_send(client, 5))
    if result.unwrap(conn.try_receive(i)) != 5 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "result"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_result_crosses_with_its_handles() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, op};

    let result = |ordinals: &[u8], conn: u8| -> Vec<u8> {
        let at = |i: usize| ordinals.get(i).map(|o| vec![*o]).unwrap_or_default();
        [
            vec![16],
            vec![0; 16],
            vec![2, 1, 5],
            at(0),
            vec![3, 0, 1, 0],
            at(1),
            vec![0; 4],
            vec![conn, 2],
            vec![0; 7],
            vec![0; 8],
            vec![8, 0, 0, 0, 0, 0, 0, 0],
            vec![8, 0, 0, 0, 0, 0, 0, 0],
            vec![0],
        ]
        .concat()
    };
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_RESULT,
            dir.path(),
            "result",
            backend,
            "result",
            &["Tasks", "Random", "Stdout"],
        );
        let streams = rl9_streams(&path, &format!("{backend:?}"));
        let root = &streams[0].1;
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let takes: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. }
                    if matches!(body.arrival(), Arrival::Item(..) | Arrival::HelperEnd(..)) =>
                {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        let end = [
            vec![4, g + 3, 0],
            result(&[g + 4, g + 5], g + 1),
            vec![0, 0, 0],
        ]
        .concat();
        let item = [vec![0, g + 1, 0, 0, 0, 0, 0, 8, 5], vec![0; 7], vec![0]].concat();
        assert_eq!(takes, [end, item], "{backend:?}: root takes");
        let ending = streams[1]
            .1
            .iter()
            .find_map(|f| match f {
                Frame::HelperEnd { ending, .. } => Some(ending.body().to_vec()),
                _ => None,
            })
            .expect("the helper's END");
        let unbounded = [result(&[], g + 1), vec![0]].concat();
        assert_eq!(&ending[..unbounded.len()], unbounded, "{backend:?}: END");
        let draws: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } if *o == op::RANDOM => Some(*object),
                _ => None,
            })
            .collect();
        assert_eq!(draws, [u64::from(g + 4)], "{backend:?}: draw");
        let sends: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } | Frame::Issue { op: o, object, .. }
                    if *o == op::CONN_TRY_SEND =>
                {
                    Some(*object)
                }
                _ => None,
            })
            .collect();
        assert_eq!(sends, [u64::from(g + 5)], "{backend:?}: send");
    }
}

pub(super) const RL9_NESTED: &str = r#"
pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let inner: Shared[u64] = shared.new(42)
    let outer: Shared[Shared[u64]] = shared.new(take inner)
    let (s, si): (Client[Shared[Shared[u64]]], Inbox[Shared[Shared[u64]]]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(s, take outer))
    let kept = result.unwrap(conn.try_receive(si))
    result.unwrap(stdout.write(out, "nested"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_nested_shared_crosses() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame};

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_NESTED,
            dir.path(),
            "nested",
            backend,
            "nested",
            &["Tasks", "Stdout"],
        );
        let root = &rl8_root_frames(&path);
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let items: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        assert_eq!(items.len(), 1, "{backend:?}: item takes {items:?}");
        let body = &items[0];
        assert_eq!(body[1], g + 3, "{backend:?}: the node's inbox");
        assert_eq!(
            &body[2..7],
            &[0, 0, 0, 0, 0],
            "{backend:?}: sender_stream=0, send_seq=0"
        );
        let parts = &body[8 + usize::from(body[7])..];
        assert_eq!(parts.len(), 9 + 32 + 2, "{backend:?}: node parts len");
        assert_eq!(
            &parts[..9],
            &[1, 1, 1, g + 5, 0, 0, 0, 0, g + 2],
            "{backend:?}: outer snapshot head"
        );
        let outer_digest: [u8; 32] = parts[9..41].try_into().unwrap();
        assert_eq!(&parts[41..], &[1, g + 6], "{backend:?}: nested_ords");
        let file = std::fs::File::open(&path).unwrap();
        let read_at = |at: u64, buf: &mut [u8]| std::os::unix::fs::FileExt::read_at(&file, buf, at);
        let (index, _) = hirsel_tape_format::Index::open(read_at).unwrap();
        let inner_payload =
            hirsel_tape_format::encode_shared_payload(8, &[], &[8, 42, 0, 0, 0, 0, 0, 0, 0, 0]);
        let inner_digest = hirsel_tape_format::blob_digest(
            hirsel_tape_format::BlobKind::SharedPayload,
            &inner_payload,
        );
        assert_eq!(index.blobs().len(), 2, "{backend:?}: outer + inner blobs");
        let (k_inner, b_inner) = index.read_blob(&inner_digest, read_at).unwrap();
        assert_eq!(k_inner, hirsel_tape_format::BlobKind::SharedPayload);
        assert_eq!(b_inner, inner_payload);
        let (k_outer, b_outer) = index.read_blob(&outer_digest, read_at).unwrap();
        assert_eq!(k_outer, hirsel_tape_format::BlobKind::SharedPayload);
        let decoded_outer = hirsel_tape_format::SharedPayload::decode(&b_outer).unwrap();
        assert_eq!(decoded_outer.value.shared_digests(), vec![inner_digest]);
    }
}

const RL9_ARRAY: &str = r#"
pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let (l, li): (Client[Inline[Random, 2]], Inbox[Inline[Random, 2]]) = result.unwrap(conn.new(1, bytes 0))
    let rs: Inline[Random, 2] = [r, r]
    result.unwrap(conn.try_send(l, rs))
    let got = result.unwrap(conn.try_receive(li))
    let mut b: Bytes = list.with_capacity(8)
    host.random(got[1], mut b)
    result.unwrap(stdout.write(out, "array"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_array_elements_cross() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, op};

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_ARRAY,
            dir.path(),
            "array",
            backend,
            "array",
            &["Tasks", "Random", "Stdout"],
        );
        let root = &rl8_root_frames(&path);
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let items: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        let array = [
            vec![0, g + 1, 0, 0, 0, 0, 0, 16],
            vec![0; 16],
            vec![2, 1, 5, g + 3, 3, 0, 1, 5, g + 4, 3, 0],
        ]
        .concat();
        assert_eq!(items, [array], "{backend:?}: the array");
        let draws: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } if *o == op::RANDOM => Some(*object),
                _ => None,
            })
            .collect();
        assert_eq!(draws, [u64::from(g + 4)], "{backend:?}: draw");
    }
}

pub(super) const RL9_LIST: &str = r#"
pub fn main(tasks: Tasks, r: Random, out: Stdout) -> Result[(), Exit] waits {
    let (l, li): (Client[List[Random]], Inbox[List[Random]]) = result.unwrap(conn.new(1, bytes 64))
    let mut rs: List[Random] = list.with_capacity(2)
    list.push(mut rs, r)
    list.push(mut rs, r)
    result.unwrap(conn.try_send(l, take rs))
    let mut got = result.unwrap(conn.try_receive(li))
    let second = option.unwrap(list.pop(mut got))
    let mut b: Bytes = list.with_capacity(8)
    host.random(second, mut b)
    result.unwrap(stdout.write(out, "list"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_list_elements_cross() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, op};

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_LIST,
            dir.path(),
            "list",
            backend,
            "list",
            &["Tasks", "Random", "Stdout"],
        );
        let root = &rl8_root_frames(&path);
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        let items: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect();
        let list = [
            vec![0, g + 1, 0, 0, 0, 0, 0, 24],
            vec![0; 24],
            vec![3, 0, 16],
            vec![0; 16],
            vec![1, 5, g + 3, 3, 0, 1, 5, g + 4, 3, 0],
        ]
        .concat();
        assert_eq!(items, [list], "{backend:?}: the list");
        let draws: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Op { op: o, object, .. } if *o == op::RANDOM => Some(*object),
                _ => None,
            })
            .collect();
        assert_eq!(draws, [u64::from(g + 4)], "{backend:?}: draw");
    }
}

const RL9_SECRET: &str = r#"
fn sealer(take k: Secret) -> u64 {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 7)
    let own = result.unwrap(secret.seal(take b, "mac"))
    let (c, i): (Client[Secret], Inbox[Secret]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(c, take own))
    let back = result.unwrap(conn.try_receive(i))
    9
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 5)
    let s = result.unwrap(secret.seal(take b, "mac"))
    let (c, i): (Client[Secret], Inbox[Secret]) = result.unwrap(conn.new(1, bytes 0))
    result.unwrap(conn.try_send(c, take s))
    let k = result.unwrap(conn.try_receive(i))
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, take k, sealer))
    if result.unwrap(task.join(take h)) != 9 { return Error(Exit(status: 3)) }
    result.unwrap(stdout.write(out, "secret"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_secret_crosses_with_its_designation() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame};

    let value = |ordinal: u8, stream: u8| -> Vec<u8> {
        [
            vec![8],
            vec![0; 8],
            vec![1, 1, 7, ordinal, 1, stream, 0, 0, 0, 0, 3],
            b"mac".to_vec(),
        ]
        .concat()
    };
    let items = |frames: &[Frame]| -> Vec<Vec<u8>> {
        frames
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } if matches!(body.arrival(), Arrival::Item(..)) => {
                    Some(body.bytes().to_vec())
                }
                _ => None,
            })
            .collect()
    };
    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_SECRET,
            dir.path(),
            "secret",
            backend,
            "secret",
            &["Tasks", "Stdout"],
        );
        let streams = rl9_streams(&path, &format!("{backend:?}"));
        let root = &streams[0].1;
        let g = root
            .iter()
            .filter(|f| matches!(f, Frame::Grant { .. }))
            .count() as u8;
        assert_eq!(
            items(root),
            [[vec![0, g + 1, 0, 0, 0, 0, 0], value(g + 3, 0)].concat()],
            "{backend:?}: root item"
        );
        let entry = streams[1].0.as_ref().expect("a helper entry");
        assert_eq!(
            entry.body().value.bytes(),
            value(1, 0).as_slice(),
            "{backend:?}: entry"
        );
        assert_eq!(
            items(&streams[1].1),
            [[vec![0, 2, 1, 0, 0, 0, 0], value(4, 1)].concat()],
            "{backend:?}: helper item"
        );
    }
}

const RL9_SURVIVORS: &str = r#"
fn sealer(take n: u64) -> Secret {
    let mut b: Bytes = list.with_capacity(1)
    list.push(mut b, 7)
    let own = result.unwrap(secret.seal(take b, "mac"))
    result.unwrap(secret.narrow(own, "mac"))
}

pub fn main(tasks: Tasks, out: Stdout) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, 3, sealer))
    let kept = result.unwrap(task.join(take h))
    result.unwrap(stdout.write(out, "kept"))
    Ok(())
}
"#;

#[test]
#[ignore = "explicit native integration target"]
fn rl9_helper_secret_charges_survive_by_designation() {
    hirsel_test_platform::openat2_required::require();
    use hirsel_tape_format::{Arrival, Frame, Survivor};

    let dir = tempfile::tempdir().unwrap();
    for backend in [Backend::Cranelift, Backend::Llvm] {
        let path = rl9_record_with(
            RL9_SURVIVORS,
            dir.path(),
            "survivors",
            backend,
            "kept",
            &["Tasks", "Stdout"],
        );
        let streams = rl9_streams(&path, &format!("{backend:?}"));
        let root = &streams[0].1;
        let ends: Vec<_> = root
            .iter()
            .filter_map(|f| match f {
                Frame::Take { body, .. } => match body.arrival() {
                    Arrival::HelperEnd(_, _, _, _, survivors) => Some(survivors),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let survivor = |kind, amount| Survivor {
            name: hirsel_tape_format::SurvivorName {
                kind,
                stream: 1,
                ordinal: 0,
            },
            amount,
        };
        use hirsel_tape_format::SurvivorKind::{Designation, Sealed};
        assert_eq!(
            ends,
            [vec![
                survivor(Designation { origin: 1 }, 32),
                survivor(Sealed { origin: 1 }, 40)
            ]],
            "{backend:?}: the helper end's survivors"
        );
    }
}
