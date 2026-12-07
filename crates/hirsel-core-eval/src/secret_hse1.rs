//! `hse1` (docs/spec/core-crypto.md "HSE1 sealed objects"), as native `secret/hse1.rs`.
use super::*;
use hirsel_core_ids::work_steps::table;
use hirsel_core_net::{
    hse1::{self, Fields, OpenGrant, Opener, Opening, SealGrant, Sealer},
    key_wrap::KeyFailure,
};

/// An `Opening` or `Sealer` takes the range above the Redactors'.
pub(super) const HSE1_BASE: u64 = secret_redact::REDACTOR_BASE | 1 << 58;
/// An `Opening`'s charge: its private chunk of 65,536 bytes and its state.
const OPENING_CHARGE: u64 = 66_048;
/// A `Sealer`'s charge: its payload cipher and chunk state.
const SEALER_CHARGE: u64 = 512;
const PUBLIC_LEN: u64 = 1568;

enum EvalKind {
    Opening {
        engine: Opening,
        /// The plaintext length its headers state.
        len: u64,
        /// A tag refusal ends the opening: every later chunk is `Tampered`.
        tampered: bool,
    },
    Sealer {
        engine: Sealer,
        /// The object's whole plaintext length.
        len: u64,
        /// The next chunk index to seal.
        next: u64,
    },
}

