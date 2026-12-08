use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    // ---- engine operations (CONC-3..6)
    pub(super) fn rt(&mut self, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        let cur = t.limits.last().unwrap();
        Ok(match op {
            RtOp::DataDecode { .. } => return self.data_decode(t, a),
            RtOp::WorkSteps => self.work_steps(t, a)?,
            RtOp::StepPaid => self.take_steps(t, a[0]).map(|()| vec![])?,
            RtOp::StepRoom => vec![u64::from(self.step_room(t, a[0]))],
            RtOp::StepEnter => vec![
                u64::from(self.step_enter(t, a[0])?),
                self.site_word(self.site(t)),
            ],
            RtOp::StepEnterClamped => vec![self.step_enter_clamped(t, a[0])?],
            RtOp::StepLeave => {
                self.step_leave(t);
                vec![]
            }
            RtOp::StepCatch => {
                let (caught, site) = self.step_catch(t);
                vec![u64::from(caught), site]
            }
            RtOp::CauseNext => vec![self.load(a[0] + CELL_NEXT, 8)],
            RtOp::CauseValue => vec![a[0]],
            // Isolation (crate docs): a reservation on entry, set aside with the
            // active chain; refunded when the body returns; on a caught failure the
            // chain becomes a `Causes`, and the reserved cell takes the place of the
            // obligation cell the failure used, or is refunded when it used none.
            RtOp::IsolateEnter => {
                assert!(
                    t.obligations.last().is_some_and(Option::is_some),
                    "isolate entered with its obligation's cell used"
                );
                if let Err(room) = self.guest_admission(cur, charge::CAUSE_CELL, false)? {
                    return Ok(vec![0, room]);
                }
                let r = Reservation {
                    limit: cur.clone(),
                    stack_released: t.stack_released,
                    chain: std::mem::take(&mut t.chain),
                    cells: std::mem::take(&mut t.cells),
                };
                t.reserved.push(r);
                vec![1, 0]
            }
            RtOp::IsolateLeave => {
                let r = t.reserved.pop().expect("isolate_leave with no reservation");
                t.stack_released = r.stack_released;
                assert!(t.chain.is_empty(), "isolate_leave during a failure");
                self.refund(r.limit, charge::CAUSE_CELL);
                (t.chain, t.cells) = (r.chain, r.cells);
                vec![]
            }
            RtOp::IsolateCatch => {
                let r = t.reserved.pop().expect("isolate_catch with no reservation");
                t.stack_released = r.stack_released;
                assert!(!t.chain.is_empty(), "isolate_catch with no failure");
                if t.chain.first().is_some_and(|cause| {
                    cause.kind == "Cancelled"
                        || (cause.kind == "OutOfTime"
                            && t.step_bounds
                                .iter()
                                .any(|bound| cause.message[1] == bound.id))
                }) {
                    // FAIL-16: not caught; the failure goes on past the isolate.
                    self.refund(r.limit, charge::CAUSE_CELL);
                    let (chain, cells) =
                        (std::mem::take(&mut t.chain), std::mem::take(&mut t.cells));
                    (t.chain, t.cells) = (r.chain, r.cells);
                    t.chain.extend(chain);
                    t.cells.extend(cells);
                    return Err(Stop::Chained);
                }
                let (chain, cells) = (std::mem::take(&mut t.chain), std::mem::take(&mut t.cells));
                (t.chain, t.cells) = (r.chain, r.cells);
                let head = self.deliver(chain, cells);
                let top = t.obligations.last_mut().expect("an obligation");
                if top.is_none() {
                    *top = Some(Cell {
                        limit: r.limit,
                        amount: charge::CAUSE_CELL,
                        resource: false,
                    });
                } else {
                    self.refund(r.limit, charge::CAUSE_CELL);
                }
                vec![head]
            }
            RtOp::DestId => {
                self.dests += 1;
                vec![self.dests]
            }
            RtOp::ByteGrant { current } => t.byte_grant(current).into(),
            RtOp::CompareBytes => {
                let range = |p: u64, n: u64| match n {
                    0 => Vec::new(),
                    n => self.get(p, n as usize).to_vec(),
                };
                work_tally::bytes(2 * a[1].min(a[3]));
                let order = range(a[0], a[1]).cmp(&range(a[2], a[3]));
                vec![order as i8 as u8 as u64]
            }
            RtOp::MapHashBytes
            | RtOp::MapHashWord
            | RtOp::MapHashStart
            | RtOp::MapPlaceWord
            | RtOp::MapPlaceBytes
            | RtOp::MapStrongBytes
            | RtOp::MapStrongWord
            | RtOp::MapStrongStart
            | RtOp::MapHashAddWord
            | RtOp::MapHashAddBytes
            | RtOp::MapHashFinish => self.map_op(op, a),
            RtOp::Xxh3Short => {
                let data = if a[1] == 0 {
                    &[]
                } else {
                    self.get(a[0], a[1] as usize)
                };
                vec![twox_hash::XxHash3_64::oneshot(data)]
            }
            RtOp::Xxh3Stripes => {
                let count = a[3] as usize;
                if count != 0 {
                    let mut acc = [0u64; 8];
                    for (lane, bytes) in acc.iter_mut().zip(self.get(a[0], 64).as_chunks::<8>().0) {
                        *lane = u64::from_le_bytes(*bytes);
                    }
                    let data = self.get(a[1], count * 64);
                    let secret = self.get(a[2], 64 + (count - 1) * 8);
                    for (i, stripe) in data.as_chunks::<64>().0.iter().enumerate() {
                        for (j, bytes) in stripe.as_chunks::<8>().0.iter().enumerate() {
                            let key_at = (i + j) * 8;
                            let key =
                                u64::from_le_bytes(secret[key_at..key_at + 8].try_into().unwrap());
                            let word = u64::from_le_bytes(*bytes);
                            let keyed = word ^ key;
                            acc[j ^ 1] = acc[j ^ 1].wrapping_add(word);
                            acc[j] = acc[j].wrapping_add((keyed & 0xffff_ffff) * (keyed >> 32));
                        }
                    }
                    let mut encoded = [0; 64];
                    for (word, bytes) in acc.into_iter().zip(encoded.as_chunks_mut::<8>().0) {
                        *bytes = word.to_le_bytes();
                    }
                    self.put(a[0], &encoded);
                }
                vec![]
            }
            RtOp::Sha1Blocks | RtOp::Sha1Compress => {
                let mut h = [0u32; 5];
                for (word, bytes) in h.iter_mut().zip(self.get(a[0], 20).as_chunks::<4>().0) {
                    *word = u32::from_le_bytes(*bytes);
                }
                let compress_only = op == RtOp::Sha1Compress;
                let bytes = if compress_only { a[2] * 64 } else { a[2] };
                let data = if bytes == 0 {
                    &[]
                } else {
                    self.get(a[1], bytes as usize)
                };
                if compress_only {
                    sha1::compress(&mut h, data.as_chunks::<64>().0);
                } else {
                    sha1::padded(&mut h, data);
                }
                let mut encoded = [0; 20];
                for (word, bytes) in h.into_iter().zip(encoded.as_chunks_mut::<4>().0) {
                    *bytes = word.to_le_bytes();
                }
                self.put(a[0], &encoded);
                vec![]
            }
            RtOp::ZeroBytes => {
                if a[2] != 0 {
                    self.put(a[1], &vec![0; a[2] as usize]);
                }
                vec![]
            }
            RtOp::GlueMark => vec![self.glue.len() as u64],
            RtOp::GluePush { frame } => {
                let size = self.fixed(TypeRef(frame.0)).size as usize;
                let hash = self.m.abi_closure(frame).hash.0;
                let bytes = if size == 0 {
                    Vec::new()
                } else {
                    self.get(a[0], size).to_vec()
                };
                self.glue.push(GlueEntry { hash, bytes });
                vec![]
            }
            RtOp::GluePop { frame } => {
                if self.glue.len() as u64 <= a[0] {
                    return Ok(vec![0]);
                }
                let entry = self.glue.pop().unwrap();
                let size = self.fixed(TypeRef(frame.0)).size as usize;
                let expected = self.m.abi_closure(frame).hash.0;
                if entry.bytes.len() != size || entry.hash != expected {
                    if H::PURE {
                        return Err(Stop::Run(PureStop::Code));
                    }
                    std::panic::resume_unwind(Box::new(RunStop("Code")));
                }
                if size != 0 {
                    self.put(a[1], &entry.bytes);
                }
                vec![1]
            }
            RtOp::GlueCut => {
                self.glue.truncate(a[0] as usize);
                vec![]
            }
            RtOp::Sha256Blocks => {
                let mut h = [0u32; 8];
                for (word, bytes) in h.iter_mut().zip(self.get(a[0], 32).as_chunks::<4>().0) {
                    *word = u32::from_le_bytes(*bytes);
                }
                let data = match a[2] {
                    0 => Vec::new(),
                    n => self.get(a[1], (n * 64) as usize).to_vec(),
                };
                sha256_blocks(&mut h, &data);
                self.put(
                    a[0],
                    &h.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>(),
                );
                vec![]
            }
            RtOp::Sha512Blocks => {
                if a[2] != 0 {
                    let mut h = [0u64; 8];
                    for (word, bytes) in h.iter_mut().zip(self.get(a[0], 64).as_chunks::<8>().0) {
                        *word = u64::from_le_bytes(*bytes);
                    }
                    let data = self.get(a[1], (a[2] * 128) as usize);
                    hirsel_core_net::sha512::compress(&mut h, data.as_chunks::<128>().0);
                    let mut encoded = [0; 64];
                    for (word, bytes) in h.into_iter().zip(encoded.as_chunks_mut::<8>().0) {
                        *bytes = word.to_le_bytes();
                    }
                    self.put(a[0], &encoded);
                }
                vec![]
            }
            RtOp::Crc32c | RtOp::Crc64Nvme => {
                let (poly, mask) = if op == RtOp::Crc32c {
                    (0x82f63b78, u64::from(u32::MAX))
                } else {
                    (0x9a6c9329ac4bc9b5, u64::MAX)
                };
                let mut crc = a[0] ^ mask;
                if a[2] != 0 {
                    for &byte in self.get(a[1], a[2] as usize) {
                        crc = crc_zero_byte(crc ^ u64::from(byte), poly);
                    }
                }
                vec![crc ^ mask]
            }
            RtOp::Argon2id => return self.argon2id(t, a),
            RtOp::Crc32cCombine => vec![crc_combine::<32>(a[0], a[1], a[2], 0x82f63b78)],
            op if let Some(results) = telemetry::unhosted(op) => results,
            RtOp::Crc64NvmeCombine => vec![crc_combine::<64>(a[0], a[1], a[2], 0x9a6c9329ac4bc9b5)],
            op if let Some(valid) = self.verify_signature(op, a) => vec![u64::from(valid)],
            RtOp::SharedNew { item } => match self.guest_admission(cur, a[1], false)? {
                Err(room) => vec![0, room],
                Ok(()) => {
                    // The count and the payload; the native node's bookkeeping
                    // words before them are the runtime's (CONC-15).
                    let item = TypeRef(item.0);
                    let size = self.held(item);
                    let node = self.block(8 + size, Some(cur.clone()), a[1], None);
                    self.store(node, 8, 1);
                    let bytes = self.get(a[0], size as usize).to_vec();
                    self.put(node + 8, &bytes);
                    vec![node, 0]
                }
            },
            RtOp::SharedRelease { item } => {
                self.clean(
                    t,
                    cleanup::CleanupWork::release(a[0], TypeRef(item.0), true),
                )?;
                vec![]
            }
            RtOp::SharedShare { .. } => {
                let count = self.load(a[0], 8) + 1;
                self.store(a[0], 8, count);
                vec![a[0]]
            }
            // Only the release lowering of a native program forms these
            // (returnable.rs); the evaluator runs the module before it.
            RtOp::FrameRecord
            | RtOp::Returnable(_)
            | RtOp::ReceiveRec { .. }
            | RtOp::Transfer { .. } => {
                unreachable!("returnable waits are native-only")
            }
            RtOp::Closed(i) => {
                H::closed(self, i)?;
                vec![]
            }
            _ => return H::rt(self, t, op, a),
        })
    }

    // ---- functions
    /// Check a call's loans (crate docs, "Loans") and freeze its `view` places
    /// until the caller truncates `frozen` back. The destination is exclusive.
    pub(super) fn lend(&mut self, sig: &Signature, args: &[u64]) {
        let places: Vec<(usize, usize, usize, Loan)> = sig
            .dest
            .map(|ty| Param::Address {
                place: PlaceTy::Declared(ty),
                loan: Loan::Mut,
            })
            .into_iter()
            .chain(sig.params.iter().copied())
            .scan(0, |offset, param| {
                let a = *args.get(*offset)?;
                *offset += match param {
                    Param::Value(ty) => simd::word_count(ty),
                    Param::Address { .. } => 1,
                };
                Some((param, a))
            })
            .filter_map(|(p, a)| match p {
                Param::Address { place, loan } => {
                    let n = self.place_size(place) as usize;
                    (n > 0).then(|| {
                        let (b, o) = split(a);
                        (b, o, n, loan)
                    })
                }
                Param::Value(_) => None,
            })
            .collect();
        for (i, &(b, o, n, loan)) in places.iter().enumerate() {
            self.loans += 1;
            match loan {
                Loan::View | Loan::Take => {
                    self.frozen.push((b, o, n));
                    continue;
                }
                Loan::Mut => {}
            }
            for (j, &(b2, o2, n2, _)) in places.iter().enumerate() {
                assert!(
                    i == j || b != b2 || o + n <= o2 || o2 + n2 <= o,
                    "a {loan:?} place +{o}..+{} overlaps another argument's place +{o2}..+{}",
                    o + n,
                    o2 + n2
                );
            }
        }
    }
    /// Call `f`; its results are left in `results`.
    pub(super) fn begin_roles(&mut self, f: FuncId) {
        let m = self.m;
        if let Some(facts) = &self.facts {
            let roles = self.roles[f.index()]
                .get_or_insert_with(|| facts.roles(m, f).into())
                .clone();
            self.footprints.push(Footprint::new(roles));
        }
    }

    pub(super) fn call(&mut self, t: &mut Task, f: FuncId, args: &[u64]) -> X<()> {
        self.enter(t)?;
        self.begin_roles(f);
        #[cfg(feature = "map-observation")]
        let m = self.m;
        #[cfg(feature = "map-observation")]
        let (probe, rebuild, promotes_rebuild, strong) =
            if let Some(stats) = &mut self.maps.observed {
                let definition = &m.instances[m.functions[f.index()].instance.index()].definition;
                let probe = definition.is_core("map.probe");
                let rebuild = definition.is_core("map.rebuild");
                if probe {
                    stats.groups = 0;
                }
                if rebuild {
                    stats.rebuilding = true;
                    stats.rebuilds += 1;
                }
                (
                    probe,
                    rebuild,
                    stats.rebuilding && definition.is_core("map.promote"),
                    stats.last_word_strong,
                )
            } else {
                (false, false, false, false)
            };
        let r = self.activation(t, f, args);
        #[cfg(feature = "map-observation")]
        if let Some(stats) = &mut self.maps.observed {
            if probe {
                if strong {
                    stats.strong_searches += 1;
                    stats.strong_groups += stats.groups;
                    stats.strong_peak = stats.strong_peak.max(stats.groups);
                } else {
                    stats.fast_peak = stats.fast_peak.max(stats.groups);
                }
            }
            if rebuild {
                stats.rebuilding = false;
                stats.promoted_in_rebuild = false;
            }
            if promotes_rebuild {
                stats.promoted_in_rebuild = true;
            }
        }
        if self.checks {
            self.footprints.pop();
        }
        r
    }

    /// Note that an access through `a` read or wrote (`write`) `n` bytes at `p`,
    /// and stop the run when another role of this activation touched any of them,
    /// unless both are reads and one is the view buffers' role (crate docs, "Roles").
    pub(super) fn touch(&mut self, a: AddressId, p: u64, n: usize, write: bool) {
        let Some(frame) = self.footprints.last_mut() else {
            return;
        };
        let Some(role) = frame.roles.get(a.index()).copied().flatten() else {
            return;
        };
        if n == 0 {
            return;
        }
        self.role_checks += 1;
        let (b, lo) = split(p);
        // Static bytes are never written, so any roles may read them together.
        if self.mem[b].fixed {
            return;
        }
        frame.touch(role, b, lo, lo + n, write);
    }

    /// SITES.md: the innermost anchor of the task's activations that is not in a
    /// core@1 item. A core operation's cause, or an unanchored one's, takes the
    /// site of the call that reached it.
    ///
    /// Only a function that inherits (`source::inherits_site`) reads its caller's
    /// site; engines pass a body that does not inherit none. So a cause whose walk
    /// would leave such a body and still find an anchor stops the run: no producer
    /// may emit one (SITES.md 6(b)).
    pub(super) fn site(&self, t: &Task) -> Option<Anchor> {
        let real = |h: &Here| {
            let b = self.m.functions[h.f.index()].body.as_ref().unwrap();
            let anchor = match h.at {
                Pos::Entry => None,
                Pos::Inst(i) => b.inst_anchors[i as usize],
                Pos::Block(k) => b.blocks[k as usize].anchor,
            };
            anchor.filter(|a| !self.m.items[a.item.index()].package_is("core", "1"))
        };
        let mut frames = t.at.iter().rev();
        while let Some(here) = frames.next() {
            if let Some(a) = real(here) {
                return Some(a);
            }
            if !here.inherits {
                let beyond = frames.find_map(real);
                assert!(
                    beyond.is_none(),
                    "a site falls back through a body that does not inherit its caller's site"
                );
                return None;
            }
        }
        None
    }
    /// A pooled word buffer, empty.
    pub(super) fn take_words(&mut self) -> Vec<u64> {
        let mut words = self.words.pop().unwrap_or_default();
        words.clear();
        words
    }
}
