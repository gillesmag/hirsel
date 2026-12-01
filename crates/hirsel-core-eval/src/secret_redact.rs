//! `secret.redactor` (TLS-5, redaction), as native `secret/redact.rs`.
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::secret_redact::{self, Redactor};

/// A Redactor shares the upper half of the Scram range.
pub(super) const REDACTOR_BASE: u64 = SCRAM_BASE | 1 << 59;

#[derive(Default)]
pub(super) struct EvalRedactor {
    engine: Redactor,
    secrets: u64,
    /// Bytes read since the last finish.
    fed: u64,
    pub(super) charges: Vec<(Limit, u64)>,
}

impl Machine<'_> {
    pub(super) fn secret_redact(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        match op {
            HostOp::SecretRedactor => self.redactor_add(t, None, a[0]),
            HostOp::SecretRedactorAdd => self.redactor_add(t, Some(a[0]), a[1]),
            HostOp::SecretRedact => self.redactor_scrub(t, a[0], Some(a[1]), a[2]),
            HostOp::SecretRedactFinish => self.redactor_scrub(t, a[0], None, a[1]),
            _ => unreachable!(),
        }
    }

    fn redactor_add(&mut self, t: &mut Task, held: Option<u64>, s: u64) -> X<Vec<u64>> {
        let secret = self.secret(s).unwrap();
        let Some(max) = secret.policy.redact() else {
            return Ok(vec![0, 1, 0, 0]);
        };
        let bytes = Arc::clone(&secret.bytes);
        if held.is_some_and(|id| self.host.world.redactors[&id].fed != 0) {
            return Ok(vec![0, 2, 0, 0]);
        }
        let needles = secret_redact::needle_bytes(max);
        self.take_work(t, table::PARSE, &[needles])?;
        let charge = secret_redact::charge(needles, held.is_none());
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, charge) {
            return Ok(vec![charge, 4, 0, available]);
        }
        if !secret_redact::accepts(&bytes) {
            self.refund(payer, charge);
            return Ok(vec![0, 2, 0, 0]);
        }
        let world = &mut self.host.world;
        // A dropped Redactor's word names nothing, so the next may take it.
        let last = world.redactors.keys().next_back();
        let id = held.unwrap_or_else(|| last.map_or(REDACTOR_BASE, |last| last + 1));
        let redactor = world.redactors.entry(id).or_default();
        if redactor.engine.add(&bytes, max).is_err() {
            std::panic::resume_unwind(Box::new(RunStop("HostMemory")));
        }
        redactor.secrets += 1;
        redactor.charges.push((payer, charge));
        Ok(vec![held.map_or(id, |_| redactor.secrets), 0, 0, 0])
    }

    fn redactor_scrub(
        &mut self,
        t: &mut Task,
        id: u64,
        chunk: Option<u64>,
        out: u64,
    ) -> X<Vec<u64>> {
        let fed = self.host.world.redactors[&id].fed;
        let len = chunk.map_or(0, |chunk| self.load(chunk + 8, 8));
        let room = match chunk {
            Some(_) => secret_redact::release(fed, len),
            None => secret_redact::held(fed),
        };
        let (data, used, cap) = (
            self.load(out, 8),
            self.load(out + 8, 8),
            self.load(out + 16, 8),
        );
        if cap - used < room {
            return Ok(vec![room, 4, 0, cap - used]);
        }
        self.take_work(t, table::PARSE, &[len.max(room)])?;
        let input = chunk.map(|chunk| Zeroizing::new(self.carrier_bytes(chunk).to_vec()));
        let mut settled = Zeroizing::new(vec![0; room as usize]);
        let redactor = self.host.world.redactors.get_mut(&id).unwrap();
        let written = match &input {
            Some(input) => {
                redactor.fed += len;
                redactor.engine.feed(input, &mut settled)
            }
            None => {
                redactor.fed = 0;
                redactor.engine.finish(&mut settled)
            }
        };
        if written != 0 {
            self.put(data + used, &settled[..written]);
            self.store(out + 8, 8, used + written as u64);
        }
        Ok(vec![written as u64, 0, 0, 0])
    }
}
