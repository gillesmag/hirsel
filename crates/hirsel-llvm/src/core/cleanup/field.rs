use super::*;

impl FunctionEmitter<'_> {
    pub(super) fn clean_field(
        &mut self,
        field: &FieldTy,
        p: &Value,
        status: Option<&Value>,
    ) -> Result<()> {
        let site = self.site_word();
        let failed = match field {
            FieldTy::Inline(t) => Some(self.call(
                &drop_signature(),
                &Value::global(format!("core_drop_{}", t.0)),
                &[p.clone(), site],
                &CallAttrs::default(),
            )),
            // LANG-19: a block that owns more is released by the constant-stack
            // drain; a box of a resource from the descriptor of its pointer.
            FieldTy::Box(t) if self.items.direct.contains(&t.index()) => {
                let block = self.load(&Type::Ptr, p, 1);
                self.direct_box(&block, *t, &int(0));
                None
            }
            FieldTy::Box(t)
                if !hirsel_core_layout::terminal(&self.module.types, self.recipes, field) =>
            {
                let block = self.load(&Type::Ptr, p, 1);
                Some(self.runtime_bool(
                    hirsel_core_release,
                    &[
                        ptr(CONTEXT),
                        ptr(block),
                        ptr(Value::global(format!("core_fixed_own_{}", t.0))),
                        word(site),
                    ],
                    &CallAttrs::default(),
                ))
            }
            FieldTy::Box(t) => {
                let block = self.load(&Type::Ptr, p, 1);
                let failed = self.call(
                    &drop_signature(),
                    &Value::global(format!("core_drop_{}", t.0)),
                    &[block.clone(), site],
                    &CallAttrs::default(),
                );
                let logical = self.recipes[t.index()].logical_size.unwrap();
                let charge = hirsel_core_layout::charge::boxed(logical).unwrap();
                self.free_block(&block, &int(charge));
                Some(failed)
            }
            FieldTy::Array(e, n) => {
                let i64 = Type::I64;
                let stride = field_size(&self.module.types, self.recipes, e).0;
                let index = self.temp(Type::I64);
                self.store(&i64, &int(0), &index, 0);
                let label = self.counter();
                let head = Label::new("array_head", label);
                let body = Label::new("array_body", label);
                let done = Label::new("array_done", label);
                self.br(head);
                self.block(head);
                let i = self.load(&i64, &index, 0);
                let more = self.cmp(Predicate::Ult, &i64, &i, &int(*n));
                self.cond(&more, body, done);
                self.block(body);
                let off = self.bin(Binary::Mul, &i64, &i, &int(stride));
                let element = self.offset_by(p, &off);
                self.clean_field(e, &element, status)?;
                let next = self.bin(Binary::Add, &i64, &i, &int(1));
                self.store(&i64, &next, &index, 0);
                self.br(head);
                self.block(done);
                None
            }
            FieldTy::Seq(_) | FieldTy::Columns(_) | FieldTy::Map(_, _) => {
                self.release_collection(field, p)?
            }
            FieldTy::FrozenBytes => {
                self.runtime_void(
                    hirsel_core_drop_frozen_bytes,
                    &[ptr(CONTEXT), ptr(p.clone())],
                );
                None
            }
            FieldTy::OwnFn(_) => {
                let at = self.offset(p, 8);
                let environment = self.load(&Type::Ptr, &at, 1);
                let allocated = self.cmp(Predicate::Ne, &Type::Ptr, &environment, &Value::Null);
                let label = self.counter();
                let drop = Label::new("closure_drop", label);
                let done = Label::new("closure_done", label);
                self.cond(&allocated, drop, done);
                self.block(drop);
                // LANG-19: the environment is a drained block; word 0 names
                // its fixed descriptor.
                let descriptor = self.load(&Type::Ptr, &environment, 8);
                let failed = self.runtime_bool(
                    hirsel_core_release,
                    &[ptr(CONTEXT), ptr(environment), ptr(descriptor), word(site)],
                    &CallAttrs::default(),
                );
                self.merge_drop_status(status, failed);
                self.br(done);
                self.block(done);
                None
            }
            FieldTy::Rc(t) | FieldTy::Arc(t) => {
                let node = self.load(&Type::Ptr, p, 1);
                self.release_node(&node, *t, matches!(field, FieldTy::Arc(_)))?;
                None
            }
            FieldTy::Shared(_) => {
                let node = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_shared_release, &[ptr(CONTEXT), ptr(node)]);
                None
            }
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Ptr(_)
            | FieldTy::Descriptor(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Fn(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::View(_)
            | FieldTy::Locator(_) => None,
            FieldTy::Handle(
                h @ (hirsel_core_layout::Handle::HostFile
                | hirsel_core_layout::Handle::Socket
                | hirsel_core_layout::Handle::Secret
                | hirsel_core_layout::Handle::Media),
            ) => {
                let handle = self.load(&Type::I64, p, 1);
                let name = hirsel_core_ir::host_drop_symbol(*h).expect("a context-owned handle");
                self.runtime_void(name, &[ptr(CONTEXT), word(handle)]);
                None
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Flow) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_flow_drop, &[ptr(handle)]);
                None
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Causes) => {
                let chain = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_causes_drop, &[ptr(chain)]);
                None
            }
            FieldTy::Handle(
                h @ (hirsel_core_layout::Handle::Held
                | hirsel_core_layout::Handle::Task
                | hirsel_core_layout::Handle::Receiver),
            ) => {
                let handle = self.load(&Type::Ptr, p, 1);
                let name = holder_drop_symbol(*h);
                Some(
                    self.native_call(
                        name,
                        &[Ty::Scalar(Scalar::U8)],
                        &[ptr(CONTEXT), ptr(handle)],
                    )
                    .remove(0),
                )
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Sender) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_sender_drop, &[ptr(handle)]);
                None
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Latest) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_latest_drop, &[ptr(CONTEXT), ptr(handle)]);
                None
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Client) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_client_drop, &[ptr(CONTEXT), ptr(handle)]);
                None
            }
            // CONC-17: the drop seals and waits shielded in place, so it
            // cannot fail.
            FieldTy::Handle(hirsel_core_layout::Handle::Inbox) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.native_call(
                    hirsel_core_inbox_drop,
                    &[Ty::Scalar(Scalar::U8)],
                    &[ptr(CONTEXT), ptr(handle)],
                );
                None
            }
            FieldTy::Handle(hirsel_core_layout::Handle::Capability) => None,
            FieldTy::Code(_) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_code_drop, &[ptr(handle)]);
                None
            }
            FieldTy::CodeSlot(_) => {
                let handle = self.load(&Type::Ptr, p, 1);
                self.runtime_void(hirsel_core_code_slot_drop, &[ptr(handle)]);
                None
            }
            other => return Err(Error::Unsupported(format!("drop field {other:?}"))),
        };
        if let Some(failed) = failed {
            self.merge_drop_status(status, failed);
        }
        Ok(())
    }

    fn merge_drop_status(&mut self, status: Option<&Value>, failed: Value) {
        if let Some(status) = status {
            let old = self.load(&Type::I8, status, 0);
            let both = self.bin(Binary::Or, &Type::I8, &old, &failed);
            self.store(&Type::I8, &both, status, 0);
        }
    }
}
