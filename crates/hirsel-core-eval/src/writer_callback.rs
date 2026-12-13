use super::*;
use hirsel_core_layout::writer::{BOUNDS, OVERFLOW, ReceiptError, SequenceFrame};

impl<'m, H: Host<'m>> Machine<'m, H> {
    fn install_writer_frame(&mut self, address: u64, frame: &SequenceFrame) {
        let seq = frame.sequence;
        for (i, word) in [
            frame.root,
            frame.start,
            seq.first,
            seq.count,
            seq.end,
            seq.last_start,
            frame.finished,
        ]
        .into_iter()
        .enumerate()
        {
            self.store(address + 8 * i as u64, 8, word);
        }
    }

    pub(super) fn append_writer(
        &mut self,
        t: &mut Task,
        callback: TypeId,
        args: &[u64],
    ) -> X<Vec<u64>> {
        let [parent, region, closure, fit] =
            *<&[u64; 4]>::try_from(args).expect("checked writer append");
        let (mut parent_frame, mut root) = self.writer_frame(parent);
        let info = hirsel_core_ir::writer_callback(self.m, &self.recipes, callback)
            .expect("checked writer callback");
        let plan = info.plan();
        let sig = info.signature;
        let size = info.size;
        let child = self.try_block(56, None, 0, None)?;
        let root_addr = parent_frame.root;
        let mut run = |machine: &mut Self| -> X<bool> {
            let frame = parent_frame.begin_append(parent, child, &mut root, plan & 255);
            machine.store(root_addr + 24, 8, root.used);
            machine.store(root_addr + 32, 8, root.active);
            machine.store(root_addr + 40, 8, root.failure);
            let frame = match frame {
                Ok(f) => f,
                Err(ReceiptError::Bounds) => return Err(Stop::Cause("Bounds")),
                Err(ReceiptError::Overflow) => return Ok(false),
            };
            machine.install_writer_frame(child, &frame);
            machine.take_steps(t, 1)?;
            let dest = machine.try_block(size, None, 0, None)?;
            let code = FuncId((machine.load(closure, 8) - FN_BASE) as u32);
            let env = machine.load(closure + 8, 8);
            let held = machine.frozen.len();
            let words = [dest, env, child, region];
            if machine.checks {
                machine.lend(&machine.m.signatures[sig.index()], &words);
            }
            machine.count_call(CallKey::Indirect {
                signature: sig,
                callee: code,
            });
            let returned = machine.call(t, code, &words);
            machine.frozen.truncate(held);
            if let Err(failure) = returned {
                machine.free(dest);
                return Err(failure);
            }
            let tag = machine.load(dest + ((plan >> 8) & 255), 1);
            let receipt = (tag == 0).then(|| {
                [
                    machine.load(dest + (plan >> 16), 8),
                    machine.load(dest + (plan >> 16) + 8, 8),
                ]
            });
            machine.free(dest);
            let (finished, mut root) = machine.writer_frame(child);
            if tag == 1 && root.failure != BOUNDS {
                machine.store(root_addr + 40, 8, OVERFLOW);
                machine.store(root_addr + 32, 8, 0);
                return Ok(false);
            }
            let Some(receipt) = receipt else {
                return Err(Stop::Cause("Bounds"));
            };
            let accepted = parent_frame.receive_append(parent, &finished, &mut root, receipt);
            machine.store(root_addr + 32, 8, root.active);
            machine.store(root_addr + 40, 8, root.failure);
            match accepted {
                Ok(()) => {
                    machine.install_writer_frame(parent, &parent_frame);
                    Ok(true)
                }
                Err(ReceiptError::Overflow) => Ok(false),
                Err(ReceiptError::Bounds) => Err(Stop::Cause("Bounds")),
            }
        };
        let outcome = run(self);
        self.free(child);
        if outcome.is_err() {
            self.store(root_addr + 32, 8, 0);
            if self.load(root_addr + 40, 8) == 0 {
                self.store(root_addr + 40, 8, BOUNDS);
            }
        }
        self.store(fit, 1, u64::from(outcome?));
        Ok(vec![])
    }

    pub(super) fn field_writer(
        &mut self,
        t: &mut Task,
        row: TypeId,
        case: u32,
        field: u32,
        callback: TypeId,
        args: &[u64],
    ) -> X<Vec<u64>> {
        let [parent, region, closure, fit] =
            *<&[u64; 4]>::try_from(args).expect("checked writer field");
        let plan_rec = hirsel_core_layout::writer::encode::record_plan(
            &self.m.types,
            hirsel_core_layout::TypeRef(row.0),
            case,
        )
        .expect("checked compact record");
        let (mut parent_frame, mut root) = self.writer_frame(parent);
        let info = hirsel_core_ir::writer_callback(self.m, &self.recipes, callback)
            .expect("checked writer callback");
        let plan = info.plan();
        let sig = info.signature;
        let size = info.size;
        let child = self.try_block(56, None, 0, None)?;
        let root_addr = parent_frame.root;
        let mut run = |machine: &mut Self| -> X<bool> {
            let frame = parent_frame.begin_field(
                parent,
                child,
                &mut root,
                plan_rec.is_variant,
                plan_rec.case,
                u64::from(field),
                plan & 255,
            );
            machine.store(root_addr + 24, 8, root.used);
            machine.store(root_addr + 32, 8, root.active);
            machine.store(root_addr + 40, 8, root.failure);
            let frame = match frame {
                Ok(f) => f,
                Err(ReceiptError::Bounds) => return Err(Stop::Cause("Bounds")),
                Err(ReceiptError::Overflow) => return Ok(false),
            };
            machine.install_writer_frame(child, &frame);
            machine.take_steps(t, 1)?;
            let dest = machine.try_block(size, None, 0, None)?;
            let code = FuncId((machine.load(closure, 8) - FN_BASE) as u32);
            let env = machine.load(closure + 8, 8);
            let held = machine.frozen.len();
            let words = [dest, env, child, region];
            if machine.checks {
                machine.lend(&machine.m.signatures[sig.index()], &words);
            }
            machine.count_call(CallKey::Indirect {
                signature: sig,
                callee: code,
            });
            let returned = machine.call(t, code, &words);
            machine.frozen.truncate(held);
            if let Err(failure) = returned {
                machine.free(dest);
                return Err(failure);
            }
            let tag = machine.load(dest + ((plan >> 8) & 255), 1);
            let receipt = (tag == 0).then(|| {
                [
                    machine.load(dest + (plan >> 16), 8),
                    machine.load(dest + (plan >> 16) + 8, 8),
                ]
            });
            machine.free(dest);
            let (finished, mut root) = machine.writer_frame(child);
            if tag == 1 && root.failure != BOUNDS {
                machine.store(root_addr + 40, 8, OVERFLOW);
                machine.store(root_addr + 32, 8, 0);
                return Ok(false);
            }
            let Some(receipt) = receipt else {
                return Err(Stop::Cause("Bounds"));
            };
            let accepted = parent_frame.receive_field(
                parent,
                &finished,
                &mut root,
                plan_rec.is_variant,
                plan_rec.case,
                u64::from(field),
                receipt,
            );
            machine.store(root_addr + 32, 8, root.active);
            machine.store(root_addr + 40, 8, root.failure);
            match accepted {
                Ok(()) => {
                    machine.install_writer_frame(parent, &parent_frame);
                    Ok(true)
                }
                Err(ReceiptError::Overflow) => Ok(false),
                Err(ReceiptError::Bounds) => Err(Stop::Cause("Bounds")),
            }
        };
        let outcome = run(self);
        self.free(child);
        if outcome.is_err() {
            self.store(root_addr + 32, 8, 0);
            if self.load(root_addr + 40, 8) == 0 {
                self.store(root_addr + 40, 8, BOUNDS);
            }
        }
        self.store(fit, 1, u64::from(outcome?));
        Ok(vec![])
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn build_stream(
        &mut self,
        t: &mut Task,
        callback: TypeId,
        output: TypeId,
        args: &[u64],
    ) -> X<Vec<u64>> {
        use hirsel_core_layout::writer::{Sequence, check_receipt};
        let [dest, region, capacity, closure] =
            *<&[u64; 4]>::try_from(args).expect("checked root call");
        let plan = hirsel_core_ir::writer_build(self.m, &self.recipes, callback, output)
            .expect("checked root writer");
        let width = plan.result & 255;
        let tag = dest + ((plan.result >> 8) & 255);
        if capacity > u64::MAX >> (64 - 8 * width) {
            self.store(tag, 1, 1);
            return Ok(vec![]);
        }
        let too_large = capacity > u64::MAX - 16 - charge::ROUND_MASK;
        let previous = if too_large {
            u64::MAX
        } else {
            charge::round8(capacity).unwrap()
        };
        let block =
            self.admit_locator_block(t, region, capacity.saturating_add(16), previous, too_large)?;
        let header = width * (plan.callback & 255);
        if header > capacity {
            self.store(tag, 1, 1);
            return Ok(vec![]);
        }
        let root = self.try_block(144, None, 0, None)?;
        let child = root + 56;
        let returned = child + 56;
        self.dests += 1;
        let id = self.dests;
        let data = block + 16;
        for (i, w) in [data, width, capacity, header, child, 0, id]
            .into_iter()
            .enumerate()
        {
            self.store(root + i as u64 * 8, 8, w);
        }
        self.install_writer_frame(
            child,
            &SequenceFrame {
                root,
                start: 0,
                sequence: Sequence::empty(header),
                finished: 0,
            },
        );
        let mut run = |machine: &mut Self| {
            machine.take_steps(t, 1)?;
            let code = FuncId((machine.load(closure, 8) - FN_BASE) as u32);
            let env = machine.load(closure + 8, 8);
            let words = [returned, env, child, region];
            let held = machine.frozen.len();
            if machine.checks {
                machine.lend(&machine.m.signatures[plan.signature.index()], &words);
            }
            machine.count_call(CallKey::Indirect {
                signature: plan.signature,
                callee: code,
            });
            let result = machine.call(t, code, &words);
            machine.frozen.truncate(held);
            result?;
            let returned_tag = machine.load(returned + ((plan.callback >> 8) & 255), 1);
            let (frame, state) = machine.writer_frame(child);
            if state.failure == BOUNDS {
                return Err(Stop::Cause("Bounds"));
            }
            if state.failure == OVERFLOW || returned_tag == 1 {
                machine.store(tag, 1, 1);
                return Ok(vec![]);
            }
            let r = returned + (plan.callback >> 16);
            let receipt = [machine.load(r, 8), machine.load(r + 8, 8)];
            if returned_tag != 0
                || state.active != 0
                || check_receipt(frame.finished == 1, id, 0, receipt).is_err()
            {
                return Err(Stop::Cause("Bounds"));
            }
            let used = state.used;
            machine.store(block, 8, used);
            machine.store(block + 8, 8, width);
            let payload = dest + (plan.result >> 16);
            let retained = charge::round8(used).expect("used within admission");
            for (i, w) in [data, used, 0, width, block, 0, previous, retained]
                .into_iter()
                .enumerate()
            {
                machine.store(payload + i as u64 * 8, 8, w);
            }
            machine.store(tag, 1, 0);
            Ok(vec![])
        };
        let outcome = run(self);
        self.free(root);
        outcome
    }

    pub(super) fn writer_record_op(&mut self, t: &mut Task, op: RtOp, a: &[u64]) -> X<Vec<u64>> {
        use hirsel_core_layout::writer::Reservation;
        match op {
            RtOp::SealBuilder { .. } => {
                let block = self.load(a[1], 8);
                let cap_len = self.load(a[1] + 8, 8);
                let [root_at, used, width, entry, previous] = [a[3], a[4], a[5], a[6], a[7]];
                if !matches!(width, 2 | 4 | 8)
                    || cap_len < 16
                    || used > cap_len - 16
                    || root_at > used
                {
                    return Err(Stop::Cause("Bounds"));
                }
                let retained = charge::round8(used).ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in [
                    block + 16,
                    used,
                    root_at,
                    width,
                    block,
                    entry,
                    previous,
                    retained,
                ]
                .into_iter()
                .enumerate()
                {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                Ok(vec![])
            }
            RtOp::FreezeSpan { .. } => {
                let block = self.load(a[1], 8);
                let len = self.load(a[1] + 8, 8);
                if len < 24 {
                    return Err(Stop::Cause("Bounds"));
                }
                for (i, word) in [block + 16, len - 16, 0, 8].into_iter().enumerate() {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                Ok(vec![])
            }
            RtOp::LocatorStep { .. } => {
                let [base, len, at, width] =
                    std::array::from_fn(|i| self.load(a[1] + i as u64 * 8, 8));
                let cursor = self.load(a[2], 8);
                let (delta, out_len, out_at, next) =
                    hirsel_core_layout::writer::element::step_range(
                        &self.writer_tables[&op],
                        width,
                        at,
                        len,
                        cursor,
                        |off, n| self.load(base + off, n),
                    )
                    .ok_or(Stop::Cause("Bounds"))?;
                self.store(a[2], 8, next);
                for (i, word) in [base + delta, out_len, out_at, width]
                    .into_iter()
                    .enumerate()
                {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                Ok(vec![])
            }
            RtOp::SeqIndexElement { .. } => {
                let [sbase, slen, sat, sw, obase, olen, oat, ow] =
                    std::array::from_fn(|i| self.load(a[1] + i as u64 * 8, 8));
                let (delta, out_len, out_at) =
                    hirsel_core_layout::writer::element::seq_index_range(
                        &self.writer_tables[&op],
                        sw,
                        sat,
                        slen,
                        ow,
                        oat,
                        olen,
                        a[2],
                        |off, n| self.load(sbase + off, n),
                        |off, n| self.load(obase + off, n),
                    )
                    .ok_or(Stop::Cause("Bounds"))?;
                for (i, word) in [sbase + delta, out_len, out_at, sw].into_iter().enumerate() {
                    self.store(a[0] + i as u64 * 8, 8, word);
                }
                Ok(vec![])
            }
            RtOp::WriterCase { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.m.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact variant");
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let result =
                    frame.select_case(a[0], &mut root, plan.case, plan.tag_width, |at, n, bits| {
                        self.store(at, n, bits)
                    });
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 24, 8, frame.sequence.count);
                let fit = match result {
                    Reservation::Fits(_) => 1,
                    Reservation::Overflow => 0,
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[2], 1, fit);
                Ok(vec![])
            }
            RtOp::WriterField {
                row,
                case,
                field,
                callback,
            } => self.field_writer(t, row, case, field, callback, a),
            RtOp::WriterFieldScalar {
                row,
                case,
                field,
                scalar,
            } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.m.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record");
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let result = match frame.check_field(
                    a[0],
                    &mut root,
                    plan.is_variant,
                    plan.case,
                    u64::from(field),
                ) {
                    Reservation::Fits(_) => {
                        let size = scalar.size();
                        let bits = self.load(a[2], size as usize);
                        match root.reserve(a[0], size) {
                            Reservation::Fits(at) => {
                                if !scalar.valid_bits(bits) {
                                    root.failure = BOUNDS;
                                    Reservation::Bounds
                                } else {
                                    self.store(at, size as usize, bits);
                                    frame.advance_field();
                                    Reservation::Fits(at)
                                }
                            }
                            other => other,
                        }
                    }
                    other => other,
                };
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 24, 8, frame.sequence.count);
                let fit = match result {
                    Reservation::Fits(_) => 1,
                    Reservation::Overflow => 0,
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[3], 1, fit);
                Ok(vec![])
            }
            RtOp::WriterFieldValue {
                row, case, field, ..
            } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.m.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record");
                let table = self.writer_tables[&op].clone();
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let result = match frame.check_field(
                    a[0],
                    &mut root,
                    plan.is_variant,
                    plan.case,
                    u64::from(field),
                ) {
                    Reservation::Fits(_) => {
                        let mut writes = Vec::new();
                        let mut copies = Vec::new();
                        let res = hirsel_core_layout::writer::encode::emit_value(
                            &table,
                            a[0],
                            &mut root,
                            a[2],
                            &|addr, n| self.load(addr, n),
                            &|addr, n| {
                                let (blk, off) = split(addr);
                                self.mem[blk].bytes[off..off + n].to_vec()
                            },
                            &mut |addr, n, bits| writes.push((addr, n, bits)),
                            &mut |dst, src, n| copies.push((dst, src, n)),
                        );
                        if matches!(res, Reservation::Fits(_)) {
                            for (addr, n, bits) in writes {
                                self.store(addr, n, bits);
                            }
                            for (dst, src, n) in copies {
                                self.copy_bytes(src, dst, n);
                            }
                            frame.advance_field();
                        }
                        res
                    }
                    other => other,
                };
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 24, 8, frame.sequence.count);
                let fit = match result {
                    Reservation::Fits(_) => 1,
                    Reservation::Overflow => 0,
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[3], 1, fit);
                Ok(vec![])
            }
            RtOp::WriterEmitPlain { .. } => {
                let table = self.writer_tables[&op].clone();
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let mut writes = Vec::new();
                let mut copies = Vec::new();
                let res = if frame.finished != 0 || frame.start != root.used {
                    root.failure = BOUNDS;
                    Reservation::Bounds
                } else {
                    hirsel_core_layout::writer::encode::emit_value(
                        &table,
                        a[0],
                        &mut root,
                        a[2],
                        &|addr, n| self.load(addr, n),
                        &|addr, n| {
                            let (blk, off) = split(addr);
                            self.mem[blk].bytes[off..off + n].to_vec()
                        },
                        &mut |addr, n, bits| writes.push((addr, n, bits)),
                        &mut |dst, src, n| copies.push((dst, src, n)),
                    )
                };
                let result = match res {
                    Reservation::Fits(_) => {
                        for (addr, n, bits) in writes {
                            self.store(addr, n, bits);
                        }
                        for (dst, src, n) in copies {
                            self.copy_bytes(src, dst, n);
                        }
                        frame.finish_plain(a[0], &mut root)
                    }
                    other => other,
                };
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 48, 8, frame.finished);
                let (fit, id, start) = match result {
                    Reservation::Fits(start) => (1, root.build_id, start),
                    Reservation::Overflow => (0, 0, 0),
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[3], 1, fit);
                self.store(a[4], 8, id);
                self.store(a[5], 8, start);
                Ok(vec![])
            }
            RtOp::WriterFinishRecord { row, case } => {
                let plan = hirsel_core_layout::writer::encode::record_plan(
                    &self.m.types,
                    hirsel_core_layout::TypeRef(row.0),
                    case,
                )
                .expect("checked compact record");
                let (mut frame, mut root) = self.writer_frame(a[0]);
                let result =
                    frame.finish_record(a[0], &mut root, plan.is_variant, plan.case, plan.fields);
                self.store(frame.root + 24, 8, root.used);
                self.store(frame.root + 32, 8, root.active);
                self.store(frame.root + 40, 8, root.failure);
                self.store(a[0] + 48, 8, frame.finished);
                let (fit, id, start) = match result {
                    Reservation::Fits(start) => (1, root.build_id, start),
                    Reservation::Overflow => (0, 0, 0),
                    Reservation::Bounds => return Err(Stop::Cause("Bounds")),
                };
                self.store(a[2], 1, fit);
                self.store(a[3], 8, id);
                self.store(a[4], 8, start);
                Ok(vec![])
            }
            _ => unreachable!("handled by writer_record_op"),
        }
    }
}
