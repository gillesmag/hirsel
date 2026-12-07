use super::*;

impl Glue<'_, '_, '_> {
    pub(super) fn fields(&mut self, base: Value, index: usize) -> Result<()> {
        let recipe = &self.tables.layouts[index];
        let Some(drop) = &recipe.drop else {
            return Ok(());
        };
        let Layout::Fixed(fixed) = &recipe.layout else {
            return Ok(());
        };
        if let Some(tag) = fixed.tag {
            let value =
                super::super::case::case_value(&mut self.b, &tag, base, MemFlagsData::trusted());
            let done = self.b.create_block();
            if self.track_status {
                self.b.append_block_param(done, types::I8);
            }
            let incoming = self.failed;
            for (i, row) in drop.fields.iter().enumerate() {
                self.failed = incoming;
                let yes = self.b.create_block();
                let no = self.b.create_block();
                let test = self.b.ins().icmp_imm_s(IntCC::Equal, value, i as i64);
                self.b.ins().brif(test, yes, &[], no, &[]);
                self.b.switch_to_block(yes);
                for f in row {
                    let at = self.at(base, f.offset);
                    self.field(at, &f.ty)?;
                }
                let status = self.track_status.then_some(self.failed.into());
                self.b.ins().jump(done, status.as_slice());
                self.b.switch_to_block(no);
            }
            let status = self.track_status.then_some(incoming.into());
            self.b.ins().jump(done, status.as_slice());
            self.b.switch_to_block(done);
            if self.track_status {
                self.failed = self.b.block_params(done)[0];
            }
        } else {
            for f in &drop.fields[0] {
                let at = self.at(base, f.offset);
                self.field(at, &f.ty)?;
            }
        }
        Ok(())
    }
    pub(super) fn element_needs_drop(&self, e: &FieldTy) -> bool {
        match e {
            FieldTy::Inline(t) => self.tables.layouts[t.index()].drop.is_some(),
            FieldTy::Array(e, n) => *n != 0 && self.element_needs_drop(e),
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Fn(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::View(_)
            | FieldTy::Locator(_) => false,
            _ => true,
        }
    }
    pub(super) fn array(&mut self, base: Value, e: &FieldTy, len: Value) -> Result<()> {
        // Buffer ownership still requires its free/refund, but an element
        // without a drop operation needs no visit in an unoptimized loop.
        if !self.element_needs_drop(e) {
            return Ok(());
        }
        let head = self.b.create_block();
        let body = self.b.create_block();
        let done = self.b.create_block();
        self.b.append_block_param(head, types::I64);
        if self.track_status {
            self.b.append_block_param(head, types::I8);
            self.b.append_block_param(done, types::I8);
        }
        let zero = self.icon(0);
        self.jump_array_head(head, zero);
        self.b.switch_to_block(head);
        let i = self.b.block_params(head)[0];
        if self.track_status {
            self.failed = self.b.block_params(head)[1];
        }
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, i, len);
        let status = self.track_status.then_some(self.failed.into());
        self.b.ins().brif(more, body, &[], done, status.as_slice());
        self.b.switch_to_block(body);
        let stride = field_size(&self.tables.input.types, self.tables.layouts, e).0;
        let off = self.b.ins().imul_imm_s(i, stride as i64);
        let at = self.b.ins().iadd(base, off);
        self.field(at, e)?;
        let next = self.b.ins().iadd_imm_s(i, 1);
        self.jump_array_head(head, next);
        self.b.switch_to_block(done);
        if self.track_status {
            self.failed = self.b.block_params(done)[0];
        }
        Ok(())
    }

    fn jump_array_head(&mut self, head: ir::Block, index: Value) {
        let args = [index.into(), self.failed.into()];
        self.b
            .ins()
            .jump(head, &args[..1 + usize::from(self.track_status)]);
    }
}
