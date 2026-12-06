use super::*;

pub(super) fn closed_sites(grant: bool) {
    let chooser = format::Chooser::Commit;
    let mut tapes = Vec::new();
    for site in [11, 22] {
        let scenario = Scenario::Closed { site, grant };
        let record = timeline(scenario, chooser, None);
        let replay = timeline(scenario, chooser, Some(record.store.file()));
        for run in [record, replay] {
            assert_eq!(run.result, Some(Ok(())), "grant={grant} site={site}");
            let sites: Vec<_> = run
                .events
                .iter()
                .filter(|e| e.kind == hirsel_rt_kernel::tasks::CANCELLED)
                .map(|e| e.value)
                .collect();
            assert_eq!(sites, [site], "grant={grant}");
            tapes.push(run.store.file().to_vec());
        }
    }
    assert_ne!(
        tapes[0], tapes[2],
        "the two cancellation sites need distinct tapes"
    );
}

pub(super) fn positioned_wait() {
    for chooser in [format::Chooser::Fifo, format::Chooser::Commit] {
        let mut tapes = Vec::new();
        for between in [true, false] {
            let scenario = Scenario::Wait { between };
            let record = timeline(scenario, chooser, None);
            let bytes = record.store.file();
            let (header, all) = frames(bytes);
            let wait = all
                .iter()
                .position(|f| matches!(f, Frame::Wait { .. }))
                .unwrap();
            let wake = all
                .iter()
                .position(|f| matches!(f, Frame::Wake { .. }))
                .unwrap();
            assert_eq!(all[wait], Frame::Wait { gap: 0, task: 1 });
            assert_eq!(
                all[wake],
                Frame::Wake {
                    gap: if between { 2 } else { 1 },
                    task: 1,
                    reason: format::WakeReason::Ready,
                }
            );
            let replay = timeline(scenario, chooser, Some(bytes));
            assert_eq!(
                replay.result,
                Some(Ok(())),
                "chooser {chooser:?}, between {between}"
            );
            assert_eq!(replay.script.calls, 0);
            for dropped in [wait, wake] {
                let mut changed = all.clone();
                omit(&mut changed, dropped);
                replay_schedule_fault(
                    &encode(&header, &changed),
                    chooser,
                    if between {
                        "wait-between"
                    } else {
                        "wait-after"
                    },
                    Some(dropped as u64 + 1),
                );
            }
            tapes.push(bytes.to_vec());
        }
        assert_ne!(tapes[0], tapes[1]);
    }
}

pub(super) unsafe extern "C" fn clean_arc(
    _: *mut Context,
    place: *mut u8,
    _: *mut u64,
    _: *mut hirsel_rt_kernel::counted::Worklist,
) -> bool {
    // SAFETY: Latest supplies its owned node in a live slot. The fixture owns
    // the backing stack storage independently of its count.
    unsafe {
        hirsel_rt_kernel::counted::decrement(
            NonNull::new_unchecked(place.cast::<*mut u8>().read()),
            true,
        )
    };
    true
}

pub(super) fn latest_pair() {
    for chooser in [format::Chooser::Fifo, format::Chooser::Commit] {
        let record = timeline(Scenario::Latest, chooser, None);
        let bytes = record.store.file();
        let replay = timeline(Scenario::Latest, chooser, Some(bytes));
        assert_eq!(replay.result, Some(Ok(())));
        let (header, all) = frames(bytes);
        let wake = all
            .iter()
            .position(|f| matches!(f, Frame::Wake { .. }))
            .unwrap();
        assert_eq!(
            all[wake],
            Frame::Wake {
                gap: 2,
                task: 1,
                reason: format::WakeReason::Ready
            }
        );
        for delta in [-1, 1] {
            let mut changed = all.clone();
            *gap(&mut changed[wake]).unwrap() = (2i64 + delta) as u64;
            replay_schedule_fault(
                &encode(&header, &changed),
                chooser,
                "latest",
                Some(wake as u64 + 1),
            );
        }
    }
}

pub(super) fn live_index_ignores_parks() {
    let chooser = format::Chooser::Commit;
    let record = timeline(Scenario::Index, chooser, None);
    let bytes = record.store.file();
    assert_eq!(
        frames(bytes)
            .1
            .iter()
            .find(|frame| matches!(frame, Frame::Choose { .. })),
        Some(&Frame::Choose { gap: 0, index: 2 })
    );
    let replay = timeline(Scenario::Index, chooser, Some(bytes));
    assert_eq!(replay.result, Some(Ok(())));
    for run in [record, replay] {
        assert_eq!(
            run.events
                .iter()
                .find(|event| event.kind == CHECK_CANCEL)
                .unwrap()
                .task,
            3
        );
    }
}

pub(super) fn arc_switch() {
    let chooser = format::Chooser::Commit;
    let record = timeline(Scenario::Arc, chooser, None);
    let replay = timeline(Scenario::Arc, chooser, Some(record.store.file()));
    for run in [record, replay] {
        assert_eq!(run.result, Some(Ok(())));
        assert_eq!(run.arc_last, Some(false));
        assert_eq!(run.arc_unique, Some(true));
        assert_eq!(run.arc_refund, 8);
        let event_values: Vec<_> = run
            .events
            .iter()
            .filter(|event| matches!(event.kind, ARC_SHARE | ARC_RELEASE | ARC_UNWRAP))
            .map(|event| (event.kind, event.value))
            .collect();
        assert_eq!(
            event_values,
            [(ARC_SHARE, 2), (ARC_RELEASE, 0), (ARC_UNWRAP, 1)]
        );
    }
}
