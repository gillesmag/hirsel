use super::*;

impl<'m, H: Host<'m>> Machine<'m, H> {
    fn copy_region_text(
        &mut self,
        t: &mut Task,
        dest: u64,
        region: u64,
        source: u64,
    ) -> X<Vec<u64>> {
        let data = self.load(source, 8);
        let len = self.load(source + 8, 8);
        let extent = charge::region_text(len);
        let (size, requested) = extent.unwrap_or((u64::MAX, u64::MAX));
        let block = self.admit_locator_block(t, region, size, requested, extent.is_none())?;
        if len != 0 {
            if std::str::from_utf8(self.get(data, len as usize)).is_err() {
                return Err(Stop::Cause("Bounds"));
            }
            self.copy_bytes(data, block + 24, len as usize);
        }
        let used = 8 + len;
        self.store(block, 8, used);
        self.store(block + 8, 8, 8);
        self.store(block + 16, 8, len);
        for (i, word) in [block + 16, used, 0, 8].into_iter().enumerate() {
            self.store(dest + 8 * i as u64, 8, word);
        }
        Ok(vec![])
    }

    pub(super) fn admit_locator_block(
        &mut self,
        t: &mut Task,
        region: u64,
        size: u64,
        requested: u64,
        overflow: bool,
    ) -> X<u64> {
        let payer = t.limits.last().unwrap().clone();
        if let Err(available) = self.guest_admission(&payer, requested, overflow)? {
            self.record(
                t,
                Cause {
                    kind: "Capacity",
                    message: [requested, available, 0],
                    site: self.site(t),
                    detail: Default::default(),
                },
            );
            return Err(Stop::Chained);
        }
        let block = self.try_block(size, Some(payer), requested, None)?;
        let index = split(block).0;
        self.mem[index].align = 8;
        self.mem[index].class = Some(None);
        self.regions[(region - REGION_BASE) as usize].push(index);
        Ok(block)
    }

    fn clone_locator(
        &mut self,
        t: &mut Task,
        row: TypeId,
        dest: u64,
        region: u64,
        source: u64,
    ) -> X<Vec<u64>> {
        let [base, len, at, width] = std::array::from_fn(|i| self.load(source + i as u64 * 8, 8));
        let (start, bytes, offset) = hirsel_core_layout::writer::clone::range(
            &self.writer_tables[&RtOp::CloneLocator { row }],
            width,
            at,
            len,
            |off, n| self.load(base + off, n),
        )
        .ok_or(Stop::Cause("Bounds"))?;
        let size = bytes.checked_add(16);
        let charge = charge::round8(bytes);
        let block = self.admit_locator_block(
            t,
            region,
            size.unwrap_or(u64::MAX),
            charge.unwrap_or(u64::MAX),
            size.is_none() || charge.is_none(),
        )?;
        if bytes != 0 {
            self.copy_bytes(base + start, block + 16, bytes as usize);
        }
        self.store(block, 8, bytes);
        self.store(block + 8, 8, width);
        for (i, word) in [block + 16, bytes, offset, width].into_iter().enumerate() {
            self.store(dest + i as u64 * 8, 8, word);
        }
        Ok(vec![])
    }

    fn sequence_offsets(&mut self, t: &mut Task, op: RtOp, args: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_layout::writer::extent::{OffsetSource, skip};
        let [base, len, at, width] = std::array::from_fn(|i| self.load(args[2] + i as u64 * 8, 8));
        let table = self.writer_tables[&op].clone();
        let plan = OffsetSource::read(&table, width, at, len, |off, n| self.load(base + off, n))
            .ok_or(Stop::Cause("Bounds"))?;
        let size = plan.allocation_size();
        let block = self.admit_locator_block(
            t,
            args[1],
            size.unwrap_or(u64::MAX),
            size.unwrap_or(u64::MAX),
            size.is_none(),
        )?;
        let used = size.unwrap() - 16;
        if plan.copy {
            self.copy_bytes(base + plan.first, block + 24, (used - 8) as usize);
        } else {
            let mut cursor = plan.first;
            for i in 0..plan.count {
                self.take_steps(t, 1)?;
                self.count_instruction()?;
                let next = skip(&table, width, cursor, plan.end, |off, n| {
                    self.load(base + off, n)
                })
                .ok_or(Stop::Cause("Bounds"))?;
                self.store(block + 24 + i * 8, 8, cursor - plan.first);
                cursor = next;
            }
            if cursor != plan.end {
                return Err(Stop::Cause("Bounds"));
            }
        }
        self.store(block, 8, used);
        self.store(block + 8, 8, 8);
        self.store(block + 16, 8, plan.count);
        for (i, word) in [block + 16, used, 0, 8].into_iter().enumerate() {
            self.store(args[0] + i as u64 * 8, 8, word);
        }
        Ok(vec![])
    }

    fn writer_root(&self, frame: u64) -> (u64, hirsel_core_layout::writer::WriteRoot) {
        let root = self.load(frame, 8);
        let [data, width, capacity, used, active, failure, build_id] =
            std::array::from_fn(|i| self.load(root + 8 * i as u64, 8));
        (
            root,
            hirsel_core_layout::writer::WriteRoot {
                data,
                width,
                capacity,
                used,
                active,
                failure,
                build_id,
            },
        )
    }

    fn writer_text(&mut self, a: &[u64], scalar: bool) -> X<Vec<u64>> {
        use hirsel_core_layout::writer::{BOUNDS, Reservation};
        let (root_address, mut root) = self.writer_root(a[0]);
        let mut encoded = [0; 4];
        let (data, len, valid_scalar) = if scalar {
            let text = u32::try_from(a[2])
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.encode_utf8(&mut encoded));
            (
                0,
                text.as_ref().map_or(0, |s| s.len() as u64),
                text.is_some(),
            )
        } else {
            (self.load(a[2], 8), self.load(a[2] + 8, 8), true)
        };
        let reservation = root.reserve(a[0], len);
        self.store(root_address + 24, 8, root.used);
        self.store(root_address + 40, 8, root.failure);
        let fit = match reservation {
            Reservation::Fits(at) => {
                if !valid_scalar
                    || (!scalar
                        && len != 0
                        && std::str::from_utf8(self.get(data, len as usize)).is_err())
                {
                    self.store(root_address + 40, 8, BOUNDS);
                    return Err(Stop::Cause("Bounds"));
                }
                if scalar {
                    for (i, &byte) in encoded[..len as usize].iter().enumerate() {
                        self.store(at + i as u64, 1, u64::from(byte));
                    }
                } else if len != 0 {
                    self.copy_bytes(data, at, len as usize);
                }
                1
            }
            Reservation::Overflow => 0,
            Reservation::Bounds => return Err(Stop::Cause("Bounds")),
        };
        self.store(a[3], 1, fit);
        Ok(vec![])
    }

    pub(super) fn writer_frame(
        &self,
        writer: u64,
    ) -> (
        hirsel_core_layout::writer::SequenceFrame,
        hirsel_core_layout::writer::WriteRoot,
    ) {
        use hirsel_core_layout::writer::{Sequence, SequenceFrame};
        let (address, root) = self.writer_root(writer);
        let [start, first, count, end, last_start, finished] =
            std::array::from_fn(|i| self.load(writer + 8 * (i as u64 + 1), 8));
        let frame = SequenceFrame {
            root: address,
            start,
            finished,
            sequence: Sequence {
                first,
                count,
                end,
                last_start,
            },
        };
        (frame, root)
    }

    fn finish_writer(&mut self, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_layout::writer::Reservation;
        let (mut frame, mut root) = self.writer_frame(a[0]);
        let address = frame.root;
        let start = frame.start;
        let hirsel_core_layout::writer::Sequence {
            first, count, end, ..
        } = frame.sequence;
        let width = root.width;
        let data = root.data;
        let result = if op == RtOp::WriterCloseText {
            Ok(frame.finish_text(a[0], &mut root))
        } else {
            let table = self.writer_tables[&op].clone();
            frame.finish_sequence(
                a[0],
                &mut root,
                *table != u64::MAX.to_le_bytes(),
                |slot, at| {
                    self.take_steps(t, 1)?;
                    self.count_instruction()?;
                    let next = hirsel_core_layout::writer::extent::skip(
                        &table,
                        width,
                        at,
                        end,
                        |off, n| self.load(data + off, n),
                    );
                    if next.is_some() {
                        self.store(data + slot, width as usize, at - first);
                    }
                    Ok(next)
                },
            )
        };
        self.store(address + 24, 8, root.used);
        self.store(address + 32, 8, root.active);
        self.store(address + 40, 8, root.failure);
        self.store(a[0] + 48, 8, frame.finished);
        let receipt = match result? {
            Reservation::Fits(length) => {
                let header = data + start;
                if op == RtOp::WriterCloseText {
                    self.store(header, width as usize, length);
                } else {
                    self.store(header, width as usize, count);
                    self.store(header + width, width as usize, length);
                }
                (1, root.build_id, start)
            }
            Reservation::Overflow => (0, 0, 0),
            Reservation::Bounds => return Err(Stop::Cause("Bounds")),
        };
        self.store(a[2], 1, receipt.0);
        self.store(a[3], 8, receipt.1);
        self.store(a[4], 8, receipt.2);
        Ok(vec![])
    }

    // ---- engine operations (CONC-3..6)
    pub(super) fn rt(&mut self, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        let cur = t.limits.last().unwrap();
        Ok(match op {
            RtOp::WriterAppend { callback } => return self.append_writer(t, callback, a),
            RtOp::WriterEmitLeaf(s) => {
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let bits = self.load(a[2], s.size() as usize);
                let result = frame.emit_leaf(a[0], &mut root, s, bits, |at, size, bits| {
                    self.store(at, size, bits)
                });
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 48, 8, frame.finished);
                use hirsel_core_layout::writer::Reservation;
                let (fit, id, start) = match result {
                    Reservation::Fits(start) => (1, root.build_id, start),
                    Reservation::Overflow => (0, 0, 0),
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[3], 1, fit);
                self.store(a[4], 8, id);
                self.store(a[5], 8, start);
                vec![]
            }
            RtOp::WriterPush { .. } | RtOp::WriterScalar => {
                return self.writer_text(a, op == RtOp::WriterScalar);
            }
            RtOp::WriterCloseText | RtOp::WriterCloseSequence { .. } => {
                return self.finish_writer(t, op, a);
            }
            RtOp::WriterPlain { input, last, .. } => {
                let (frame, root) = self.writer_frame(a[1]);
                let stride = hirsel_core_layout::writer::extent::plain_stride(
                    &self.m.types,
                    &self.recipes,
                    hirsel_core_layout::TypeRef(input.0),
                )
                .expect("checked plain writer element");
                let words = frame
                    .plain_window(a[1], &root, (!last).then_some(a[3]), stride, || {
                        self.take_steps(t, 1)?;
                        self.count_instruction()
                    })?
                    .ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in words.into_iter().enumerate() {
                    self.store(a[0] + 8 * i as u64, 8, word);
                }
                vec![]
            }
            RtOp::WriterLast { .. } | RtOp::WriterCompleted { .. } => {
                let (frame, root) = self.writer_frame(a[1]);
                let hirsel_core_layout::writer::Sequence {
                    first, count, end, ..
                } = frame.sequence;
                if !frame.active(a[1], &root) {
                    return Err(Stop::Cause("Bounds"));
                }
                let range = if let RtOp::WriterCompleted { .. } = op {
                    let table = self.writer_tables[&op].clone();
                    let mut at = first;
                    if a[3] >= count {
                        None
                    } else {
                        let skip = |machine: &Self, at| {
                            hirsel_core_layout::writer::extent::skip(
                                &table,
                                root.width,
                                at,
                                end,
                                |off, n| machine.load(root.data + off, n),
                            )
                            .ok_or(Stop::Cause("Bounds"))
                        };
                        for _ in 0..a[3] {
                            self.take_steps(t, 1)?;
                            self.count_instruction()?;
                            at = skip(self, at)?;
                        }
                        Some((
                            at,
                            if a[3] == count - 1 {
                                end
                            } else {
                                skip(self, at)?
                            },
                        ))
                    }
                } else {
                    frame.sequence.last()
                };
                let words = frame.option(range, &root).ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in words.into_iter().enumerate() {
                    self.store(a[0] + 8 * i as u64, 8, word);
                }
                vec![]
            }
            RtOp::BuildStream { callback, output } => {
                return self.build_stream(t, callback, output, a);
            }
            RtOp::FinishBuilder { trim, .. } => {
                if trim {
                    let block = self.load(a[1] + 32, 8);
                    let previous = self.load(a[1] + 48, 8);
                    let retained = self.load(a[1] + 56, 8);
                    let (blk, _) = split(block);
                    let payer = self.mem[blk]
                        .limit
                        .clone()
                        .expect("sealed region allocation");
                    debug_assert_eq!(self.mem[blk].charge, previous);
                    self.mem[blk].charge = retained;
                    self.refund(payer, previous - retained);
                }
                self.copy_bytes(a[1], a[0], 32);
                return Ok(vec![]);
            }
            RtOp::LocatorElement { .. } => {
                let [base, len, at, width] =
                    std::array::from_fn(|i| self.load(a[1] + i as u64 * 8, 8));
                let table = self.writer_tables[&op].clone();
                let (off, len, at) = hirsel_core_layout::writer::element::range(
                    self,
                    &table,
                    width,
                    at,
                    len,
                    a[2],
                    |cx, off, n| cx.load(base + off, n),
                    |cx| {
                        cx.take_steps(t, 1)?;
                        cx.count_instruction()
                    },
                )?
                .ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in [base + off, len, at, width].into_iter().enumerate() {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                return Ok(vec![]);
            }
            RtOp::LocatorField { .. } => {
                let [base, len, at, width] =
                    std::array::from_fn(|i| self.load(a[1] + i as u64 * 8, 8));
                let (offset, len, at) = hirsel_core_layout::writer::projection::range(
                    &self.writer_tables[&op],
                    width,
                    at,
                    len,
                    |off, n| self.load(base + off, n),
                )
                .ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in [base + offset, len, at, width].into_iter().enumerate() {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                return Ok(vec![]);
            }
            RtOp::SequenceOffsets { .. } => return self.sequence_offsets(t, op, a),
            RtOp::CloneLocator { row } => return self.clone_locator(t, row, a[0], a[1], a[2]),
            RtOp::TextCopyIn { .. } => return self.copy_region_text(t, a[0], a[1], a[2]),
            RtOp::SealBuilder { .. }
            | RtOp::FreezeSpan { .. }
            | RtOp::LocatorStep { .. }
            | RtOp::SeqIndexElement { .. }
            | RtOp::WriterCase { .. }
            | RtOp::WriterField { .. }
            | RtOp::WriterFieldScalar { .. }
            | RtOp::WriterFieldValue { .. }
            | RtOp::WriterEmitPlain { .. }
            | RtOp::WriterFinishRecord { .. } => return self.writer_record_op(t, op, a),
            RtOp::DataDecode { .. } => return self.data_decode(t, a),
            RtOp::WorkSteps => self.work_steps(t, a)?,
            RtOp::StepPaid => self.take_steps(t, a[0]).map(|()| vec![])?,
            RtOp::StepRoom => vec![u64::from(self.step_room(t, a[0]))],
            RtOp::StepEnter => vec![
                u64::from(self.step_enter(t, a[0])?),
                self.site_word(self.site(t)),
            ],
            RtOp::StepRemaining => vec![self.available_steps(t).unwrap_or(u64::MAX)],
            RtOp::StepEnterClamped => vec![self.step_enter_clamped(t, a[0])?],
            RtOp::StepLeave => {
                self.step_leave(t);
                vec![]
            }
            RtOp::StepCatch => {
                let (caught, site) = self.step_catch(t);
                vec![u64::from(caught), site]
            }
            RtOp::FailCauses => {
                let mut head = a[0];
                let delivered = self.causes.remove(&head).expect("a live Causes holder");
                t.chain.extend(delivered.chain);
                t.cells.extend(delivered.cells);
                while head != 0 {
                    let next = self.load(head + CELL_NEXT, 8);
                    self.free(head);
                    head = next;
                }
                return Err(Stop::Chained);
            }
            // Contained imports run only in native images; Eval never runs a
            // contained module, so its import targets stop as foreign code.
            RtOp::GuestExit | RtOp::GuestTrap => return Err(Stop::Run(PureStop::Foreign)),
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
                let head = self.deliver(chain, cells)?;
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
            RtOp::Xxh3Stripes | RtOp::Xxh3Blocks => {
                let count = a[3] as usize;
                if count != 0 {
                    let mut acc = [0u64; 8];
                    for (lane, bytes) in acc.iter_mut().zip(self.get(a[0], 64).as_chunks::<8>().0) {
                        *lane = u64::from_le_bytes(*bytes);
                    }
                    if op == RtOp::Xxh3Stripes {
                        let data = self.get(a[1], count * 64);
                        let secret = self.get(a[2], 64 + (count - 1) * 8);
                        for (i, stripe) in data.as_chunks::<64>().0.iter().enumerate() {
                            for (j, bytes) in stripe.as_chunks::<8>().0.iter().enumerate() {
                                let key_at = (i + j) * 8;
                                let key = u64::from_le_bytes(
                                    secret[key_at..key_at + 8].try_into().unwrap(),
                                );
                                let word = u64::from_le_bytes(*bytes);
                                let keyed = word ^ key;
                                acc[j ^ 1] = acc[j ^ 1].wrapping_add(word);
                                acc[j] = acc[j].wrapping_add((keyed & 0xffff_ffff) * (keyed >> 32));
                            }
                        }
                    } else {
                        let data = self.get(a[1], count * 1024);
                        let secret = self.get(a[2], 192);
                        for block in data.as_chunks::<1024>().0 {
                            for (i, stripe) in block.as_chunks::<64>().0.iter().enumerate() {
                                for (j, bytes) in stripe.as_chunks::<8>().0.iter().enumerate() {
                                    let key_at = (i + j) * 8;
                                    let key = u64::from_le_bytes(
                                        secret[key_at..key_at + 8].try_into().unwrap(),
                                    );
                                    let word = u64::from_le_bytes(*bytes);
                                    let keyed = word ^ key;
                                    acc[j ^ 1] = acc[j ^ 1].wrapping_add(word);
                                    acc[j] =
                                        acc[j].wrapping_add((keyed & 0xffff_ffff) * (keyed >> 32));
                                }
                            }
                            for (j, key) in secret[128..].as_chunks::<8>().0.iter().enumerate() {
                                let x = acc[j] ^ (acc[j] >> 47) ^ u64::from_le_bytes(*key);
                                acc[j] = x.wrapping_mul(0x9E37_79B1);
                            }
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
                let hash = self.m.abi_closure_hash(frame).0;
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
                let expected = self.m.abi_closure_hash(frame).0;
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
            // Evaluated code takes the portable Hirsel definition.
            RtOp::TryAesRound | RtOp::TryClmul => vec![0],
            RtOp::CtBarrier => vec![a[0]],
            RtOp::Crc32 | RtOp::Crc32c | RtOp::Crc64Nvme => {
                let (poly, mask) = match op {
                    RtOp::Crc32 => (0xedb88320, u64::from(u32::MAX)),
                    RtOp::Crc32c => (0x82f63b78, u64::from(u32::MAX)),
                    _ => (0x9a6c9329ac4bc9b5, u64::MAX),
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
            op if let Some(results) = telemetry::unhosted(op) => results,
            RtOp::Mldsa65Verify => vec![u64::from(self.verify_mldsa65(a))],
            RtOp::SharedNew { item } => match self.guest_admission(cur, a[1], false)? {
                Err(room) => vec![0, room],
                Ok(()) => {
                    // The count and the payload; the native node's bookkeeping
                    // words before them are the runtime's (CONC-15).
                    let item = TypeRef(item.0);
                    let size = self.held(item);
                    let node = self.try_block(8 + size, Some(cur.clone()), a[1], None)?;
                    self.store(node, 8, 1);
                    self.copy_bytes(a[0], node + 8, size as usize);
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
            RtOp::FrameRecord(_)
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
                    Param::Own(_) | Param::Borrow { .. } | Param::Address { .. } => 1,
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
                Param::Value(_) | Param::Own(_) | Param::Borrow { .. } => None,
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
