use super::native::{native_opener_with_room, native_sealer_with_room};
use super::{
    AES128_GCM, APPLICATION, Answer, CAPACITY, CUSTODY_RETURNED, DENIED, HANDLE, HANDSHAKE,
    INVALID, OK, OPENER, RECEIVE, SCHEDULE, SEALER, SECRET, SEND, TABLE, TLS13, Wasm,
    native_import,
};
use hirsel_core_net::{ImportUse, packet_epoch::IssueError};

fn refused(requested: u64, available: u64, custody: bool) -> Answer {
    let mut answer = Answer::issue(IssueError::Capacity {
        requested,
        available,
    });
    if custody {
        answer.tag |= CUSTODY_RETURNED;
    }
    answer
}

pub(super) fn refusal_order(w: &mut Wasm) {
    let secret = [0x41; 32];
    let short = &secret[..31];
    let unwritten = u64::MAX;
    w.write(HANDLE, &unwritten.to_le_bytes());
    for (profile, suite, side, expected) in [
        (0, AES128_GCM, 7, Answer::tag(DENIED | CUSTODY_RETURNED)),
        (0, AES128_GCM, SEND, Answer::tag(INVALID | CUSTODY_RETURNED)),
        (TLS13, 1, SEND, Answer::tag(INVALID | CUSTODY_RETURNED)),
        (TLS13, AES128_GCM, SEND, refused(512, 511, true)),
    ] {
        assert_eq!(
            w.import_with_room(profile, suite, side, short, 511),
            (expected, unwritten)
        );
        assert_eq!(w.read(SECRET, short.len()), short);
    }
    assert_eq!(
        w.import_with_room(TLS13, AES128_GCM, SEND, short, 512),
        (Answer::tag(INVALID), unwritten),
    );
    assert_eq!(w.read(SECRET, short.len()), [0; 31]);

    let (answer, send) = w.import_with_room(TLS13, AES128_GCM, SEND, &secret, 512);
    assert_eq!(answer, Answer::OK);
    let (answer, receive) = w.import_with_room(TLS13, AES128_GCM, RECEIVE, &[0x42; 32], 512);
    assert_eq!(answer, Answer::OK);
    let mut native_send = native_import(ImportUse::TrafficSend, &secret).unwrap();
    let mut native_receive = native_import(ImportUse::TrafficReceive, &[0x42; 32]).unwrap();
    let room = 1039;
    for (schedule, space, domain) in [
        (receive, APPLICATION, 0),
        (send, HANDSHAKE, 0),
        (send, APPLICATION, 1),
        (send, APPLICATION, 0),
    ] {
        let native = if schedule == send {
            &mut native_send
        } else {
            &mut native_receive
        };
        let expected = native_sealer_with_room(native, space, domain, 0, room)
            .err()
            .unwrap();
        assert_eq!(
            w.sealer_with_room(schedule, space, domain, 0, room),
            (expected, receive)
        );
    }
    let (answer, sealer) = w.sealer_with_room(send, APPLICATION, 0, 0, 1040);
    assert_eq!(answer, Answer::OK);
    assert!(native_sealer_with_room(&mut native_send, APPLICATION, 0, 0, 1040).is_ok());
    assert_eq!(w.release(SEALER, sealer), OK);
    let expected = native_sealer_with_room(&mut native_send, APPLICATION, 0, 0, 1039)
        .err()
        .unwrap();
    assert_eq!(
        w.sealer_with_room(send, APPLICATION, 0, 0, 1039),
        (expected, sealer)
    );

    for (schedule, native, space) in [
        (send, &native_send, APPLICATION),
        (receive, &native_receive, HANDSHAKE),
        (receive, &native_receive, APPLICATION),
    ] {
        let expected = native_opener_with_room(native, space, 1023).err().unwrap();
        assert_eq!(
            w.opener_with_room(schedule, space, 1023),
            (expected, sealer)
        );
    }
    let (answer, opener) = w.opener_with_room(receive, APPLICATION, 1024);
    assert_eq!(answer, Answer::OK);
    assert!(native_opener_with_room(&native_receive, APPLICATION, 1024).is_ok());
    for (kind, handle) in [(OPENER, opener), (SCHEDULE, send), (SCHEDULE, receive)] {
        assert_eq!(w.release(kind, handle), OK);
    }
}

/// Fixed tables refuse with the native charge when full and reuse released slots.
pub(super) fn capacity(w: &mut Wasm) {
    let secret = [0x33; 32];
    let mut schedules: Vec<_> = (0..TABLE)
        .map(|_| {
            let (a, h) = w.import(TLS13, AES128_GCM, SEND, &secret);
            assert_eq!(a, Answer::OK);
            h
        })
        .collect();
    for (room, available) in [(511, 511), (512, 0)] {
        let (a, _) = w.import_with_room(TLS13, AES128_GCM, SEND, &secret, room);
        assert_eq!(a, refused(512, available, true));
        assert_eq!(w.read(SECRET, 32), secret);
    }
    let sealers: Vec<_> = schedules
        .iter()
        .map(|&s| {
            let (a, h) = w.sealer(s, APPLICATION, 0, 0);
            assert_eq!(a, Answer::OK);
            h
        })
        .collect();
    let last = schedules.pop().unwrap();
    assert_eq!(w.release(SCHEDULE, last), OK);
    let (a, extra) = w.import(TLS13, AES128_GCM, SEND, &secret);
    assert_eq!(a, Answer::OK);
    for (room, available) in [(1039, 1039), (1040, 0)] {
        assert_eq!(
            w.sealer_with_room(extra, APPLICATION, 0, 0, room).0,
            refused(1040, available, false)
        );
    }
    assert_eq!(w.release(SEALER, sealers[0]), OK);
    assert_eq!(
        w.sealer_with_room(extra, APPLICATION, 0, 0, 1040).0,
        Answer::OK
    );
    let (_, receive) = {
        assert_eq!(w.release(SCHEDULE, extra), OK);
        w.import(TLS13, AES128_GCM, RECEIVE, &secret)
    };
    for _ in 0..TABLE {
        assert_eq!(w.opener(receive, APPLICATION).0, Answer::OK);
    }
    for (room, available) in [(1023, 1023), (1024, 0)] {
        assert_eq!(
            w.opener_with_room(receive, APPLICATION, room).0,
            refused(1024, available, false)
        );
    }
}
