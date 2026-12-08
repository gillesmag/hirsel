#[path = "secret_mlkem.rs"]
mod mlkem;
#[path = "secret_ticket.rs"]
mod ticket;
use super::*;
use hirsel_core_ids::work_steps::table;

impl Machine<'_> {
    /// `stdin.read_secret`: the policy, then seal's charge at 1024 bytes, both
    /// before the provider. The model's stdin is never a terminal, so a call
    /// past them refunds the charge and is `NotTerminal` (error 1). A policy
    /// refusal is error 9 with code 1 (Invalid) or 2 (Capacity). A redact
    /// class below the 1024-byte line limit is Invalid.
    pub(super) fn stdin_secret(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let Some(policy) = std::str::from_utf8(self.carrier_bytes(a[1]))
            .ok()
            .and_then(SecretPolicy::parse)
            .filter(|policy| policy.fits(1024))
        else {
            return Ok(vec![0, 9, 1, 0]);
        };
        let size = SecretGrant::logical_size(policy.pattern_bytes(), 1024);
        let charge = size.unwrap_or(u64::MAX);
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit_charge(&payer, charge, size.is_none()) {
            return Ok(vec![charge, 9, 2, available]);
        }
        self.refund(payer, charge);
        self.check_cancel(t)?;
        Ok(vec![0, 1, 0, 0])
    }

    pub(super) fn secret_policy(&mut self, t: &Task, op: HostOp, a: &[u64]) -> Vec<u64> {
        let Some(policy) = std::str::from_utf8(self.carrier_bytes(a[1]))
            .ok()
            .and_then(SecretPolicy::parse)
        else {
            return vec![0, 1, 0, 0];
        };
        let (policy, len) = if op == HostOp::SecretSeal {
            let len = self.load(a[0] + 8, 8);
            // The sealer knows the length, so an over-class seal is refused here.
            if policy.uses().permits(SecretUse::TLS_TICKET) || !policy.fits(len) {
                return vec![0, 1, 0, 0];
            }
            (policy, len)
        } else {
            let Some(parent) = self.secret(a[0]) else {
                return vec![0, 1, 0, 0];
            };
            let Some(intersection) = parent.policy.intersect(&policy) else {
                return vec![0, 1, 0, 0];
            };
            (intersection, 0)
        };
        let size = SecretGrant::logical_size(policy.pattern_bytes(), len);
        let charge = size.unwrap_or(u64::MAX);
        let payer = t.limits.last().unwrap();
        if let Err(available) = self.admit_charge(payer, charge, size.is_none()) {
            return vec![charge, 2, 0, available];
        }
        let (bytes, seal, opaque, import) = if op == HostOp::SecretSeal {
            let data = self.load(a[0], 8);
            let bytes = Zeroizing::new(self.carrier_bytes(a[0]).to_vec());
            if !bytes.is_empty() && self.load(a[0] + 16, 8) != 0 {
                let (block, offset) = split(data);
                use zeroize::Zeroize;
                self.mem[block].bytes[offset..offset + bytes.len()].zeroize();
            }
            let key = self.store_sealed(policy, bytes, payer.clone(), charge, false);
            return vec![key, 0, 0, 0];
        } else {
            let parent = self.secret(a[0]).unwrap();
            (
                parent.bytes.clone(),
                parent.seal.clone(),
                parent.opaque,
                parent.import.clone(),
            )
        };
        let payer = payer.clone();
        let key = self.designate(
            EvalSecret {
                opaque,
                policy,
                bytes,
                seal,
                import,
            },
            (payer, charge),
        );
        vec![key, 0, 0, 0]
    }

    pub(super) fn secret(&self, key: u64) -> Option<&EvalSecret> {
        let slot = self.host.world.secrets.get(key as usize)?.as_ref()?;
        Some(&slot.secret)
    }

    /// A new designation with one holder (native `Secrets::push`).
    pub(super) fn designate(&mut self, secret: EvalSecret, charge: (Limit, u64)) -> u64 {
        self.host.world.secrets.push(Some(EvalSlot {
            secret,
            holders: 1,
            charge,
        }));
        self.host.world.secrets.len() as u64 - 1
    }

    pub(super) fn store_sealed(
        &mut self,
        policy: SecretPolicy,
        bytes: Zeroizing<Vec<u8>>,
        payer: Limit,
        charge: u64,
        opaque: bool,
    ) -> u64 {
        let seal = Arc::new(());
        self.host
            .world
            .seals
            .push((Arc::downgrade(&seal), payer.clone(), charge));
        // An import secret's bytes live in its spent mark, which the import zeroes.
        let (bytes, import) = if policy.import().is_some() {
            let import = hirsel_core_net::ImportSpend::new(&policy, Some(bytes));
            (Zeroizing::new(Vec::new()), import.map(Arc::new))
        } else {
            (bytes, None)
        };
        self.designate(
            EvalSecret {
                opaque,
                import,
                policy,
                bytes: Arc::new(SecretBytes::new(bytes)),
                seal,
            },
            (payer, 0),
        )
    }

    /// `secret.sign_key`: RS256 and an off-policy `uses` are Invalid.
    pub(super) fn secret_sign_key(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::{
            key_wrap::{KeyFailure, SignAlg},
            sign_key,
        };
        let alg = SignAlg::from_case(a[0]).expect("a SignAlg case");
        let (Some(document_len), Some(public_len)) =
            (sign_key::document_len(alg), sign_key::public_len(alg))
        else {
            return Ok(vec![0, 2, 0, 0]);
        };
        let Some(policy) = SecretPolicy::sign_generation(alg, self.carrier_bytes(a[2])) else {
            return Ok(vec![0, 2, 0, 0]);
        };
        let (_, data, len, cap) = self.carrier(a[3]);
        let spare = cap - len;
        if spare < public_len as u64 {
            return Ok(vec![public_len as u64, 4, 0, spare]);
        }
        self.take_work(t, alg.work(), &[0])?;
        let charge = SecretGrant::logical_size(0, document_len as u64).unwrap();
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, charge) {
            return Ok(vec![charge, 4, 0, available]);
        }
        let cell = self.cell(a[1]);
        let generated = if let Some(cell) = cell {
            let VirtualCell::Random(stream) = &mut self.host.world.cells[cell] else {
                unreachable!("a Random cell");
            };
            match task_stack::on_host(|| {
                sign_key::generate_virtual(alg, |draw| stream.fill(draw).then_some(()).ok_or(()))
            }) {
                Ok(generated) => generated,
                Err(()) => {
                    self.refund(payer, charge);
                    return Err(Stop::Cause("Bounds"));
                }
            }
        } else {
            match task_stack::on_host(|| sign_key::generate_host(alg)) {
                Ok(generated) => generated,
                Err(KeyFailure::Provider(reason)) => {
                    std::panic::resume_unwind(Box::new(RunStop(reason)))
                }
                Err(_) => unreachable!("ring generation only fails at the provider"),
            }
        };
        let key = self.store_sealed(policy, generated.document, payer, charge, cell.is_none());
        self.put(data + len, &generated.public);
        self.store(a[3] + 8, 8, len + public_len as u64);
        Ok(vec![key, 0, 0, 0])
    }

    /// `secret.sign_key_from_seed`: Invalid for an algorithm without a seed
    /// form or an off-policy `uses`, Denied without `seed(<alg>)`, Capacity
    /// for a short `public` or a refused charge, then Invalid for a seed that
    /// is not 32 bytes. The key inherits the seed's opacity.
    pub(super) fn secret_sign_key_from_seed(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::{key_wrap::SignAlg, sign_key};
        let alg = SignAlg::from_case(a[0]).expect("a SignAlg case");
        let (Some(seed_use), Some(document_len), Some(public_len)) = (
            alg.seed_use(),
            sign_key::document_len(alg),
            sign_key::public_len(alg),
        ) else {
            return Ok(vec![0, 2, 0, 0]);
        };
        let Some(policy) = SecretPolicy::sign_generation(alg, self.carrier_bytes(a[2])) else {
            return Ok(vec![0, 2, 0, 0]);
        };
        let seed = self.secret(a[1]).unwrap().clone();
        if !seed.policy.uses().permits(seed_use) {
            return Ok(vec![0, 1, 0, 0]);
        }
        let (_, data, len, cap) = self.carrier(a[3]);
        let spare = cap - len;
        if spare < public_len as u64 {
            return Ok(vec![public_len as u64, 4, 0, spare]);
        }
        self.take_work(t, alg.work(), &[0])?;
        let charge = SecretGrant::logical_size(0, document_len as u64).unwrap();
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.admit(&payer, charge) {
            return Ok(vec![charge, 4, 0, available]);
        }
        let Ok(generated) = task_stack::on_host(|| sign_key::from_seed(alg, &seed.bytes)) else {
            self.refund(payer, charge);
            return Ok(vec![0, 2, 0, 0]);
        };
        let key = self.store_sealed(policy, generated.document, payer, charge, seed.opaque);
        self.put(data + len, &generated.public);
        self.store(a[3] + 8, 8, len + public_len as u64);
        Ok(vec![key, 0, 0, 0])
    }

    /// `secret.public_key`: Denied without `sign(<alg>)`, Invalid for bytes
    /// that are not an `alg` key, Capacity for a short `out`.
    pub(super) fn secret_public_key(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::{key_wrap::SignAlg, sign_key};
        let alg = SignAlg::from_case(a[1]).expect("a SignAlg case");
        let key = self.secret(a[0]).unwrap().clone();
        if !key.policy.uses().permits(alg.needed()) {
            return Ok(vec![0, 1, 0, 0]);
        }
        // RS256 reads the modulus and exponent and takes only the call step.
        if alg != SignAlg::Rs256 {
            self.take_work(t, alg.work(), &[0])?;
        }
        let Ok(public) = task_stack::on_host(|| sign_key::public_key(alg, &key.bytes)) else {
            return Ok(vec![0, 2, 0, 0]);
        };
        let (_, data, len, cap) = self.carrier(a[2]);
        let spare = cap - len;
        if (public.len() as u64) > spare {
            return Ok(vec![public.len() as u64, 4, 0, spare]);
        }
        self.put(data + len, &public);
        self.store(a[2] + 8, 8, len + public.len() as u64);
        Ok(vec![public.len() as u64, 0, 0, 0])
    }

    /// `secret.wrap`, `unwrap` and `sign` (native `secret.rs` key
    /// operations): error tag 1 Denied, 2 Invalid, 3 Tampered, 4 Capacity.
    /// Host-generated signing keys are opaque even to the evaluator.
    pub(super) fn secret_key(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::key_wrap::{self, KeyFailure, SignAlg, SigningRandom};
        let fail = |f: KeyFailure| {
            let tag = match f {
                KeyFailure::Denied => 1,
                KeyFailure::Invalid => 2,
                KeyFailure::Tampered => 3,
                KeyFailure::Provider(reason) => {
                    std::panic::resume_unwind(Box::new(RunStop(reason)))
                }
            };
            vec![0, tag, 0, 0]
        };
        let key = self.secret(a[0]).unwrap().clone();
        let needed = match op {
            HostOp::SecretSign => SignAlg::from_case(a[1]).expect("a SignAlg case").needed(),
            HostOp::SecretSignTlsServerVerify => SecretUse::TLS_SERVE,
            _ => SecretUse::WRAP,
        };
        if !key.policy.uses().permits(needed) {
            return Ok(fail(KeyFailure::Denied));
        }
        let (produced, out) = match op {
            HostOp::SecretWrap => {
                let s = self.secret(a[1]).unwrap();
                // The evaluator has no entry-granted fleet KEK.
                if s.policy.uses().permits(SecretUse::TLS_TICKET)
                    || s.policy.import().is_some()
                    || (s.opaque && !key.opaque)
                {
                    return Ok(fail(KeyFailure::Denied));
                }
                let len = s.bytes.len() as u64;
                self.take_work(t, table::AEAD, &[len])?;
                let s = self.secret(a[1]).unwrap();
                let blob = key_wrap::wrap_with_salt(
                    &key.bytes,
                    &s.policy.text(),
                    &s.bytes,
                    s.opaque,
                    key_wrap::salt(),
                );
                (blob, a[2])
            }
            HostOp::SecretSign => {
                let alg = SignAlg::from_case(a[1]).unwrap();
                let source = if self.cell(a[2]).is_some() {
                    SigningRandom::Virtual
                } else {
                    SigningRandom::Host
                };
                if matches!(alg, SignAlg::P256 | SignAlg::MlDsa65)
                    && source == SigningRandom::Virtual
                    && key.opaque
                {
                    return Ok(fail(KeyFailure::Denied));
                }
                self.take_work(t, alg.work(), &[self.load(a[3] + 8, 8)])?;
                // ML-DSA-65's `rnd` is one 32-byte draw of a virtual Random (TLS-8).
                let mut drawn = None;
                if let (true, Some(cell)) = (alg.hedged(), self.cell(a[2])) {
                    let VirtualCell::Random(stream) = &mut self.host.world.cells[cell] else {
                        unreachable!("a Random cell");
                    };
                    let mut rnd = [0; 32];
                    if !stream.fill(&mut rnd) {
                        return Err(Stop::Cause("Bounds"));
                    }
                    drawn = Some(rnd);
                }
                let msg = self.carrier_bytes(a[3]);
                (
                    task_stack::on_host(|| key_wrap::sign(alg, &key.bytes, msg, source, drawn)),
                    a[4],
                )
            }
            HostOp::SecretSignTlsServerVerify => {
                let alg = SignAlg::from_case(a[1]).unwrap();
                let source = if self.cell(a[2]).is_some() {
                    SigningRandom::Virtual
                } else {
                    SigningRandom::Host
                };
                if alg == SignAlg::P256 && source == SigningRandom::Virtual && key.opaque {
                    return Ok(fail(KeyFailure::Denied));
                }
                let hash_len = self.load(a[3] + 8, 8);
                if !matches!(alg, SignAlg::Ed25519 | SignAlg::P256) || !matches!(hash_len, 32 | 48)
                {
                    return Ok(fail(KeyFailure::Invalid));
                }
                let content_len = key_wrap::TLS_SERVER_VERIFY_PREFIX.len() as u64 + hash_len;
                self.take_work(t, alg.work(), &[content_len])?;
                let content = self.carrier_bytes(a[3]);
                (
                    task_stack::on_host(|| {
                        key_wrap::sign_tls_server_verify(alg, &key.bytes, content, source)
                    }),
                    a[4],
                )
            }
            _ => {
                let Some(requested) = std::str::from_utf8(self.carrier_bytes(a[2]))
                    .ok()
                    .and_then(SecretPolicy::parse)
                    .filter(|policy| policy.import().is_none())
                else {
                    return Ok(fail(KeyFailure::Invalid));
                };
                if requested.uses().permits(SecretUse::TLS_TICKET) {
                    return Ok(fail(KeyFailure::Denied));
                }
                self.take_work(t, table::AEAD, &[self.load(a[1] + 8, 8)])?;
                let blob = self.carrier_bytes(a[1]).to_vec();
                let payload = key_wrap::wrapped_payload(&blob);
                let len = payload.as_ref().map_or(0, |p| p.len as u64);
                if requested.exact_len().is_some_and(|exact| exact != len) {
                    return Ok(fail(KeyFailure::Invalid));
                }
                let size = SecretGrant::logical_size(requested.pattern_bytes(), len);
                let charge = size.unwrap_or(u64::MAX);
                let payer = t.limits.last().unwrap().clone();
                if let Err(available) = self.admit_charge(&payer, charge, size.is_none()) {
                    return Ok(vec![charge, 4, 0, available]);
                }
                let mut plain = Zeroizing::new(Vec::new());
                if let Err(f) = key_wrap::unwrap_into(&key.bytes, &blob, &mut plain)
                    .and_then(|bound| key_wrap::within(&requested, bound))
                {
                    self.refund(payer, charge);
                    return Ok(fail(f));
                }
                let opaque = payload
                    .expect("authenticated wrap header")
                    .opaque_under(key.opaque);
                let key = self.store_sealed(requested, plain, payer, charge, opaque);
                return Ok(vec![key, 0, 0, 0]);
            }
        };
        let bytes = match produced {
            Ok(bytes) => bytes,
            Err(f) => return Ok(fail(f)),
        };
        let (_, data, len, cap) = self.carrier(out);
        let spare = cap.saturating_sub(len);
        let n = bytes.len() as u64;
        if n > spare {
            return Ok(vec![n, 4, 0, spare]);
        }
        self.put(data + len, &bytes);
        self.store(out + 8, 8, len + n);
        Ok(vec![n, 0, 0, 0])
    }

    pub(super) fn secret_aead(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_net::key_wrap::KeyFailure;
        use hirsel_core_net::secret_aead::{
            self, AeadAlg, AeadInput, AeadMode, AeadNonce, AeadRefusal,
        };

        // Operands: key, alg, the nonce as kind, carrier, secret and seq, aad, input, out.
        let key = self.secret(a[0]).unwrap().clone();
        let sealed = (a[2] != 0).then(|| self.secret(a[4]).unwrap().clone());
        let alg = AeadAlg::from_case(a[1]).expect("an AeadAlg case");
        let mode = if op == HostOp::SecretAeadSeal {
            AeadMode::Seal
        } else {
            AeadMode::Open
        };
        let out = a[8];
        let len = self.load(out + 8, 8);
        let spare = self.load(out + 16, 8) - len;
        // A sealed nonce's carrier is a placeholder, never read.
        let facts = match &sealed {
            None => AeadNonce::Public(self.carrier_bytes(a[3])),
            Some(s) => AeadNonce::Sealed((&s.policy, s.opaque), a[5]),
        };
        let size = match secret_aead::output_len(
            key.policy.uses(),
            key.opaque,
            alg,
            mode,
            facts,
            self.load(a[7] + 8, 8) as usize,
            spare as usize,
        ) {
            Ok(size) => size,
            Err(AeadRefusal::Denied) => return Ok(vec![0, 1, 0, 0]),
            Err(AeadRefusal::Invalid) => return Ok(vec![0, 2, 0, 0]),
            Err(AeadRefusal::Capacity {
                requested,
                available,
            }) => {
                return Ok(vec![requested as u64, 4, 0, available as u64]);
            }
        };
        let units = [self.load(a[6] + 8, 8), self.load(a[7] + 8, 8)];
        self.take_work(t, table::AEAD, &units)?;
        let apply = |machine: &Self, spare| {
            let input = AeadInput {
                alg,
                mode,
                nonce: match &sealed {
                    None => AeadNonce::Public(machine.carrier_bytes(a[3])),
                    Some(s) => AeadNonce::Sealed(&s.bytes[..], a[5]),
                },
                aad: machine.carrier_bytes(a[6]),
                bytes: machine.carrier_bytes(a[7]),
            };
            input.apply(&key.bytes, spare)
        };
        let result = if size == 0 {
            apply(self, &mut [])
        } else {
            let (block, offset) = self.check_write(self.load(out, 8) + len, size);
            // Lend the destination's allocation to the sink while reading the
            // other carriers. The exclusive destination cannot alias any input.
            let mut bytes = std::mem::take(&mut self.mem[block].bytes);
            let spare = &mut bytes[offset..offset + size];
            // SAFETY: MaybeUninit<u8> has the layout of u8. The sink only writes
            // initialized bytes, and the allocation remains exclusively borrowed.
            let spare = unsafe { std::slice::from_raw_parts_mut(spare.as_mut_ptr().cast(), size) };
            let result = apply(self, spare);
            self.mem[block].bytes = bytes;
            result
        };
        match result {
            Ok(()) => {
                self.store(out + 8, 8, len + size as u64);
                Ok(vec![size as u64, 0, 0, 0])
            }
            Err(KeyFailure::Invalid) => Ok(vec![0, 2, 0, 0]),
            Err(KeyFailure::Tampered) => Ok(vec![0, 3, 0, 0]),
            Err(KeyFailure::Denied | KeyFailure::Provider(_)) => unreachable!(),
        }
    }

    pub(super) fn secret_mac(&mut self, t: &mut Task, op: HostOp, a: &[u64]) -> X<Vec<u64>> {
        let secret = self.secret(a[0]).unwrap();
        let signing = op.secret_mac_signs();
        let needed = if signing {
            SecretUse::MAC
        } else {
            SecretUse::VERIFY
        };
        if !secret.policy.uses().permits(needed) {
            return Ok(vec![0, 1, 0, 0]);
        }
        use hirsel_core_net::HmacAlgorithm;
        let alg = match op {
            HostOp::SecretHmacSha1 | HostOp::SecretVerifyHmacSha1 => HmacAlgorithm::Sha1,
            HostOp::SecretHmac | HostOp::SecretVerifyHmac => HmacAlgorithm::Sha256,
            HostOp::SecretHmacSha384 | HostOp::SecretVerifyHmacSha384 => HmacAlgorithm::Sha384,
            HostOp::SecretHmacSha512 | HostOp::SecretVerifyHmacSha512 => HmacAlgorithm::Sha512,
            HostOp::SecretJwsHmacSign | HostOp::SecretJwsHmacVerify => {
                HmacAlgorithm::from_jws_case(a[3]).ok_or(Stop::Cause("Bounds"))?
            }
            _ => unreachable!(),
        };
        self.take_work(t, alg.work(), &[self.load(a[1] + 8, 8)])?;
        let secret = self.secret(a[0]).unwrap();
        let data = self.carrier_bytes(a[1]);
        let jws = matches!(op, HostOp::SecretJwsHmacSign | HostOp::SecretJwsHmacVerify);
        if jws && secret.bytes.len() < alg.tag_len() {
            return Ok(vec![0, 2, 0, 0]);
        }
        if signing {
            let tag = alg.sign(&secret.bytes, data);
            let bytes = tag.as_ref();
            let len = if jws { 64 } else { bytes.len() };
            for (i, byte) in bytes
                .iter()
                .copied()
                .chain(std::iter::repeat(0))
                .take(len)
                .enumerate()
            {
                self.store(a[2] + i as u64, 1, u64::from(byte));
            }
            Ok(vec![0, 0, 0, 0])
        } else {
            let verdict = alg.verify(&secret.bytes, data, self.carrier_bytes(a[2]));
            Ok(vec![u64::from(verdict), 0, 0, 0])
        }
    }

    pub(super) fn secret_share(&mut self, key: u64) -> u64 {
        self.host.world.secrets[key as usize]
            .as_mut()
            .unwrap()
            .holders += 1;
        key
    }

    /// Release one holder; the last refunds the designation's charge, and the
    /// last designation of sealed bytes refunds the seal (TLS-5).
    pub(super) fn secret_drop(&mut self, key: u64) {
        let slot = self.host.world.secrets[key as usize].as_mut().unwrap();
        slot.holders -= 1;
        if slot.holders != 0 {
            return;
        }
        let slot = self.host.world.secrets[key as usize].take().unwrap();
        let (l, n) = slot.charge;
        self.refund(l, n);
        drop(slot.secret);
        let (released, held): (Vec<_>, Vec<_>) = std::mem::take(&mut self.host.world.seals)
            .into_iter()
            .partition(|(token, ..)| token.strong_count() == 0);
        self.host.world.seals = held;
        for (_, l, n) in released {
            self.refund(l, n);
        }
    }

    pub(super) fn send_secret(&mut self, t: &Task, a: &[u64]) -> X<Vec<u64>> {
        let key = a[0];
        let words = |this: &Self, carrier: u64| -> Vec<u64> {
            let (data, len) = (this.load(carrier, 8), this.load(carrier + 8, 8));
            (0..len).map(|i| this.load(data + 8 * i, 8)).collect()
        };
        let wire = self.carrier_bytes(a[1]).to_vec();
        let (handles, marks) = (words(self, a[2]), words(self, a[3]));
        // A fault of the program, as an out-of-bounds index (TLS-5).
        if !hirsel_core_net::marks::well_formed(&marks, wire.len(), handles.len()) {
            return Err(Stop::Cause("Bounds"));
        }
        // A server half has no verified name (TLS-9), with or without a secret.
        let Some((Some(name), spent, _)) = self.host.world.tls_writes.get(&(key & !3)) else {
            return Ok(vec![0, 1, 0, 0]);
        };
        if *spent {
            return Ok(vec![0, 5, 0, 0]);
        }
        // Every secret is checked before any byte is sent; every evaluator
        // Secret is sealed, with no entry grants (TLS-5).
        let mut narrowed = Vec::with_capacity(handles.len());
        for &handle in &handles {
            let Some(secret) = self.secret(handle) else {
                return Ok(vec![0, 1, 0, 0]);
            };
            if !secret
                .policy
                .send()
                .iter()
                .any(|pattern| pattern.covers(name))
            {
                return Ok(vec![0, 1, 0, 0]);
            }
            narrowed.push(EvalSecret {
                opaque: secret.opaque,
                policy: SecretPolicy::exactly(name),
                bytes: secret.bytes.clone(),
                seal: secret.seal.clone(),
                import: secret.import.clone(),
            });
        }
        if let Some((c, id, live)) = self.port_socket(key, 3) {
            // Its server receives the Secrets, never their bytes (NOTES 6).
            if key & 3 != 2 {
                return Ok(vec![0, 1, 0, 0]);
            }
            let mut w = [0; 9];
            w[..5].copy_from_slice(&[
                7,
                id,
                wire.len() as u64,
                handles.len() as u64,
                marks.len() as u64,
            ]);
            let marks = marks.iter().flat_map(|word| word.to_le_bytes()).collect();
            let fields = vec![vec![], wire, marks];
            self.check_cancel(t)?;
            let deadline = self.until(a, 4);
            let mut secret = Some(narrowed);
            let row = self.port_call_with(t, c, w, fields, None, live, &mut secret, deadline);
            if secret.is_none() && !matches!(&row, Ok(row) if row[1] == 0) {
                self.host.world.tls_writes.get_mut(&(key & !3)).unwrap().1 = true;
            }
            return row;
        }
        Ok(vec![0, 1, 0, 0])
    }
}
