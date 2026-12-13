use super::*;
use hirsel_rt_kernel::{
    sim_hooks::{
        self, CrossingPhase, alloc_clock_id, alloc_event_seq, alloc_object_id, alloc_unit_id,
        bind_sim_telemetry, clock_bind_telemetry, clock_create, clock_mono_ns, now_world_ns,
        on_register_last_release, on_register_new, on_register_publish, on_register_read,
        on_step_slice, sim_telemetry_stamp,
    },
    unit::{sim_park_receiver, sim_spin_peer, wake_key},
    units::{hooks::has_xready, hooks::take_xready, maybe_yield, park},
};

#[test]
fn sim_session_wires_sim_hooks_pool_hooks_and_wake_contract() {
    assert!(!sim_hooks::is_active());
    assert_eq!(alloc_unit_id(), None);

    let session = SimSession::enter(SimCoordinator::new(0x2a));
    assert!(sim_hooks::is_active());

    assert_eq!(alloc_unit_id(), Some(SimUnitId(0)));
    assert_eq!(alloc_unit_id(), Some(SimUnitId(1)));
    assert_eq!(alloc_object_id(), Some(SimObjectId(0)));
    assert_eq!(alloc_clock_id(), Some(SimClockId(0)));
    assert_eq!(alloc_event_seq(), Some(SimEventSeq(0)));
    assert_eq!(now_world_ns(), Some(0));

    let reg = on_register_new(0xfeed_0000);
    assert_eq!(reg, SimObjectId(1));
    on_register_publish(reg, CrossingPhase::Before);
    on_register_publish(reg, CrossingPhase::After);
    on_register_read(reg, CrossingPhase::Before);
    on_register_read(reg, CrossingPhase::After);
    on_register_last_release(reg, CrossingPhase::Before);
    on_register_last_release(reg, CrossingPhase::After);
    on_step_slice();

    bind_sim_telemetry();
    assert_eq!(sim_telemetry_stamp(), Some(0));
    let c1 = clock_create(777_000, 1_700_000_000_000, true);
    assert_eq!(clock_mono_ns(c1), 777_000);
    clock_bind_telemetry(c1);
    assert_eq!(sim_telemetry_stamp(), Some(777_000));

    park(Some(5_000));
    maybe_yield();
    assert!(!has_xready());
    session.push_ready(11, Ready::READABLE);
    session.push_ready(22, Ready::WRITABLE);
    assert!(has_xready());
    let mut seen = Vec::new();
    take_xready(|tag, ready| seen.push((tag, ready)));
    assert_eq!(seen, vec![(11, Ready::READABLE), (22, Ready::WRITABLE)]);
    assert!(!has_xready());

    let key = UnitKey::new(3, 1);
    let mut ready_probe_called = false;
    assert!(!sim_spin_peer(key, &mut || {
        ready_probe_called = true;
        true
    }));
    assert!(!ready_probe_called);
    wake_key(key);
    sim_park_receiver();

    let (coord, counters) = session.finish();
    assert!(!sim_hooks::is_active());
    assert_eq!(alloc_unit_id(), None);
    assert_eq!(sim_telemetry_stamp(), None);

    assert_eq!(counters.park_deadlines, vec![Some(5_000), None]);
    assert_eq!(counters.yield_count, 1);
    assert_eq!(counters.woken_keys, vec![key]);
    assert_eq!(coord.crossing_log.len(), 8);
    assert_eq!(
        coord.crossing_log[0].point,
        CrossingPoint::before(CrossingKind::RegisterPublish(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[1].point,
        CrossingPoint::after(CrossingKind::RegisterPublish(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[2].point,
        CrossingPoint::before(CrossingKind::RegisterRead(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[3].point,
        CrossingPoint::after(CrossingKind::RegisterRead(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[4].point,
        CrossingPoint::before(CrossingKind::RegisterLastRelease(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[5].point,
        CrossingPoint::after(CrossingKind::RegisterLastRelease(reg), Some(reg))
    );
    assert_eq!(
        coord.crossing_log[6].point,
        CrossingPoint::after(CrossingKind::StepSlice, None)
    );
    assert_eq!(
        coord.crossing_log[7].point,
        CrossingPoint::after(CrossingKind::StepSlice, None)
    );

    let session2 = SimSession::enter(SimCoordinator::new(0x2b));
    assert_eq!(sim_telemetry_stamp(), None);
    bind_sim_telemetry();
    assert_eq!(sim_telemetry_stamp(), Some(0));
    let _ = session2.finish();
}
