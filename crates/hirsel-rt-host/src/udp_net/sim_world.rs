//! `Carrier::SimWorld` creation, step dispatch, and test fixture helpers for `WorldSimUdp`.

use super::{
    Call, Carrier, PacketCarrier, Resource, SocketCharge, complete, count, operands, run_state,
};
use crate::{
    host_file::Files,
    os_net::{EXHAUSTED, signal},
    provider::*,
};
use hirsel_core_net::udp::{Steer, TxPacket};
use hirsel_rt_kernel::provider::{
    Outcome, Request, STEP_PENDING, Step,
    deadline::{DeadlineSite, Due},
};
use std::{net::SocketAddr, sync::Arc};

impl Call {
    pub(super) unsafe fn create_sim_world(&mut self, bind: bool) -> Outcome {
        // SAFETY: the request pins `Files`, `packets`, and the caller's charge.
        unsafe {
            let files = &mut *self.files;
            let ledger = run_state(files.registry.run_grants()).ledger.clone();
            let (members, steer_quic) = self
                .group
                .map_or((1u16, false), |(n, steer)| (n.get(), steer == Steer::Quic));
            let key_count = if self.group.is_some() {
                1 + u64::from(members)
            } else {
                1
            };
            let Some(first_key) = ledger.handles.native(key_count) else {
                return signal(EXHAUSTED);
            };
            let opts = hirsel_rt_kernel::sim_hooks::SimUdpCreateOpts {
                endpoint: crate::sim_world::to_sim_addr(self.endpoint),
                bind,
                slots: self.options.slots() as u32,
                slot_bytes: self.options.slot_bytes() as u32,
                recv_bytes: self.options.recv_bytes(),
                send_bytes: self.options.send_bytes(),
                members,
                steer_quic,
            };
            let (sim_ids, actual) = match hirsel_rt_kernel::sim_hooks::udp_create(opts) {
                Ok(res) => res,
                Err(error) => {
                    return Outcome {
                        error,
                        ..Outcome::default()
                    };
                }
            };
            self.endpoint = crate::sim_world::from_sim_addr(actual);
            #[expect(clippy::unwrap_used, reason = "create takes its admitted charge once")]
            let mut charge = self.charge.take().unwrap();
            let per_member = self.options.charge(None) + 8;
            let intake = if self.group.is_some() {
                let bytes = self.options.charge(None);
                Some(Arc::new(SocketCharge::new(
                    ledger.clone(),
                    first_key + sim_ids.len() as u64,
                    charge.partition(bytes),
                )))
            } else {
                None
            };
            let v6 = self.endpoint.family == 1;
            for (index, sim_id) in sim_ids.into_iter().enumerate() {
                let key = first_key + index as u64;
                let member_charge = Arc::new(SocketCharge::new(
                    ledger.clone(),
                    key,
                    charge.partition(per_member),
                ));
                files.udp_sockets.insert(
                    key,
                    Resource {
                        carrier: Carrier::SimWorld(crate::sim_world::SimUdpHandle {
                            id: sim_id,
                            _charge: member_charge,
                            _intake: intake.clone(),
                        }),
                        provider: self.provider,
                        rules: self.rules.clone(),
                        options: self.options,
                        v6,
                        bound: bind,
                        receiving: bind,
                        #[cfg(feature = "record")]
                        tape_id: None,
                    },
                );
                if self.group.is_some() {
                    let output = &mut *self.packets;
                    output.data.cast::<u64>().add(output.len).write(key);
                    output.len += 1;
                }
            }
            if self.group.is_some() {
                Outcome::default()
            } else {
                count(first_key as usize)
            }
        }
    }
}

/// Insert a `Carrier::SimWorld` UDP socket directly into `files` with a real
/// `SocketLedger` & `SocketCharge` for NET-16 crossing and handover tests.
#[cfg(feature = "unit-check")]
pub fn insert_sim_world_udp_for_test(
    files: &mut Files,
    sim_id: hirsel_rt_kernel::sim_hooks::SimObjectId,
    charge: hirsel_rt_kernel::funding::charge::Charge,
) -> u64 {
    let ledger = run_state(files.registry.run_grants()).ledger.clone();
    #[expect(clippy::unwrap_used, reason = "test ledger has ample UDP keys")]
    let key = ledger.handles.native(1).unwrap();
    let socket_charge = Arc::new(SocketCharge::new(ledger, key, charge));
    #[expect(clippy::unwrap_used, reason = "valid test UDP options")]
    let options = hirsel_core_net::udp::Options::new(8, 2048, 0, 0).unwrap();
    files.udp_sockets.insert(
        key,
        Resource {
            carrier: Carrier::SimWorld(crate::sim_world::SimUdpHandle {
                id: sim_id,
                _charge: socket_charge,
                _intake: None,
            }),
            provider: crate::sim_world::net_provider(),
            rules: Arc::new(hirsel_core_net::udp::UdpRules::new(
                std::iter::empty(),
                hirsel_core_net::udp::DEFAULT_DSCP,
                false,
            )),
            options,
            v6: false,
            bound: true,
            receiving: true,
            #[cfg(feature = "record")]
            tape_id: None,
        },
    );
    key
}

