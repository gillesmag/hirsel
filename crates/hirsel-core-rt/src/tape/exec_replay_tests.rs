#[test]
fn served_exec_cannot_be_recorded_as_a_native_profile_grant() {
    let mut store = Store::default();
    let h = header(REVISION);
    let no_host = Counted::new(None);
    // SAFETY: the store and the probe provider remain pinned for the tape.
    let (tape, _) =
        unsafe { Tape::open(REVISION, store.dir(), b"t", Mode::Record, &h, &expect()).unwrap() };
    let root = hirsel_rt_host::provider::PORT_ROOT;
    assert!(matches!(
        tape.on_tape_exec((no_host.provider(), root)),
        Err(Fault::Corrupt)
    ));
    assert!(tape.cell.lock().live.as_ref().unwrap().objects.is_empty());
    assert_eq!(no_host.calls.get(), 0);
    assert!(tape.end(&ending()).is_ok());
}

/// The hand-built rows put stdin and Proc release between distinct issues.
#[test]
fn exec_close_rows_match_by_part_and_impossible_spawn_issues_no_handles() {
    use hirsel_rt_host::{
        exec_runtime::{hirsel_core_exec_spawn, hirsel_core_exec_wait},
        net::{
            SocketTape, hirsel_core_host_recv_bounded, hirsel_core_host_send_pair,
            hirsel_core_socket_drop,
        },
    };

    fn row(op: u8, object: u64, args: &[u8], value: u64, payload: &[u8]) -> Frame {
        Frame::Op {
            task: 0,
            op,
            object,
            args: if op == RECV_BOUNDED {
                Args::of(args).buffered([4, 0])
            } else {
                Args::of(args)
            },
            out: Out {
                value,
                payload: payload.to_vec(),
                ..Out::default()
            },
        }
    }

    fn carrier(data: &[u8]) -> Buffer {
        Buffer {
            data: data.as_ptr().cast_mut(),
            len: data.len(),
            capacity: 0,
        }
    }

    let mut snapshot = b"\x01\x00\x00\x00\x04\x00\x00\x00tool".to_vec();
    snapshot.extend_from_slice(&[0x42; 32]); // public pin
    snapshot.extend_from_slice(b"\x04\x00\x00\x00tool\x01\x00\x00\x00");
    snapshot.extend_from_slice(b"\x00\x00\x00\x00\x00\x00\x00\x00");
    snapshot.extend_from_slice(b"\x01\x00\x00\x00\x04\x00\x00\x00work\x01");
    let launch = b"\x04\x00\x00\x00tool\x04\x00\x00\x00work\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x01\x00";
    let normal = vec![
        Frame::Grant {
            gap: 0,
            body: GrantBody::Exec(snapshot),
        },
        row(EXEC_SPAWN, 1, launch, 2, &[3, 4, 0]),
        row(SEND_PAIR, 3, &[0, 1, b'x', 0], 1, &[]),
        row(CLOSE, 3, &[2], 0, &[]),
        row(RECV_BOUNDED, 4, &[0], 1, b"x"),
        row(EXEC_WAIT, 2, &[0], 23, &[]),
        row(CLOSE, 2, &[0], 0, &[]),
        row(CLOSE, 4, &[1], 0, &[]),
        Frame::End {
            gap: 2, // last ordered operation and its synchronous delivery
            ending: ending(),
        },
    ];

    for case in 0..9 {
        let mut frames = normal.clone();
        let want = match case {
            0 => Ok(()),
            1 => {
                frames.swap(3, 4);
                Ok(())
            }
            2 => {
                frames.swap(6, 7);
                Ok(())
            }
            3 => {
                frames[1] = row(EXEC_SPAWN, 1, launch, 2, &[3, 3, 0]);
                Err(Fault::Corrupt)
            }
            4 => {
                frames[1] = row(EXEC_SPAWN, 1, launch, 2, &[3, 4, 5]);
                Err(Fault::Corrupt)
            }
            5 => {
                let Frame::Op { out, .. } = &mut frames[1] else {
                    unreachable!()
                };
                *out = Out {
                    status: Status::TimedOut,
                    ..Out::default()
                };
                Err(Fault::Corrupt)
            }
            6 | 7 => {
                let Frame::Grant {
                    body: GrantBody::Exec(bytes),
                    ..
                } = &mut frames[0]
                else {
                    unreachable!()
                };
                if case == 6 {
                    *bytes.last_mut().unwrap() = 2;
                } else {
                    bytes.pop();
                }
                Err(Fault::Corrupt)
            }
            8 => {
                frames[1] = row(EXEC_SPAWN, 1, launch, 2, &[3, 4]);
                Err(Fault::Corrupt)
            }
            _ => unreachable!(),
        };
        let h = header(REVISION);
        let mut encoder = Encoder::default();
        let data: Vec<_> = frames
            .iter()
            .flat_map(|f| encoder.frame(f).unwrap().0)
            .collect();
        let tape_bytes = [
            block(&h.tape_id, 0, 0, &h.encode(REVISION).unwrap()),
            block(&h.tape_id, END, 1, &data),
        ]
        .concat();
        let mut store = Store::with(&tape_bytes);
        let no_host = Counted::new(None);
        // SAFETY: the store and all fixture carriers remain owned through replay.
        unsafe {
            let (tape, _) =
                Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()).unwrap();
            let grant = tape.on_tape_exec((no_host.provider(), 0));
            if matches!(case, 6 | 7) {
                assert!(matches!(grant, Err(Fault::Corrupt)));
                assert!(tape.cell.lock().live.as_ref().unwrap().objects.is_empty());
                assert_eq!(no_host.calls.get(), 0);
                continue;
            }
            let (provider, key) = grant.unwrap();
            let mut files = host_file::Files::default();
            let mut context = context::new(1 << 20);
            files.net_tape = Some(SocketTape::new(provider, key));
            let grant = files.registry.grant(provider, key);
            context.host_files = files.handle().into();
            let spawned = hirsel_core_exec_spawn(
                &mut context,
                grant,
                &carrier(b"tool"),
                &carrier(b""),
                &carrier(b""),
                &carrier(b"work"),
                &carrier(b""),
                1,
                1,
                0,
                801,
            );
            if case >= 3 {
                assert_eq!(spawned.outcome.status, STATUS_REFUSED);
                assert_eq!(spawned.pipes, [0; 3]);
                assert_eq!(tape.cell.lock().live.as_ref().unwrap().objects.len(), 1);
            } else {
                let fault = tape.cell.lock().live.as_ref().unwrap().fault;
                assert_eq!(
                    (spawned.outcome.status, spawned.outcome.error),
                    (0, IoError::OK),
                    "spawn: {fault:?}"
                );
                let [input, output, no_stderr] = spawned.pipes;
                assert_eq!(no_stderr, 0);
                let sent = hirsel_core_host_send_pair(
                    &mut context,
                    input,
                    &carrier(b"x"),
                    &carrier(b""),
                    0,
                    0,
                    0,
                    802,
                );
                let fault = tape.cell.lock().live.as_ref().unwrap().fault;
                assert_eq!((sent.status, sent.value), (0, 1), "send: {fault:?}");
                hirsel_core_socket_drop(&mut context, input);
                let mut bytes = [0xcc; 4];
                let mut b = Buffer {
                    data: bytes.as_mut_ptr(),
                    len: 0,
                    capacity: bytes.len(),
                };
                let read =
                    hirsel_core_host_recv_bounded(&mut context, output, &mut b, 4, 0, 0, 0, 803);
                let proc = spawned.outcome.value;
                assert_eq!(read.value, 1);
                assert_eq!((b.len, bytes), (1, [b'x', 0xcc, 0xcc, 0xcc]));
                assert_eq!(
                    hirsel_core_exec_wait(&mut context, proc, 0, 0, 0, 804).value,
                    23
                );
                hirsel_core_socket_drop(&mut context, proc);
                hirsel_core_socket_drop(&mut context, output);
            }
            assert_eq!(tape.end(&ending()), want, "variant {case}");
        }
        assert_eq!(no_host.calls.get(), 0);
    }
}
