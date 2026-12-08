use super::*;
use hirsel_core_net::pq_exchange::{self as pq, ExchangeError};

fn key_error(error: ExchangeError) -> Vec<u64> {
    match error {
        ExchangeError::Invalid => vec![0, 2, 0, 0],
        ExchangeError::Capacity { need, available } => vec![need as u64, 4, 0, available as u64],
        ExchangeError::Provider => {
            std::panic::resume_unwind(Box::new(RunStop("PQ exchange provider failed")))
        }
    }
}

impl Machine<'_> {
    pub(super) fn pq_exchange(&mut self, payer: Limit, op: HostOp, a: &[u64]) -> Vec<u64> {
        match op {
            HostOp::SecretOfferClient => self.pq_begin(payer, a[0], a[1], None, a[2]),
            HostOp::SecretAnswerServer => self.pq_begin(payer, a[0], a[2], Some(a[1]), a[3]),
            HostOp::SecretFinishClient => {
                let Media {
                    owner,
                    payload: Payload::ClientOffer(offer),
                    ..
                } = self.host.world.media[a[0] as usize].take().unwrap()
                else {
                    unreachable!()
                };
                let bytes = offer.charge();
                let result = match self.admit(&payer, IKM_CHARGE) {
                    Err(available) => vec![IKM_CHARGE, 4, 0, available],
                    Ok(()) => {
                        let peer = self.carrier_bytes(a[1]);
                        match task_stack::on_host(|| offer.finish_client(peer)) {
                            Ok(ikm) => self.media_hold(payer, Payload::Ikm(ikm)),
                            Err(error) => {
                                self.refund(payer, IKM_CHARGE);
                                key_error(error)
                            }
                        }
                    }
                };
                self.refund(owner, bytes);
                result
            }
            HostOp::ScheduleTls13Pq => {
                let Media {
                    owner,
                    payload: Payload::Ikm(ikm),
                    ..
                } = self.host.world.media[a[3] as usize].take().unwrap()
                else {
                    unreachable!()
                };
                let result = self.pq_schedule(payer, ikm, a);
                self.refund(owner, IKM_CHARGE);
                result
            }
            _ => unreachable!(),
        }
    }

    fn pq_begin(
        &mut self,
        payer: Limit,
        group: u64,
        random: u64,
        peer: Option<u64>,
        out: u64,
    ) -> Vec<u64> {
        if self.cell(random).is_some() {
            return vec![0, 1, 0, 0];
        }
        let Some(group) = pq::group_from_case(group) else {
            return key_error(ExchangeError::Invalid);
        };
        if peer.is_some_and(|p| self.carrier_bytes(p).len() != pq::share_len(group, Side::Client)) {
            return key_error(ExchangeError::Invalid);
        }
        let (side, requested) = if peer.is_some() {
            (Side::Server, IKM_CHARGE)
        } else {
            (Side::Client, pq::offer_charge(group))
        };
        let need = pq::share_len(group, side);
        let len = self.load(out + 8, 8);
        let spare = self.load(out + 16, 8) - len;
        if spare < need as u64 {
            return vec![need as u64, 4, 0, spare];
        }
        if let Err(available) = self.admit(&payer, requested) {
            return vec![requested, 4, 0, available];
        }
        let mut public = [0; 1568];
        let result = task_stack::on_host(|| match peer {
            None => pq::offer_client(group, &mut public).map(Payload::ClientOffer),
            Some(p) => {
                pq::answer_server(group, self.carrier_bytes(p), &mut public).map(Payload::Ikm)
            }
        });
        match result {
            Ok(state) => {
                self.put(self.load(out, 8) + len, &public[..need]);
                self.store(out + 8, 8, len + need as u64);
                self.media_hold(payer, state)
            }
            Err(error) => {
                self.refund(payer, requested);
                key_error(error)
            }
        }
    }

    fn pq_schedule(&mut self, payer: Limit, ikm: HandshakeIkm, a: &[u64]) -> Vec<u64> {
        let Some((format, algorithm)) = packet_epoch::traffic_profile(a[0], a[1]) else {
            return issue_error(IssueError::Invalid);
        };
        let requested = packet_epoch::SCHEDULE_CHARGE;
        if let Err(available) = self.admit(&payer, requested) {
            return issue_error(IssueError::Capacity {
                requested,
                available,
            });
        }
        let hash = self.carrier_bytes(a[4]);
        match task_stack::on_host(|| ikm.into_schedule(format, algorithm, sender(a[2]), hash)) {
            Ok(schedule) => {
                let row = self.media_hold(payer, Payload::Schedule(schedule));
                self.host.world.media[row[0] as usize]
                    .as_mut()
                    .unwrap()
                    .resumption_opaque = true;
                row
            }
            Err(error) => {
                self.refund(payer, requested);
                issue_error(error)
            }
        }
    }
}
