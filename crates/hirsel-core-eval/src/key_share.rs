use super::*;
use hirsel_core_net::{
    agreement_registry::ShareTicket,
    key_agreement::{Group, KeyShare},
};

pub(super) struct Share {
    pub(super) key: KeyShare,
    pub(super) ticket: ShareTicket<media::RegistryCharge>,
}

impl Machine<'_> {
    pub(super) fn key_share(&mut self, t: &Task, a: &[u64]) -> X<Vec<u64>> {
        let group = Group::from_case(a[1]).expect("a checked Group");
        let size = group.public_len() as u64;
        let (_, dst, len, cap) = self.carrier(a[2]);
        let spare = cap - len;
        if spare < size {
            return Ok(vec![size, 4, 0, spare]);
        }
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, 64) {
            return Ok(vec![64, 4, 0, available]);
        }
        let mut point = [0; 65];
        let point = &mut point[..size as usize];
        let key = if let Some(cell) = self.cell(a[0]) {
            let VirtualCell::Random(stream) = &mut self.host.world.cells[cell] else {
                unreachable!("a Random cell");
            };
            match KeyShare::from_draws(
                group,
                |draw| stream.fill(draw).then_some(()).ok_or(()),
                point,
            ) {
                Ok(key) => key,
                Err(()) => {
                    self.refund(payer, 64);
                    return Err(Stop::Cause("Bounds"));
                }
            }
        } else {
            KeyShare::host(group, point).unwrap_or_else(|_| {
                std::panic::resume_unwind(Box::new(RunStop(
                    "secret.key_share: OS key generation: ring Unspecified",
                )))
            })
        };
        self.put(dst + len, point);
        self.store(a[2] + 8, 8, len + size);
        let ticket = self
            .host
            .world
            .agreements
            .new_share()
            .ok_or(Stop::Cause("Bounds"))?;
        Ok(self.media_hold(payer, media::Payload::Share(Share { key, ticket })))
    }

    /// `secret.agree`: consumes the share on every result. Invalid for a
    /// refused `uses`, then the work, then Capacity for the Secret and the
    /// registry entry, all before issue. A bad peer is a delivered Invalid,
    /// and an agreed value a live schedule or agree holds is Denied (TLS-8).
    pub(super) fn secret_agree(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::packet_epoch::IssueError;
        let share = a[0];
        let policy = std::str::from_utf8(self.carrier_bytes(a[2]))
            .ok()
            .and_then(SecretPolicy::agreed);
        let Some(policy) = policy else {
            self.drop_media(share);
            return Ok(vec![0, 2, 0, 0]);
        };
        let Some(media::Media {
            payload: media::Payload::Share(Share { key, .. }),
            ..
        }) = &self.host.world.media[share as usize]
        else {
            unreachable!("checked KeyShare");
        };
        let work = key.group().agree_work();
        if let Err(stop) = self.take_work(t, work, &[0]) {
            self.drop_media(share);
            return Err(stop);
        }
        let size = SecretGrant::logical_size(&[], 32).unwrap();
        let requested = size + media::REGISTRY_CHARGE;
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, requested) {
            self.drop_media(share);
            return Ok(vec![requested, 4, 0, available]);
        }
        match self.agree_share(&payer, share, None, a[1]) {
            Ok((shared, host)) => {
                let bytes = Zeroizing::new(shared.to_vec());
                Ok(vec![
                    self.store_sealed(policy, bytes, payer, size, host),
                    0,
                    0,
                    0,
                ])
            }
            Err(error) => {
                self.refund(payer, size);
                Ok(match error {
                    IssueError::Issued => vec![0, 1, 0, 0],
                    _ => vec![0, 2, 0, 0],
                })
            }
        }
    }
}
