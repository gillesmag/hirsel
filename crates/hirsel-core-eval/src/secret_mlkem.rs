use super::*;

impl Machine<'_> {
    pub(crate) fn mlkem_host(&mut self, t: &Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        if op == HostOp::MlKemDraw {
            if self.cell(a[0]).is_some() {
                return Ok(vec![0, 1, 0, 0]);
            }
            let carrier = a[1];
            let size = self.load(carrier + 16, 8);
            if self.load(carrier + 8, 8) != 0 || !matches!(size, 32 | 64) {
                return Ok(vec![0, 2, 0, 0]);
            }
            let (block, offset) = self.check_write(self.load(carrier, 8), size as usize);
            let dest = &mut self.mem[block].bytes[offset..offset + size as usize];
            if hirsel_core_net::hse1::fill_host_random(dest).is_err() {
                std::panic::resume_unwind(Box::new(RunStop("ML-KEM OS randomness unavailable")));
            }
            self.store(carrier + 8, 8, size);
            return Ok(vec![size, 0, 0, 0]);
        }
        if self.load(a[0] + 8, 8) != 32 {
            return Ok(vec![0, 2, 0, 0]);
        }
        let payer = t.limits.last().unwrap().clone();
        let charge = SecretGrant::logical_size(0, 32).unwrap();
        if let Err(available) = self.admit(&payer, charge) {
            return Ok(vec![charge, 4, 0, available]);
        }
        let bytes = Zeroizing::new(self.carrier_bytes(a[0]).to_vec());
        let key = self.store_sealed(
            SecretPolicy::parse("kdf").unwrap(),
            bytes,
            payer,
            charge,
            true,
        );
        Ok(vec![key, 0, 0, 0])
    }
}