pub(super) unsafe fn step_sim_world(
    request: &mut Request,
    call: &mut Call,
    resource: &mut Resource,
    sim_id: hirsel_rt_kernel::sim_hooks::SimObjectId,
    token: u64,
) -> Step {
    // SAFETY: pinned `Call` operands and valid `sim_id` handle.
    unsafe {
        match request.operation {
            UDP_LOCAL_ADDR => match hirsel_rt_kernel::sim_hooks::udp_local_addr(sim_id) {
                Ok(addr) => {
                    call.endpoint = crate::sim_world::from_sim_addr(addr);
                    complete(Outcome::default())
                }
                Err(error) => complete(Outcome {
                    error,
                    ..Outcome::default()
                }),
            },
            UDP_SEND => {
                let packets = operands(call.packets);
                let bytes = crate::tls::bytes(&*call.bytes);
                let descs: Vec<hirsel_rt_kernel::sim_hooks::SimUdpTxDesc> = packets
                    .iter()
                    .copied()
                    .map(|p| {
                        let tx = TxPacket::from(p);
                        hirsel_rt_kernel::sim_hooks::SimUdpTxDesc {
                            to: crate::sim_world::to_sim_addr(tx.to.into()),
                            offset: tx.at as usize,
                            len: tx.len as usize,
                            ecn: tx.ecn,
                        }
                    })
                    .collect();
                match hirsel_rt_kernel::sim_hooks::udp_send(sim_id, bytes, &descs) {
                    Ok(n) => {
                        resource.receiving |= n != 0;
                        complete(count(n))
                    }
                    Err(error) => complete(Outcome {
                        error,
                        ..Outcome::default()
                    }),
                }
            }
            UDP_TRY_RECV | UDP_RECV => {
                let waits = request.operation == UDP_RECV;
                hirsel_rt_kernel::sim_hooks::udp_abort(sim_id, token);
                let due = if waits {
                    DeadlineSite::Provider.query(call.until, token)
                } else {
                    Due::Never
                };
                let out_bytes = &mut *call.bytes;
                let out_packets = &mut *call.packets;
                let spare_bytes = out_bytes.capacity.saturating_sub(out_bytes.len);
                let spare_packets = out_packets.capacity.saturating_sub(out_packets.len);
                let buf = if spare_bytes == 0 {
                    &mut [][..]
                } else {
                    std::slice::from_raw_parts_mut(out_bytes.data.add(out_bytes.len), spare_bytes)
                };
                let base_offset = out_bytes.len;
                match hirsel_rt_kernel::sim_hooks::udp_recv(
                    sim_id,
                    buf,
                    spare_packets,
                    waits,
                    token,
                ) {
                    Ok(Some((written, recs))) => {
                        let mut delivered = 0usize;
                        for rec in recs {
                            let peer: SocketAddr = rec.peer.into();
                            if !resource.bound && !resource.rules.permits_ingress(peer, || 1) {
                                continue;
                            }
                            let carrier = PacketCarrier {
                                case: 0,
                                stamp: super::stamps::OptionRxStampCarrier::NONE,
                                peer: peer.into(),
                                at: (base_offset + rec.offset) as u64,
                                len: rec.len,
                                truncated: rec.len > rec.appended as u64,
                                ecn: rec.ecn,
                            };
                            out_packets
                                .data
                                .cast::<PacketCarrier>()
                                .add(out_packets.len)
                                .write(carrier);
                            out_packets.len += 1;
                            delivered += 1;
                        }
                        out_bytes.len += written;
                        complete(count(delivered))
                    }
                    Ok(None) => {
                        if due == Due::Passed {
                            hirsel_rt_kernel::sim_hooks::udp_abort(sim_id, token);
                            complete(signal(6))
                        } else {
                            Step {
                                kind: STEP_PENDING,
                                deadline_ns: due.host().unwrap_or(0),
                                ..Step::default()
                            }
                        }
                    }
                    Err(error) => complete(Outcome {
                        error,
                        ..Outcome::default()
                    }),
                }
            }
            _ => complete(crate::os_net::error(libc::EOPNOTSUPP)),
        }
    }
}
