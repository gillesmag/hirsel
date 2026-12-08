/// The bytes of `frames` from a fresh encoder, as one block's payload.
pub(super) fn encoded(frames: &[Frame]) -> Vec<u8> {
    let mut encoder = Encoder::default();
    frames
        .iter()
        .flat_map(|f| encoder.frame(f).unwrap().0)
        .collect()
}

#[test]
fn unix_tape_replays_hand_encoded_stream_and_connected_datagram_rows() {
    // The Net grant is ordinal 1. Each creation consumes the next ordinal.
    // Root and path have varint lengths, backlog is little-endian u16, and
    // Never contributes one zero byte before the send's length and payload.
    // An accept may deliver `Exhausted` (13, 0); it creates nothing.
    let rows: &[(u8, u64, &[u8], u64, (u8, u64))] = &[
        (UNIX_LISTEN, 1, b"\x01r\x04sock\x34\x12", 2, (0, 0)),
        (UNIX_CONNECT, 1, b"\x01r\x04sock\x00", 3, (0, 0)),
        (UNIX_ACCEPT, 2, b"\x00", 0, (13, 0)),
        (UNIX_ACCEPT, 2, b"\x00", 4, (0, 0)),
        (DATAGRAM_OPEN, 1, b"", 5, (0, 0)),
        (DATAGRAM_CONNECT, 5, b"\x01r\x04sock", 0, (0, 0)),
        (DATAGRAM_SEND, 5, b"\x00\x03abc", 0, (0, 0)),
    ];
    let h = header(REVISION);
    let mut encoder = Encoder::default();
    let mut data = encoder
        .frame(&Frame::Grant {
            gap: 0,
            body: BareGrant::Net.into(),
        })
        .unwrap()
        .0;
    for &(op, object, args, value, error) in rows {
        data.extend(
            encoder
                .frame(&Frame::Op {
                    task: 0,
                    op,
                    object,
                    args: Args::Literal(args.to_vec()),
                    out: Out {
                        status: if error.0 == 0 {
                            Status::Ok
                        } else {
                            Status::Error {
                                tag: error.0,
                                code: error.1,
                            }
                        },
                        value,
                        ..Out::default()
                    },
                })
                .unwrap()
                .0,
        );
    }
    data.extend(
        encoder
            .frame(&Frame::End {
                gap: 2,
                ending: ending(),
            })
            .unwrap()
            .0,
    );
    let tape_bytes = [
        block(&h.tape_id, 0, 0, &h.encode(REVISION).unwrap()),
        block(&h.tape_id, END, 1, &data),
    ]
    .concat();
    let mut store = Store::with(&tape_bytes);
    let no_host = Counted::new(None);
    let mut context = context::new(1000);
    let mut local = hirsel_rt_reactor::Sockets::default();
    let mut unix = hirsel_rt_host::unix_net::UnixRequest {
        os: &hirsel_rt_host::host::unix_api::OPERATIONS,
        root: "r",
        path: "sock",
        backlog: 0x1234,
        authorized: true,
        until: None,
        sockets: &raw mut local,
        connecting: None,
        target: None,
        retry: None,
    };
    // SAFETY: the store, provider state and request carriers outlive each call.
    unsafe {
        let (tape, _) =
            Tape::open(REVISION, store.dir(), b"t", Mode::Replay, &h, &expect()).unwrap();
        let (provider, net) = tape
            .on_tape(format::BareGrant::Net, (no_host.provider(), 0))
            .unwrap();
        for &(op, object, _, value, error) in rows {
            let mut bytes = *b"abc";
            let buffer = if op == DATAGRAM_SEND {
                Buffer {
                    data: bytes.as_mut_ptr(),
                    len: bytes.len(),
                    capacity: 0,
                }
            } else {
                empty_buffer()
            };
            let mut r = request(op, 0, handle_like(net, object), &[], buffer);
            r.path = (&raw mut unix).cast();
            let out = hirsel_core_host(&mut context, &provider, &mut r);
            assert_eq!(
                (out.status, out.error, out.value),
                (
                    0,
                    IoError {
                        tag: error.0,
                        code: error.1 as u32,
                    },
                    if value == 0 {
                        0
                    } else {
                        handle_like(net, value)
                    }
                ),
                "op {op}"
            );
            if value != 0 {
                assert!(crate::tape::typed::typed_socket(&provider, out.value));
            }
        }
        assert_eq!(tape.end(&ending()), Ok(()));
    }
    assert_eq!(no_host.calls.get(), 0);
}
