use super::{Corrupt, Decoder, Encoder, Frame, Out, Status, op};

#[test]
fn cancelled_port_next_leaves_the_following_call_on_its_own_wait() {
    let mut wire = [
        &[0x11, 4, 59, 2, 0][..],
        &[0x11, 7, 59, 2, 0],
        &[0x55, 0, 4],
        &[0x42, 0, 2, 0, 0, 0, 0],
        &[0x52, 0, 7, 0, 0, 1, 78, 78],
    ]
    .concat();
    let mut call = Vec::new();
    for word in [3u64, 0, 6, 0, 0, 0, 0, 0, 0] {
        call.extend_from_slice(&word.to_le_bytes());
    }
    call.extend_from_slice(b"queued");
    wire.extend_from_slice(&call);

    let frames = Decoder::default().block(&wire, false).unwrap();
    assert!(matches!(
        frames.as_slice(),
        [
            Frame::Issue { task: 4, op: op::PORT_NEXT, object: 2, .. },
            Frame::Issue { task: 7, op: op::PORT_NEXT, object: 2, .. },
            Frame::Cancel { task: 4, gap: 0 },
            Frame::Done { task: 4, gap: 0, out: Out {
                status: Status::Aborted, value: 0, written: Some(0), payload: absent, ..
            }},
            Frame::Done { task: 7, gap: 0, out: Out {
                status: Status::Ok, value: 0, written: Some(1), payload, ..
            }},
        ] if absent.is_empty() && *payload == call
    ));

    let mut encoder = Encoder::default();
    let mut encoded = Vec::new();
    for frame in &frames {
        let (bytes, data) = encoder.frame(frame).unwrap();
        assert!(data.is_empty());
        encoded.extend_from_slice(&bytes);
    }
    assert_eq!(encoded, wire);
}

#[test]
fn port_next_rejects_noncanonical_delivery_metadata() {
    for (status, id, written, total) in [
        (2, 6, 0, 0),
        (2, 0, 0, 1),
        (2, 6, 1, 72),
        (0, 6, 1, 71),
        (0, 0, 2, 0),
        (3, 0, 0, 0),
    ] {
        let mut wire = vec![
            0x11, 4, 59, 2, 0, 0x42, 0, status, id, written, total, total,
        ];
        wire.resize(wire.len() + usize::from(total), 0);
        assert_eq!(
            Decoder::default().block(&wire, false),
            Err(Corrupt),
            "status {status}, id {id}, written {written}, payload length {total}",
        );
    }
}

#[test]
fn port_next_checks_typed_input_lengths_before_accepting_call_data() {
    let delivery = |words: [u64; 9], total: u64, bytes: &[u8]| {
        let mut wire = vec![0x11, 4, 59, 2, 0, 0x52, 0, 4, 0, 0, 1];
        super::put_varint(&mut wire, total);
        super::put_varint(&mut wire, 72 + bytes.len() as u64);
        wire.extend(words.into_iter().flat_map(u64::to_le_bytes));
        wire.extend_from_slice(bytes);
        Decoder::default().block(&wire, false)
    };

    let rename = [25, 0, 3, 5, 0, 0, 0, 0, 0];
    let write_at = [13, 8, 4096, 8, 0, 0, 0, 0, 0];
    let read_at = [11, 8, 4096, 8, 0, 0, 0, 0, 0];
    let released = [20, 8, 0, 0, 0, 0, 0, 0, 0];
    assert!(matches!(
        delivery(rename, 80, b"oldnewer").unwrap().as_slice(),
        [_, Frame::Done { out: Out { payload, .. }, .. }] if &payload[72..] == b"oldnewer"
    ));
    assert!(matches!(
        delivery(write_at, 80, b"contents").unwrap().as_slice(),
        [_, Frame::Done { out: Out { payload, .. }, .. }] if &payload[72..] == b"contents"
    ));
    assert!(delivery(read_at, 72, b"").is_ok());
    assert!(delivery(released, 72, b"").is_ok());

    let mut extra_word = rename;
    extra_word[8] = 1;
    let mut overflowing = rename;
    overflowing[2] = u64::MAX;
    let mut unknown = rename;
    unknown[0] = 27;
    for (words, total, bytes) in [
        (rename, 81, &b"old\0newer"[..]),
        (write_at, 79, &b"content"[..]),
        (read_at, 80, &b"contents"[..]),
        (released, 73, &b"x"[..]),
        (extra_word, 80, &b"oldnewer"[..]),
        (overflowing, 80, &b"oldnewer"[..]),
        (unknown, 80, &b"oldnewer"[..]),
    ] {
        assert_eq!(delivery(words, total, bytes), Err(Corrupt));
    }
}
