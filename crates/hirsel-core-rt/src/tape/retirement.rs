//! UDP pool refunds are tape inputs of the owner that folds the payer's mailbox.
use super::*;
use hirsel_rt_host::recording::ServedPoolSet;
use hirsel_rt_host::udp_net::SocketCharge;
use hirsel_rt_kernel::funding::Payer;
use hirsel_rt_kernel::recording::Retirement;
use hirsel_rt_kernel::recording::group::Group;
use std::sync::Arc;

/// A pool of the unit whose provider made `handle`; `queue` for a group
/// member's queue. Taken before any host lock: it reads the unit's cell.
#[unsafe(export_name = "hirsel_rt_recording_pool_retirement")]
pub(crate) fn pool_retirement(
    provider: Provider,
    handle: u64,
    intake: bool,
    queue: bool,
) -> Retirement {
    let group = Group::root(cell_of(provider.state), generation_of(handle));
    Retirement {
        owner: group.recording(),
        kind: if queue && !intake {
            hirsel_tape_format::SurvivorKind::GroupQueue
        } else {
            hirsel_tape_format::SurvivorKind::UdpPool
        },
        stream: group.with(|live| units::stream(live)).unwrap_or(0),
        pool: pool_id(handle, intake),
    }
}

fn pool_id(handle: u64, intake: bool) -> u64 {
    ((ordinal_of(handle) as u64) << 1) | u64::from(intake)
}

pub(super) struct Pool {
    charge: Arc<SocketCharge>,
    remaining_closes: usize,
    intake: Option<u64>,
}

#[unsafe(export_name = "hirsel_rt_recording_register_udp_retirements")]
pub(crate) fn register_udp_retirements(
    provider: Provider,
    first: u64,
    members: &[Arc<SocketCharge>],
    intake: Option<Arc<SocketCharge>>,
) {
    let group = Group::root(cell_of(provider.state), generation_of(first));
    group.with(|live| live.register_udp_pools(first, members, intake));
}

/// A replayed served UDP pool closed.
#[unsafe(export_name = "hirsel_rt_recording_close_udp_pool")]
#[expect(clippy::unwrap_used, reason = "a replayed close names a recorded pool")]
fn close_udp_pool(owner: Group, ordinal: u64) {
    owner.with(|live| live.close_udp_pool(ordinal).unwrap());
}

#[unsafe(export_name = "hirsel_rt_recording_served_udp_pools")]
pub(crate) fn served_udp_pools(
    members: &[Arc<SocketCharge>],
    intake: Option<Arc<SocketCharge>>,
) -> Option<ServedPoolSet> {
    let owner = hirsel_rt_kernel::tasks::running::current_group()?;
    owner
        .with(|live| {
            let first = handle(owner.generation, live.objects.len() + 1);
            for _ in members {
                live.objects.push(Object {
                    inner: None,
                    open_resource: false,
                });
            }
            if live.side.mode() == Mode::Replay {
                live.register_udp_pools(first, members, intake);
                return Some(ServedPoolSet {
                    owner,
                    first: ordinal_of(first) as u64,
                });
            }
            let stream = units::stream(live);
            use hirsel_tape_format::SurvivorKind::{GroupQueue, UdpPool};
            let kind = if intake.is_some() {
                GroupQueue
            } else {
                UdpPool
            };
            for (index, member) in members.iter().enumerate() {
                member.record_retirement(Retirement {
                    owner: owner.recording(),
                    kind,
                    stream,
                    pool: pool_id(first + index as u64, false),
                });
            }
            if let Some(intake) = intake {
                intake.record_retirement(Retirement {
                    owner: owner.recording(),
                    kind: UdpPool,
                    stream,
                    pool: pool_id(first, true),
                });
            }
            None
        })
        .flatten()
}

impl Live {
    fn register_udp_pools(
        &mut self,
        first: u64,
        members: &[Arc<SocketCharge>],
        intake: Option<Arc<SocketCharge>>,
    ) {
        let intake_id = intake.map(|charge| {
            let id = pool_id(first, true);
            self.udp_retirements.insert(
                id,
                Pool {
                    charge,
                    remaining_closes: members.len(),
                    intake: None,
                },
            );
            id
        });
        for (index, charge) in members.iter().enumerate() {
            self.udp_retirements.insert(
                pool_id(first + index as u64, false),
                Pool {
                    charge: charge.clone(),
                    remaining_closes: 1,
                    intake: intake_id,
                },
            );
        }
    }

    #[expect(clippy::unwrap_used, reason = "a replayed close names a recorded pool")]
    pub(super) fn close_udp_pool(&mut self, ordinal: u64) -> Result<(), Fault> {
        let entry = self
            .udp_retirements
            .get_mut(&(ordinal << 1))
            .ok_or(Fault::Corrupt)?;
        entry.remaining_closes = 0;
        if let Some(intake) = entry.intake {
            self.udp_retirements
                .get_mut(&intake)
                .unwrap()
                .remaining_closes -= 1;
        }
        Ok(())
    }

    #[expect(clippy::unwrap_used, reason = "the peeked retirement frame is next")]
    pub(super) fn replay_retirements(&mut self, owner: u64, payer: Payer) -> Vec<(Payer, u64)> {
        self.fresh_takes();
        let own = units::stream(self);
        let mut refunds = Vec::new();
        let Some(replay) = self.side.replay().filter(|_| self.fault.is_none()) else {
            return refunds;
        };
        while let Ok(&Frame::Retired {
            gap,
            task,
            stream,
            pool,
            point,
            count,
        }) = replay.peek()
        {
            if gap.checked_add(self.schedule.last) != Some(self.schedule.events)
                || task != owner
                || point != units::point(hirsel_rt_kernel::recording::group::binding())
                || count != self.takes.count
            {
                break;
            }
            if stream != own {
                let ordinal = pool >> 1;
                let intake = pool & 1 != 0;
                use hirsel_tape_format::{
                    SurvivorKind::{GroupQueue, UdpPool},
                    SurvivorName,
                };
                let key = if intake {
                    SurvivorName {
                        kind: UdpPool,
                        stream,
                        ordinal,
                    }
                } else {
                    let queue = SurvivorName {
                        kind: GroupQueue,
                        stream,
                        ordinal,
                    };
                    if self.takes.survivors.contains_key(&queue) {
                        queue
                    } else {
                        SurvivorName {
                            kind: UdpPool,
                            stream,
                            ordinal,
                        }
                    }
                };
                let Some(&(surv_payer, bytes)) = self.takes.survivors.get(&key) else {
                    self.schedule_fault(None);
                    return refunds;
                };
                if !surv_payer.is_current_owner(payer) {
                    self.schedule_fault(None);
                    return refunds;
                }
                self.takes.survivors.remove(&key);
                replay.next().unwrap();
                self.schedule.last = self.schedule.events;
                refunds.push((surv_payer, bytes));
                continue;
            }
            let Some(entry) = self
                .udp_retirements
                .get(&pool)
                .filter(|p| p.remaining_closes == 0)
            else {
                self.schedule_fault(None);
                return refunds;
            };
            if !entry.charge.refund_replayed(payer) {
                self.schedule_fault(None);
                return refunds;
            }
            replay.next().unwrap();
            self.schedule.last = self.schedule.events;
            self.udp_retirements.remove(&pool);
        }
        refunds
    }
}
