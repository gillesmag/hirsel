use super::{
    AES128_GCM, APPLICATION, Answer, CAPACITY, CUSTODY_RETURNED, FAULT, HANDLE, OPENER, RECEIVE,
    SCHEDULE, SEALER, SECRET, SEND, TLS13, Wasm, diff, pair,
};

pub(super) fn reset_and_exhaustion(w: &mut Wasm) {
    let fresh = w.snapshot();
    let secret = [0x55; 32];
    let old = pair(w, &secret, 0).wasm;
    assert!(diff(&fresh, &w.snapshot()).len() > 400, "live keys");
    w.reset();
    // Four issuances change only the low byte of the little-endian counter.
    let [counter] = diff(&fresh, &w.snapshot())[..] else {
        panic!("reset left data other than the issue counter");
    };
    assert_eq!(w.read(counter, 4), 4u32.to_le_bytes());

    let current = pair(w, &secret, 0);
    for (before, after) in old.into_iter().zip(current.wasm) {
        assert_eq!(before as u32, after as u32, "the table slot was reused");
        assert!(after >> 32 > before >> 32, "the issue number advanced");
    }
    let [send, sealer, receive, opener] = old;
    assert_eq!(w.release(SCHEDULE, send), FAULT);
    assert_eq!(w.release(SEALER, sealer), FAULT);
    assert_eq!(w.release(SCHEDULE, receive), FAULT);
    assert_eq!(w.release(OPENER, opener), FAULT);
    current.release(w);

    let (answer, send) = w.import(TLS13, AES128_GCM, SEND, &secret);
    assert_eq!(answer, Answer::OK);
    // Seed the last two values through the fixture's raw memory access.
    w.write(counter, &(u32::MAX - 1).to_le_bytes());
    let (answer, receive) = w.import(TLS13, AES128_GCM, RECEIVE, &secret);
    assert_eq!(answer, Answer::OK);
    assert_eq!(receive >> 32, u64::from(u32::MAX));

    let live = w.snapshot();
    let unwritten = 0x1122_3344_5566_7788u64;
    w.write(HANDLE, &unwritten.to_le_bytes());
    assert_eq!(
        w.import_with_room(TLS13, AES128_GCM, SEND, &secret, 511),
        (
            Answer {
                tag: CAPACITY | CUSTODY_RETURNED,
                value: 512,
                written: 511,
            },
            unwritten,
        ),
    );
    for input in [&secret[..], &secret[..31]] {
        assert_eq!(
            w.import(TLS13, AES128_GCM, SEND, input),
            (
                Answer {
                    tag: CAPACITY | CUSTODY_RETURNED,
                    value: 512,
                    written: 0,
                },
                unwritten,
            ),
        );
        assert_eq!(w.read(SECRET, input.len()), input);
    }
    assert_eq!(
        w.sealer(send, APPLICATION, 0, 0),
        (
            Answer {
                tag: CAPACITY,
                value: 1040,
                written: 0,
            },
            unwritten,
        ),
    );
    assert_eq!(
        w.opener(receive, APPLICATION),
        (
            Answer {
                tag: CAPACITY,
                value: 1024,
                written: 0,
            },
            unwritten,
        ),
    );
    assert!(
        diff(&live, &w.snapshot()).is_empty(),
        "refusal mutated a slot"
    );

    w.reset();
    w.reset();
    assert_eq!(w.release(SCHEDULE, send), FAULT);
    assert_eq!(w.release(SCHEDULE, receive), FAULT);
    assert_eq!(w.read(counter, 4), u32::MAX.to_le_bytes());
    assert_eq!(
        diff(&fresh, &w.snapshot()),
        (counter..counter + 4).collect::<Vec<_>>(),
    );
    assert_eq!(
        w.import(TLS13, AES128_GCM, RECEIVE, &secret),
        (
            Answer {
                tag: CAPACITY | CUSTODY_RETURNED,
                value: 512,
                written: 0,
            },
            unwritten,
        ),
    );
    assert_eq!(w.read(SECRET, secret.len()), secret);
}
