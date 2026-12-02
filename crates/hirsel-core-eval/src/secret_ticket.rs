use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::tls_ticket;

impl Machine<'_> {
    pub(crate) fn secret_ticket(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        let denied = || vec![0, 1, 0, 0];
        let invalid = || vec![0, 2, 0, 0];
        let tampered = || vec![0, 3, 0, 0];
        let payer = t.limits.last().unwrap().clone();
        if op == HostOp::SecretTicketKey {
            if self.cell(a[0]).is_some() {
                return Ok(denied());
            }
            let charge = SecretGrant::logical_size(0, 32).unwrap();
            if let Err(available) = self.admit(&payer, charge) {
                return Ok(vec![charge, 4, 0, available]);
            }
            let key = self.store_sealed(
                SecretPolicy::parse("tls_ticket").unwrap(),
                tls_ticket::mint(),
                payer,
                charge,
                true,
            );
            return Ok(vec![key, 0, 0, 0]);
        }
        let key = self.secret(a[0]).unwrap().clone();
        if !key.opaque || key.policy.uses() != SecretUse::TLS_TICKET {
            return Ok(denied());
        }
        let scope_len = self.load(a[2] + 8, 8);
        let (out, len, size) = if op == HostOp::SecretTicketSeal {
            let psk = self.secret(a[1]).unwrap();
            if !psk.opaque {
                return Ok(denied());
            }
            let Some(size) = tls_ticket::psk_size(&psk.policy) else {
                return Ok(denied());
            };
            let len = self.load(a[3] + 8, 8) + (size + tls_ticket::OVERHEAD) as u64;
            self.take_work(t, table::AEAD, &[scope_len, len])?;
            (a[4], len, size)
        } else {
            self.take_work(t, table::AEAD, &[scope_len, self.load(a[1] + 8, 8)])?;
            let Some((size, len)) = tls_ticket::parts(self.carrier_bytes(a[1])) else {
                return Ok(tampered());
            };
            (a[3], len as u64, size)
        };
        let spare = self.load(out + 16, 8) - self.load(out + 8, 8);
        if len > spare {
            return Ok(vec![len, 4, 0, spare]);
        }
        let dest = self.load(out, 8) + self.load(out + 8, 8);
        let result = if op == HostOp::SecretTicketSeal {
            let psk = self.secret(a[1]).unwrap();
            if psk.bytes.len() != size {
                return Ok(invalid());
            }
            let Some(wire) = tls_ticket::seal(
                &key.bytes,
                size as u8,
                self.carrier_bytes(a[2]),
                &psk.bytes,
                self.carrier_bytes(a[3]),
            ) else {
                return Ok(invalid());
            };
            self.put(dest, &wire);
            len
        } else {
            let charge = SecretGrant::logical_size(0, size as u64).unwrap();
            if let Err(available) = self.admit(&payer, charge) {
                return Ok(vec![charge, 4, 0, available]);
            }
            if key.bytes.len() != 32 {
                self.refund(payer, charge);
                return Ok(invalid());
            }
            let Some(body) = tls_ticket::open(
                &key.bytes,
                size as u8,
                self.carrier_bytes(a[2]),
                self.carrier_bytes(a[1]),
            ) else {
                self.refund(payer, charge);
                return Ok(tampered());
            };
            let (psk, metadata) = body.split_at(size);
            self.put(dest, metadata);
            self.store_sealed(
                tls_ticket::psk_policy(size).unwrap(),
                Zeroizing::new(psk.to_vec()),
                payer,
                charge,
                true,
            )
        };
        self.store(out + 8, 8, self.load(out + 8, 8) + len);
        Ok(vec![result, 0, 0, 0])
    }
}
