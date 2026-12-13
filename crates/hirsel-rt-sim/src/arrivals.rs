//! In-flight cross-Unit arrival holding and per-lane FIFO delivery (CONC-17).
pub use hirsel_rt_kernel::sim_hooks::ArrivalLaneKey;
use hirsel_rt_kernel::sim_hooks::{SimArrival, SimEventSeq};
use std::collections::{BTreeMap, VecDeque};

pub struct HeldArrival {
    pub seq: SimEventSeq,
    pub enqueued_step: u64,
    pub tag: u64,
    pub payload: Option<SimArrival>,
}

impl std::fmt::Debug for HeldArrival {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldArrival")
            .field("seq", &self.seq)
            .field("enqueued_step", &self.enqueued_step)
            .field("tag", &self.tag)
            .field("has_payload", &self.payload.is_some())
            .finish()
    }
}

#[derive(Default)]
pub struct InFlightArrivals {
    lanes: BTreeMap<ArrivalLaneKey, VecDeque<HeldArrival>>,
}

impl InFlightArrivals {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue(
        &mut self,
        lane: ArrivalLaneKey,
        seq: SimEventSeq,
        enqueued_step: u64,
        tag: u64,
        payload: Option<SimArrival>,
    ) {
        self.lanes.entry(lane).or_default().push_back(HeldArrival {
            seq,
            enqueued_step,
            tag,
            payload,
        });
    }

    pub fn pop_front(&mut self, lane: ArrivalLaneKey) -> Option<HeldArrival> {
        let queue = self.lanes.get_mut(&lane)?;
        let item = queue.pop_front();
        if queue.is_empty() {
            self.lanes.remove(&lane);
        }
        item
    }

    pub fn peek_front(&self, lane: ArrivalLaneKey) -> Option<&HeldArrival> {
        self.lanes.get(&lane).and_then(VecDeque::front)
    }

    pub fn is_empty(&self) -> bool {
        self.lanes.values().all(VecDeque::is_empty)
    }

    pub fn len(&self) -> usize {
        self.lanes.values().map(VecDeque::len).sum()
    }

    pub fn lane_count(&self) -> usize {
        self.lanes.values().filter(|q| !q.is_empty()).count()
    }

    pub fn contains_lane(&self, lane: &ArrivalLaneKey) -> bool {
        self.lanes.get(lane).is_some_and(|q| !q.is_empty())
    }

    pub fn non_empty_lanes(&self) -> impl Iterator<Item = ArrivalLaneKey> + '_ {
        self.lanes
            .iter()
            .filter_map(|(&lane, q)| (!q.is_empty()).then_some(lane))
    }

    pub fn overdue_lanes(&self, current_step: u64, max_deferral: u32) -> Vec<ArrivalLaneKey> {
        let cap = u64::from(max_deferral);
        self.lanes
            .iter()
            .filter_map(|(&lane, q)| {
                let front = q.front()?;
                (current_step.saturating_sub(front.enqueued_step) >= cap).then_some(lane)
            })
            .collect()
    }

    pub fn clear(&mut self) {
        self.lanes.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_rt_kernel::sim_hooks::{SimObjectId, SimUnitId};

    #[test]
    fn per_connection_fifo_and_canonical_lane_order() {
        let mut arrivals = InFlightArrivals::new();
        assert!(arrivals.is_empty());

        let conn_a = ArrivalLaneKey::ConnToOwner {
            conn: SimObjectId(1),
            owner: SimUnitId(0),
        };
        let conn_b = ArrivalLaneKey::ConnToOwner {
            conn: SimObjectId(2),
            owner: SimUnitId(1),
        };
        let posted_refund = ArrivalLaneKey::PostedRefund {
            reg: SimObjectId(9),
            from: SimUnitId(1),
            home: SimUnitId(0),
        };

        arrivals.enqueue(posted_refund, SimEventSeq(0), 0, 900, None);
        arrivals.enqueue(conn_b, SimEventSeq(1), 1, 10, None);
        arrivals.enqueue(conn_b, SimEventSeq(2), 2, 20, None);
        arrivals.enqueue(conn_a, SimEventSeq(3), 3, 1, None);

        assert_eq!(arrivals.len(), 4);
        assert_eq!(arrivals.lane_count(), 3);
        let lanes: Vec<ArrivalLaneKey> = arrivals.non_empty_lanes().collect();
        assert_eq!(lanes, vec![conn_a, conn_b, posted_refund]);
        assert_eq!(posted_refund.target_unit(), SimUnitId(0));

        assert_eq!(arrivals.pop_front(conn_b).map(|a| a.tag), Some(10));
        assert_eq!(arrivals.pop_front(conn_b).map(|a| a.tag), Some(20));
        assert!(arrivals.pop_front(conn_b).is_none());
        assert!(!arrivals.contains_lane(&conn_b));
    }

    #[test]
    fn overdue_lanes_enforce_bounded_deferral_budget() {
        let mut arrivals = InFlightArrivals::new();
        let lane_early = ArrivalLaneKey::ConnToOwner {
            conn: SimObjectId(0),
            owner: SimUnitId(1),
        };
        let lane_late = ArrivalLaneKey::SharedRefund {
            from: SimUnitId(1),
            home: SimUnitId(0),
        };

        arrivals.enqueue(lane_early, SimEventSeq(0), 5, 1, None);
        arrivals.enqueue(lane_late, SimEventSeq(1), 12, 2, None);

        assert!(arrivals.overdue_lanes(12, 8).is_empty());
        assert_eq!(arrivals.overdue_lanes(13, 8), vec![lane_early]);
        assert_eq!(arrivals.overdue_lanes(20, 8), vec![lane_early, lane_late]);
    }
}
