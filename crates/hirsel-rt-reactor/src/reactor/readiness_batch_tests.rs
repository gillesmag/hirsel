use super::*;

/// epoll and kqueue honour the plan's completion budget as io_uring does: with 96 descriptors
/// ready and `host.net.completions = 7`, one turn returns at most 7 events (oracle: the plan).
#[test]
fn readiness_turn_returns_at_most_the_planned_completions() {
    let plan = crate::reactor::plan::NetworkSettings::read(
        b"host_v1.Network(net: Some(NetSettings(completions: Some(7))))",
    )
    .unwrap()
    .bind(ReactorPlan::for_batch(64))
    .unwrap();
    let poller = Poller::new_readiness_with(plan).unwrap();
    let mut peers = Vec::new();
    for tag in 1..=96 {
        let (socket, peer) = UnixStream::pair().unwrap();
        let fd = Arc::new(OwnedFd::from(socket));
        poller.add(&fd, tag, true).unwrap();
        peers.push((fd, peer));
    }
    let turn = poller
        .poll(Some(10_000_000))
        .unwrap()
        .expect("an uncontended turn");
    assert!(
        (1..=7).contains(&turn.1),
        "readiness poll returned {} events with a seven-completion turn budget",
        turn.1
    );
    drop(turn);
    #[cfg(target_vendor = "apple")]
    {
        let mut events = vec![crate::ready::Event::EMPTY; 2 * plan.poll_batch as usize];
        let count = poller.wait_slot(&mut events, Some(10_000_000)).unwrap();
        assert!(
            (1..=7).contains(&count),
            "kqueue slot wait returned {count} events with a seven-completion turn budget"
        );
    }
}
