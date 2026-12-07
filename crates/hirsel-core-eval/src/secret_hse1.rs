//! `hse1` (docs/spec/core-crypto.md "HSE1 sealed objects"), as native `secret/hse1.rs`.
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::{
    hse1::{self, Fields, OpenGrant, Opener, Opening},
    key_wrap::KeyFailure,
};

/// An `Opening` takes the range above the Redactors'.
pub(super) const HSE1_BASE: u64 = secret_redact::REDACTOR_BASE | 1 << 58;
/// An `Opening`'s charge: its private chunk of 65,536 bytes and its state.
const OPENING_CHARGE: u64 = 66_048;
const PUBLIC_LEN: u64 = 1568;

pub(super) struct EvalOpening {
    engine: Opening,
    /// The plaintext length its headers state.
    len: u64,
    /// A tag refusal ends the opening: every later chunk is `Tampered`.
    tampered: bool,
    pub(super) charge: (Limit, u64),
}

/// The run's answer for a refusal: the `KeyError` case plus one.
fn refusal(failure: KeyFailure) -> Vec<u64> {
    let tag = match failure {
        KeyFailure::Denied => 1,
        KeyFailure::Invalid => 2,
        KeyFailure::Tampered => 3,
        KeyFailure::Provider(reason) => std::panic::resume_unwind(Box::new(RunStop(reason))),
    };
    vec![0, tag, 0, 0]
}

impl Machine<'_> {
    pub(super) fn hse1(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        match op {
            HostOp::Hse1Recipient => Ok(self.hse1_recipient(a[0], a[1])),
            HostOp::Hse1Open => self.hse1_open(t, a),
            HostOp::Hse1OpenChunk => self.hse1_open_chunk(t, a),
            _ => unreachable!(),
        }
    }

    /// Whether `s` carries the `store_restore` use.
    fn hse1_permits(&self, s: u64) -> bool {
        let secret = self.secret(s).unwrap();
        secret.policy.uses().permits(SecretUse::STORE_RESTORE)
    }

    /// The opener of a `store_restore` key: `Invalid` unless its bytes are a 64-byte seed.
    fn hse1_opener(&self, s: u64) -> Result<Opener, KeyFailure> {
        let secret = self.secret(s).unwrap();
        let seed =
            <[u8; 64]>::try_from(secret.bytes.as_slice()).map_err(|_| KeyFailure::Invalid)?;
        let seed = Zeroizing::new(seed);
        task_stack::on_host(|| Opener::from_seed(&seed))
    }

    fn hse1_recipient(&mut self, s: u64, out: u64) -> Vec<u64> {
        if !self.hse1_permits(s) {
            return refusal(KeyFailure::Denied);
        }
        let (data, used, cap) = (
            self.load(out, 8),
            self.load(out + 8, 8),
            self.load(out + 16, 8),
        );
        if cap - used < PUBLIC_LEN {
            return vec![PUBLIC_LEN, 4, 0, cap - used];
        }
        let opener = match self.hse1_opener(s) {
            Ok(opener) => opener,
            Err(failure) => return refusal(failure),
        };
        self.put(data + used, opener.recipient().public_bytes());
        self.store(out + 8, 8, used + PUBLIC_LEN);
        vec![PUBLIC_LEN, 0, 0, 0]
    }

    fn hse1_open(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let (s, fields, headers) = (a[0], a[1], a[2]);
        if !self.hse1_permits(s) {
            return Ok(refusal(KeyFailure::Denied));
        }
        let ceiling = SecretPolicy::parse("store_restore").unwrap();
        let fields = self.carrier_bytes(fields).to_vec();
        let Some(fields) = Fields::parse(&fields, &ceiling, true) else {
            return Ok(refusal(KeyFailure::Invalid));
        };
        if fields.binding.header_len().is_err() {
            return Ok(refusal(KeyFailure::Invalid));
        }
        self.take_work(t, table::AEAD, &[self.load(headers + 8, 8)])?;
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, OPENING_CHARGE) {
            return Ok(vec![OPENING_CHARGE, 4, 0, available]);
        }
        let writer = fields.commitment.unwrap();
        let grant = OpenGrant {
            binding: fields.binding,
            epoch: fields.epoch,
            writer: &writer,
            requested_uses: &ceiling,
        };
        let headers = self.carrier_bytes(headers);
        let opened = self.hse1_opener(s).and_then(|opener| {
            task_stack::on_host(|| Opening::begin(&grant, &opener, headers))
                .map(|engine| (engine, fields.binding.stated_len(headers).unwrap()))
        });
        let (engine, len) = match opened {
            Ok(opened) => opened,
            Err(failure) => {
                self.refund(payer, OPENING_CHARGE);
                return Ok(refusal(failure));
            }
        };
        let world = &mut self.host.world;
        // A dropped Opening's word names nothing, so the next may take it.
        let last = world.openings.keys().next_back();
        let id = last.map_or(HSE1_BASE, |last| last + 1);
        let charge = (payer, OPENING_CHARGE);
        let opening = EvalOpening {
            engine,
            len,
            tampered: false,
            charge,
        };
        world.openings.insert(id, opening);
        Ok(vec![id, 0, 0, 0])
    }

    fn hse1_open_chunk(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let (id, index, proof, chunk) = (a[0], a[1], a[2], a[3]);
        let opening = &self.host.world.openings[&id];
        if opening.tampered {
            return Ok(refusal(KeyFailure::Tampered));
        }
        let whole = self.load(proof + 8, 8).is_multiple_of(48);
        let Some(len) = hse1::chunk_len(opening.len, index).filter(|_| whole) else {
            return Ok(refusal(KeyFailure::Invalid));
        };
        let (data, sealed) = (self.load(chunk, 8), self.load(chunk + 8, 8));
        if sealed != len as u64 + 16 {
            return Ok(refusal(KeyFailure::Denied));
        }
        self.take_work(t, table::AEAD, &[sealed])?;
        let digests: Vec<hse1::Digest> = self.carrier_bytes(proof).as_chunks::<48>().0.to_vec();
        let mut bytes = Zeroizing::new(self.carrier_bytes(chunk).to_vec());
        let opening = self.host.world.openings.get_mut(&id).unwrap();
        let opened =
            task_stack::on_host(|| opening.engine.chunk_in_place(index, &digests, &mut bytes));
        match opened {
            Ok(opened) => {
                self.put(data, &bytes[..opened]);
                self.store(chunk + 8, 8, opened as u64);
                Ok(vec![opened as u64, 0, 0, 0])
            }
            Err(failure) => {
                opening.tampered |= failure == KeyFailure::Tampered;
                Ok(refusal(failure))
            }
        }
    }
}