pub(super) struct EvalHse1 {
    kind: EvalKind,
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
            HostOp::Hse1Seal => self.hse1_seal(t, a),
            HostOp::Hse1SealChunk => self.hse1_seal_chunk(t, a),
            _ => unreachable!(),
        }
    }

    fn insert_hse1(&mut self, state: EvalHse1) -> u64 {
        let world = &mut self.host.world;
        // A dropped handle's word names nothing, so the next may take it.
        let last = world.hse1.keys().next_back();
        let id = last.map_or(HSE1_BASE, |last| last + 1);
        world.hse1.insert(id, state);
        id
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
        let id = self.insert_hse1(EvalHse1 {
            kind: EvalKind::Opening {
                engine,
                len,
                tampered: false,
            },
            charge: (payer, OPENING_CHARGE),
        });
        Ok(vec![id, 0, 0, 0])
    }

    fn hse1_open_chunk(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let (id, index, proof, chunk) = (a[0], a[1], a[2], a[3]);
        let EvalKind::Opening { len, tampered, .. } = self.host.world.hse1[&id].kind else {
            unreachable!("an Opening handle");
        };
        if tampered {
            return Ok(refusal(KeyFailure::Tampered));
        }
        let proof_len = self.load(proof + 8, 8);
        let whole = proof_len.is_multiple_of(48);
        let Some(len) = hse1::chunk_len(len, index).filter(|_| whole) else {
            return Ok(refusal(KeyFailure::Invalid));
        };
        let (data, sealed) = (self.load(chunk, 8), self.load(chunk + 8, 8));
        if sealed != len as u64 + 16 || proof_len > 10 * 48 {
            return Ok(refusal(KeyFailure::Denied));
        }
        self.take_work(t, table::AEAD, &[sealed])?;
        let mut digests = [[0u8; 48]; 10];
        let depth = {
            let raw = self.carrier_bytes(proof).as_chunks::<48>().0;
            digests[..raw.len()].copy_from_slice(raw);
            raw.len()
        };
        let mut bytes = Zeroizing::new(self.carrier_bytes(chunk).to_vec());
        let EvalKind::Opening {
            engine, tampered, ..
        } = &mut self.host.world.hse1.get_mut(&id).unwrap().kind
        else {
            unreachable!("an Opening handle");
        };
        let opened =
            task_stack::on_host(|| engine.chunk_in_place(index, &digests[..depth], &mut bytes));
        match opened {
            Ok(opened) => {
                self.put(data, &bytes[..opened]);
                self.store(chunk + 8, 8, opened as u64);
                Ok(vec![opened as u64, 0, 0, 0])
            }
            Err(failure) => {
                *tampered |= failure == KeyFailure::Tampered;
                Ok(refusal(failure))
            }
        }
    }

    fn hse1_seal(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let (fields_arg, publics_arg, len, random_arg, headers_arg) =
            (a[0], a[1], a[2], a[3], a[4]);
        let ceiling = SecretPolicy::parse("store_restore").unwrap();
        let fields = self.carrier_bytes(fields_arg).to_vec();
        let Some(parsed) = Fields::parse(&fields, &ceiling, false) else {
            return Ok(refusal(KeyFailure::Invalid));
        };
        if hse1::chunk_len(len, 0).is_none() {
            return Ok(refusal(KeyFailure::Invalid));
        }
        let publics = self.carrier_bytes(publics_arg).to_vec();
        let (recipients, ids) = match hse1::parse_recipients(&publics) {
            Ok(parsed) => parsed,
            Err(failure) => return Ok(refusal(failure)),
        };
        let headers_len = match parsed.binding.headers_len(recipients.len()) {
            Ok(n) => n,
            Err(failure) => return Ok(refusal(failure)),
        };
        let (data, used, cap) = (
            self.load(headers_arg, 8),
            self.load(headers_arg + 8, 8),
            self.load(headers_arg + 16, 8),
        );
        let spare = cap - used;
        if spare < headers_len as u64 {
            return Ok(vec![headers_len as u64, 4, 0, spare]);
        }
        self.take_work(t, table::AEAD, &[headers_len as u64])?;
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, SEALER_CHARGE) {
            return Ok(vec![SEALER_CHARGE, 4, 0, available]);
        }
        let mut draws = Zeroizing::new(vec![0u8; 64 + 32 * recipients.len()]);
        if let Some(cell) = self.cell(random_arg) {
            let VirtualCell::Random(stream) = &mut self.host.world.cells[cell] else {
                unreachable!("a Random cell");
            };
            if !stream.fill(&mut draws) {
                self.refund(payer, SEALER_CHARGE);
                return Err(Stop::Cause("Bounds"));
            }
        } else if let Err(failure) = hse1::fill_host_random(&mut draws) {
            self.refund(payer, SEALER_CHARGE);
            return Ok(refusal(failure));
        }
        let grant = SealGrant {
            binding: parsed.binding,
            epoch: parsed.epoch,
            recipients: &ids,
        };
        let mut encoded = Vec::with_capacity(headers_len);
        let engine = match task_stack::on_host(|| {
            hse1::seal_from_draws(&grant, &recipients, len, &draws, &mut encoded)
        }) {
            Ok(engine) => engine,
            Err(failure) => {
                self.refund(payer, SEALER_CHARGE);
                return Ok(refusal(failure));
            }
        };
        self.put(data + used, &encoded);
        self.store(headers_arg + 8, 8, used + encoded.len() as u64);
        let id = self.insert_hse1(EvalHse1 {
            kind: EvalKind::Sealer {
                engine,
                len,
                next: 0,
            },
            charge: (payer, SEALER_CHARGE),
        });
        Ok(vec![id, 0, 0, 0])
    }

    fn hse1_seal_chunk(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let (id, chunk) = (a[0], a[1]);
        let EvalKind::Sealer { len, next, .. } = self.host.world.hse1[&id].kind else {
            unreachable!("a Sealer handle");
        };
        let Some(expected) = hse1::chunk_len(len, next) else {
            return Ok(refusal(KeyFailure::Invalid));
        };
        let (data, used, cap) = (
            self.load(chunk, 8),
            self.load(chunk + 8, 8),
            self.load(chunk + 16, 8),
        );
        if used != expected as u64 {
            return Ok(refusal(KeyFailure::Invalid));
        }
        let spare = cap - used;
        if spare < 16 {
            return Ok(vec![16, 4, 0, spare]);
        }
        self.take_work(t, table::AEAD, &[used])?;
        let mut bytes = Zeroizing::new(self.carrier_bytes(chunk).to_vec());
        let mut tag = [0u8; 16];
        let EvalKind::Sealer { engine, next, .. } =
            &mut self.host.world.hse1.get_mut(&id).unwrap().kind
        else {
            unreachable!("a Sealer handle");
        };
        match task_stack::on_host(|| engine.chunk(&mut bytes, &mut tag)) {
            Ok(()) => {
                *next += 1;
                let sealed = used + 16;
                if !bytes.is_empty() {
                    self.put(data, &bytes);
                }
                self.put(data + used, &tag);
                self.store(chunk + 8, 8, sealed);
                Ok(vec![sealed, 0, 0, 0])
            }
            Err(failure) => Ok(refusal(failure)),
        }
    }
}
