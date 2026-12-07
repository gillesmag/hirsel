use super::*;

#[test]
fn take_position_wins_before_receiver_and_later_corruption() {
    use format::{Arrival, TakeBody, TakePoint};

    for (passed, body, verdict) in [
        (
            true,
            TakeBody::encode(&Arrival::Close(99)),
            Some(Mismatch::Schedule),
        ),
        (
            false,
            TakeBody::encode(&Arrival::Close(99)),
            Some(Mismatch::Take),
        ),
        (false, TakeBody::encode(&Arrival::Cancel), None),
    ] {
        let header = header(REVISION);
        let mut stream = block(&header.tape_id, 0, 0, &header.encode(REVISION).unwrap());
        let (mut payload, continuation) = Encoder::default()
            .frame(&Frame::Take {
                gap: 0,
                point: TakePoint::Operation,
                count: 0,
                body,
            })
            .unwrap();
        assert!(continuation.is_empty());
        // The checked bytes of the second frame select an undefined query.
        payload.extend([0x18, 0, 0, 0, 0xff]);
        stream.extend(block(&header.tape_id, format::END, 1, &payload));
        let mut store = Store::default();
        store.files.insert(b"t".to_vec(), stream);
        // SAFETY: the test pins the directory provider and reads an offline tape.
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"t",
                Mode::Replay,
                &header,
                &expect(),
            )
        }
        .unwrap();
        let owner = Some(tape.group());
        if passed {
            hirsel_rt_kernel::recording::group::Group::reach(owner);
        }
        let take = || crate::tape::units::replay::due(owner, false, |_| None, None);
        if let Some(kind) = verdict {
            assert!(take().is_none());
            assert_eq!(
                tape.group().check(),
                Err(Fault::Diverged(Divergence { at: 1, kind }))
            );
        } else {
            assert!(matches!(
                take(),
                Some(hirsel_rt_kernel::recording::units::Due::Cancel)
            ));
            assert!(take().is_none());
            assert_eq!(tape.group().check(), Err(Fault::Corrupt));
        }
    }
}

#[test]
fn observation_coordinates_precede_its_query_object_and_arguments() {
    use format::{Deadline, Observation, Phase, TakePoint};

    let recorded = Observation::Deadline {
        op: SLEEP_UNTIL,
        clock: 2,
        at: 100,
        answer: Deadline::Passed,
    };
    let wrong = |op, clock, at| Observation::Deadline {
        op,
        clock,
        at,
        answer: Deadline::Timer,
    };
    for (phase, observed, kind) in [
        (Phase::Resume, wrong(1, 3, 99), Mismatch::Schedule),
        (
            Phase::Issue,
            Observation::Handles {
                op: 1,
                count: 3,
                reserved: false,
            },
            Mismatch::Op,
        ),
        (Phase::Issue, wrong(1, 3, 99), Mismatch::Op),
        (Phase::Issue, wrong(SLEEP_UNTIL, 3, 99), Mismatch::Object),
        (Phase::Issue, wrong(SLEEP_UNTIL, 2, 99), Mismatch::Arg),
    ] {
        let header = header(REVISION);
        let frames = [
            Frame::Observe {
                gap: 0,
                task: 0,
                point: TakePoint::Operation,
                phase: Phase::Issue,
                observation: recorded.clone(),
            },
            Frame::End {
                gap: 0,
                ending: ending(),
            },
        ];
        let mut store = Store::default();
        store.files.insert(b"t".to_vec(), encode(&header, &frames));
        // SAFETY: the directory and its bytes stay pinned through the replay.
        let (tape, _) = unsafe {
            Tape::open(
                REVISION,
                store.dir(),
                b"t",
                Mode::Replay,
                &header,
                &expect(),
            )
        }
        .unwrap();
        let owner = tape.group();
        assert!(
            owner
                .with(|live| live.observe(0, phase, observed))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            owner.check(),
            Err(Fault::Diverged(Divergence { at: 1, kind }))
        );
    }
}
