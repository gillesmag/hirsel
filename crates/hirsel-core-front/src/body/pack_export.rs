use super::*;
#[path = "pack_activation.rs"]
mod activation;
#[path = "replay_adapter.rs"]
mod replay;
pub use activation::PackActivation;
pub(super) use activation::registration_types;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::RtOp;

pub struct PackExportMeta {
    pub adapter: FuncId,
    pub root: FuncId,
    pub adapter_symbol: String,
    pub entry_identity: ContentHash,
    pub descriptor_symbol: Option<String>,
    pub signature: ContentHash,
    pub spelling: Option<String>,
    pub waits: bool,
}

impl Emitter {
    pub fn closed_function(
        &mut self,
        program: &Program,
        types: &mut impl TyRead,
        path: &DefPath,
        arguments: &[TyId],
    ) -> Result<FuncId, &'static str> {
        let Some(f) = program.function_id(path) else {
            return Err("missing function declaration");
        };
        if program.fns[f].generics.len() != arguments.len() {
            return Err("unresolved generic arguments");
        }
        self.instance(program, types, f, arguments)
            .map(|(function, _)| function)
    }

    pub(super) fn pack_sig_row(&mut self, adapter_sig: Signature) -> SigId {
        let abi = scalar_abi::SignatureAbi {
            params: adapter_sig
                .params
                .iter()
                .map(|param| {
                    matches!(
                        param,
                        Param::Address {
                            loan: Loan::Take | Loan::View,
                            ..
                        }
                    )
                })
                .collect(),
            result: false,
            indirect: false,
        };
        self.sig_abi(adapter_sig, abi)
    }

    pub fn pack_export_signature(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        callable: TyId,
    ) -> Option<(Signature, ContentHash, bool)> {
        if !super::pack_witness::pack_outputs_admitted(p, t, callable, |_| false) {
            return None;
        }
        self.pack_signature(p, t, callable).ok()
    }

    pub fn replay_factory_digest(
        &mut self,
        p: &Program,
        callable: TyId,
    ) -> Result<ContentHash, super::pack_witness::PackWitnessError> {
        self.pack_signature(p, &mut Local::new(&p.types), callable)
            .map(|(_, digest, _)| digest)
    }

    fn pack_signature(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        callable: TyId,
    ) -> Result<(Signature, ContentHash, bool), super::pack_witness::PackWitnessError> {
        let TyKind::Fn(parameters, result, waits, Callable::Plain) = t.kind(callable).clone()
        else {
            return Err(super::pack_witness::PackWitnessError {
                ty: crate::identity::closed_type_text(&p.decls, t, callable),
                reason: super::pack_witness::PackWitnessReason::NotPlainCallable,
            });
        };
        let mut parts = Vec::with_capacity(parameters.len() + 2);
        for &(_, ty) in &parameters {
            parts.push(self.held_type_hash_checked(p, t, ty)?);
        }
        parts.push(self.held_type_hash_checked(p, t, result)?);
        let spelling = crate::identity::closed_type_text(&p.decls, t, callable)
            .ok_or_else(|| super::pack_witness::non_closed_error(&p.decls, t, None, callable))?;
        let adapter = self.pack_call_signature_checked(p, t, &parameters, result)?;
        parts.push(hirsel_core_ir::normal::abi_signature(
            &self.module,
            &adapter,
        ));
        let digest = ContentHash::of_parts(
            "hirsel.pack-export.v1",
            std::iter::once(spelling.as_bytes()).chain(parts.iter().map(|h| h.0.as_slice())),
        );
        Ok((adapter, digest, waits.waits))
    }

    pub(super) fn pack_call_signature(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        parameters: &[(Mode, TyId)],
        result: TyId,
    ) -> Option<Signature> {
        self.pack_call_signature_checked(p, t, parameters, result)
            .ok()
    }

    fn pack_call_signature_checked(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        parameters: &[(Mode, TyId)],
        result: TyId,
    ) -> Result<Signature, super::pack_witness::PackWitnessError> {
        let no_abi = |t: &mut _, ty| super::pack_witness::PackWitnessError {
            ty: crate::identity::closed_type_text(&p.decls, t, ty),
            reason: super::pack_witness::PackWitnessReason::NoAbiRepresentation,
        };
        let mut params = Vec::new();
        for &(mode, ty) in parameters {
            let rep = self.rep(p, t, ty).map_err(|_| no_abi(t, ty))?;
            match (mode, rep) {
                (Mode::Mut, Rep::Place(row)) => params.push(Param::Address {
                    place: scalar_abi::mut_place(&self.module.types, row),
                    loan: Loan::Mut,
                }),
                (Mode::Mut, _) => params.push(Param::Address {
                    place: self.mut_place(p, t, ty, rep).ok_or_else(|| no_abi(t, ty))?,
                    loan: Loan::Mut,
                }),
                (_, Rep::None) => {}
                (_, Rep::Scalar(value)) => {
                    params.push(carried_param(mode, value, &self.module.pointees))
                }
                (_, Rep::Place(row)) => match self.module.types[row.index()].carried {
                    Carried::Value(value) => {
                        params.push(carried_param(mode, value, &self.module.pointees))
                    }
                    Carried::Nothing => {}
                    Carried::Address => params.push(Param::Address {
                        place: PlaceTy::Declared(row),
                        loan: loan(mode),
                    }),
                },
            }
        }
        let dest = if self.rep(p, t, result).map_err(|_| no_abi(t, result))? == Rep::None {
            None
        } else {
            Some(
                self.type_row(p, t, result)
                    .ok_or_else(|| no_abi(t, result))?,
            )
        };
        let mut adapter = Signature::new(params, vec![], dest);
        adapter.never = result == NEVER;
        Ok(adapter)
    }

    pub fn emit_pack_export(
        &mut self,
        p: &Program,
        item: usize,
        args: &[TyId],
    ) -> Option<PackExportMeta> {
        let fd = &p.fns[item];
        if fd.generics.iter().any(|g| !g.region) && args.is_empty() {
            return None;
        }
        let mut t = Local::new(&p.types);
        let ty = if args.is_empty() {
            fd.callable
        } else {
            subst(&mut t, fd.callable, args)
        };
        if registration_types(p, &t, ty).is_some() {
            return None;
        }
        let (adapter_sig, signature, waits) = self.pack_export_signature(p, &mut t, ty)?;
        let spelling = crate::identity::closed_type_text(&p.decls, &t, ty);
        let (raw, _) = self.instance(p, &mut t, item, args).ok()?;
        let entry_identity = self.module.code_identity(raw);
        let key = &self.module.instances[self.module.functions[raw.index()].instance.index()];
        let identity_static = crate::identity::instance_identity(&p.decls, &t, fd, key, args)
            .and_then(|recipe| recipe.render(&[]))
            .map(|bytes| self.static_bytes(&bytes));
        let adapter = self.build_pack_export_adapter(
            p,
            &mut t,
            raw,
            item,
            args,
            ty,
            adapter_sig,
            identity_static,
        )?;
        let adapter_symbol = self.module.link_symbols()[adapter.index()].clone();
        let descriptor_symbol =
            identity_static.map(|_| self.module.descriptor_symbol(adapter, &adapter_symbol));
        Some(PackExportMeta {
            adapter,
            root: raw,
            adapter_symbol,
            entry_identity,
            descriptor_symbol,
            signature,
            spelling,
            waits,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn build_pack_export_adapter(
        &mut self,
        p: &Program,
        t: &mut impl TyRead,
        raw: FuncId,
        item: usize,
        args: &[TyId],
        ty: TyId,
        adapter_sig: Signature,
        descriptor_identity: Option<hirsel_core_ir::StaticId>,
    ) -> Option<FuncId> {
        let mut key =
            self.module.instances[self.module.functions[raw.index()].instance.index()].clone();
        key.definition.item_mut().name.push_str("$pack_export");
        if let Some(existing) = self.find_func(&key) {
            return Some(existing);
        }
        let TyKind::Fn(source_params, result, _, Callable::Plain) = t.kind(ty).clone() else {
            return None;
        };
        let sig_id = self.pack_sig_row(adapter_sig.clone());
        let row = self.add_function(key, adapter_sig.clone());
        self.module.functions[row.index()].pack_export = true;
        self.install_source_signature(row, sig_id);

        let raw_sig_id = self.module.functions[raw.index()].signature;
        let raw_sig = self.module.signatures[raw_sig_id.index()].clone();

        let mut body = Body::default();
        let mut entry_tys = Vec::with_capacity(adapter_sig.params.len() + 1);
        if let Some(dest) = adapter_sig.dest {
            entry_tys.push(self.decl_ptr(dest));
        }
        for p in &adapter_sig.params {
            entry_tys.push(p.word(|place| self.place_ptr(place)));
        }
        let mut entry_params = Vec::with_capacity(entry_tys.len());
        for vty in entry_tys {
            let v = ValueId(body.values.len() as u32);
            body.values.push(vty);
            entry_params.push(v);
        }
        let params_range = PoolRange::push(&mut body.pools.values, entry_params.iter().copied());
        body.blocks.push(Block {
            params: params_range,
            insts: PoolRange::EMPTY,
            anchor: None,
            decision: false,
        });
        body.terminators.push(Terminator::Unreachable);

        let push_inst = |body: &mut Body, inst: Inst| {
            body.insts.push(inst);
            body.inst_anchors.push(None);
        };
        let make_addr = |body: &mut Body, base: AddressBase, ty: PlaceTy| -> AddressId {
            let address = AddressId(body.addresses.len() as u32);
            body.addresses.push(AddressInfo {
                base,
                steps: PoolRange::EMPTY,
                ty,
            });
            push_inst(
                body,
                Inst::Address {
                    address,
                    fail: None,
                },
            );
            address
        };

        let mut call_args = Vec::with_capacity(raw_sig.params.len() + 1);
        if let Some(raw_dest) = raw_sig.dest {
            let dest_addr = make_addr(
                &mut body,
                AddressBase::Value(entry_params[0]),
                PlaceTy::Declared(raw_dest),
            );
            call_args.push(Arg::Address(dest_addr));
        }

        let mut entry_cursor = usize::from(adapter_sig.dest.is_some());
        let mut adapter_param_idx = 0usize;
        let mut raw_param_idx = 0usize;
        for (mode, pty) in source_params {
            let rep = self.rep(p, t, pty).ok()?;
            let in_adapter = match (mode, rep) {
                (Mode::Mut, _) => true,
                (_, Rep::None) => false,
                (_, Rep::Scalar(_)) => true,
                (_, Rep::Place(r)) => {
                    !matches!(self.module.types[r.index()].carried, Carried::Nothing)
                }
            };
            let in_raw = raw_param_idx < raw_sig.params.len()
                && match (mode, rep) {
                    (Mode::Mut, _) => true,
                    (_, Rep::None) => false,
                    (_, Rep::Scalar(_)) => true,
                    (_, Rep::Place(r)) => {
                        if matches!(self.module.types[r.index()].carried, Carried::Nothing) {
                            matches!(
                                raw_sig.params[raw_param_idx],
                                Param::Address {
                                    place: PlaceTy::Declared(d),
                                    ..
                                } if d == r
                            )
                        } else {
                            true
                        }
                    }
                };
            let adapter_val = if in_adapter {
                let v = entry_params[entry_cursor];
                entry_cursor += 1;
                adapter_param_idx += 1;
                Some(v)
            } else {
                None
            };
            if !in_raw {
                continue;
            }
            let raw_param = raw_sig.params[raw_param_idx];
            raw_param_idx += 1;
            match (adapter_val, raw_param) {
                (Some(v), Param::Value(_) | Param::Own(_) | Param::Borrow { .. }) => {
                    call_args.push(Arg::Value(v));
                }
                (Some(v), Param::Address { place, .. }) => {
                    let adapter_param = adapter_sig.params[adapter_param_idx - 1];
                    match adapter_param {
                        Param::Address { .. } => {
                            let addr = make_addr(&mut body, AddressBase::Value(v), place);
                            call_args.push(Arg::Address(addr));
                        }
                        Param::Value(_) | Param::Own(_) | Param::Borrow { .. } => {
                            let vty = adapter_param.word(|_| unreachable!("a value parameter"));
                            let slot = SlotId(body.slots.len() as u32);
                            body.slots.push(place);
                            let slot_addr = make_addr(&mut body, AddressBase::Slot(slot), place);
                            let val_addr = make_addr(
                                &mut body,
                                AddressBase::Address(slot_addr),
                                PlaceTy::Value(vty),
                            );
                            push_inst(
                                &mut body,
                                Inst::Store {
                                    address: val_addr,
                                    value: v,
                                },
                            );
                            call_args.push(Arg::Address(slot_addr));
                        }
                    }
                }
                (None, Param::Address { place, .. }) => {
                    let slot = SlotId(body.slots.len() as u32);
                    body.slots.push(place);
                    let slot_addr = make_addr(&mut body, AddressBase::Slot(slot), place);
                    call_args.push(Arg::Address(slot_addr));
                }
                (None, Param::Value(_) | Param::Own(_) | Param::Borrow { .. }) => return None,
            }
        }
        debug_assert_eq!(raw_param_idx, raw_sig.params.len());
        let _ = (item, args);

        let call_args_range = PoolRange::push(&mut body.pools.args, call_args.into_iter());
        let call_results_vec: Vec<ValueId> = raw_sig
            .results
            .iter()
            .map(|r| {
                let v = ValueId(body.values.len() as u32);
                body.values.push(r.ty());
                v
            })
            .collect();
        let call_results_range =
            PoolRange::push(&mut body.pools.values, call_results_vec.iter().copied());
        let call_id = CallId(body.calls.len() as u32);
        body.calls.push(CallSite {
            callee: Callee::Direct(raw),
            signature: raw_sig_id,
            args: call_args_range,
            results: call_results_range,
            fail: None,
            cold: false,
        });
        if let Some(identity) = descriptor_identity {
            let desc = ValueId(body.values.len() as u32);
            body.values.push(self.desc_ptr(sig_id));
            push_inst(
                &mut body,
                Inst::DescriptorRef {
                    result: desc,
                    function: row,
                    identity,
                    spawn: None,
                },
            );
        }
        push_inst(&mut body, Inst::Call { call: call_id });

        if result == NEVER {
            body.terminators[0] = Terminator::Unreachable;
        } else {
            if raw_sig.dest.is_none()
                && let (&[r], &[rval]) = (raw_sig.results.as_slice(), call_results_vec.as_slice())
                && let rty = r.ty()
                && adapter_sig.dest.is_some()
            {
                let dest_addr = make_addr(
                    &mut body,
                    AddressBase::Value(entry_params[0]),
                    PlaceTy::Value(rty),
                );
                push_inst(
                    &mut body,
                    Inst::Store {
                        address: dest_addr,
                        value: rval,
                    },
                );
            }
            body.terminators[0] = Terminator::Return(PoolRange::EMPTY);
        }
        body.blocks[0].insts = PoolRange::new(0, body.insts.len() as u32);
        self.module.functions[row.index()].body = Some(body);
        Some(row)
    }
}

impl Cx<'_, '_, '_> {
    pub(super) fn lower_code_bind(
        &mut self,
        item: usize,
        args: &[TyId],
        ty: TyId,
        result: TyId,
        private: bool,
        n: NodeId,
    ) -> Option<ValueId> {
        let dependent = args.iter().any(|&a| has_param(&self.t, a));
        let adapter_sig = if dependent || private {
            let TyKind::Fn(params, output, _, Callable::Plain) = self.t.kind(ty).clone() else {
                return None;
            };
            self.e
                .pack_call_signature(self.p, &mut self.t, &params, output)
        } else {
            self.e
                .pack_export_signature(self.p, &mut self.t, ty)
                .map(|(sig, _, _)| sig)
        };
        let Some(adapter_sig) = adapter_sig else {
            self.refuse(
                "PACK-14",
                n,
                "the operation requires a closed type with a compiled witness",
            );
            return None;
        };
        if !self.live() {
            return None;
        }
        let (raw, _) = match self.instance_row(item, args, n) {
            Ok(row) => row,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        let Some(recipe) = self.code_identity_recipe(item, raw, args) else {
            self.gap(n, "Code identity source is not built");
            return None;
        };
        let Some(adapter) = self.e.build_pack_export_adapter(
            self.p,
            &mut self.t,
            raw,
            item,
            args,
            ty,
            adapter_sig,
            None,
        ) else {
            self.gap(n, "PACK-15 typed export adapter is not built");
            return None;
        };
        let identity = if dependent {
            let mut child = Cx::new(self.p, self.definition, self.e);
            child.fd = std::borrow::Cow::Owned(self.fd.as_ref().clone());
            let mut template = child.take_template(adapter);
            template.descriptor_adapter = Some(raw);
            self.nested.insert(adapter, template);
            self.descriptor_recipes.functions.insert(adapter, recipe);
            self.e
                .static_bytes(&[hirsel_core_ids::CODE_IDENTITY_VERSION])
        } else {
            let bytes = recipe.render(&[]).expect("closed descriptor recipe");
            self.e.static_bytes(&bytes)
        };
        let adapter_sig_id = self.e.module.functions[adapter.index()].signature;
        let desc_ty = self.e.desc_ptr(adapter_sig_id);
        let descriptor = self.value(desc_ty);
        self.inst(
            Inst::DescriptorRef {
                result: descriptor,
                function: adapter,
                identity,
                spawn: None,
            },
            n,
        );
        if private {
            let word = self.value(Ty::Scalar(Scalar::U64));
            self.inst(
                Inst::Convert {
                    result: word,
                    flag: None,
                    operand: descriptor,
                    mode: ConvertMode::PtrToInt,
                },
                n,
            );
            let id = self.runtime_type(result, n)?;
            let to = self.new_slot(PlaceTy::Declared(id), n);
            self.runtime_store(to, &[Step::Field(0)], Ty::Scalar(Scalar::U64), word, n);
            let value = self.pointer(to, n);
            self.temp(result, Some(value));
            return Some(value);
        }
        let [handle, ..] = self.runtime_row(RtOp::CodeBind, &[Arg::Value(descriptor)], n)?;
        self.runtime_carrier(result, handle, n)
    }

    pub(super) fn lower_code_share(
        &mut self,
        code: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let handle = self.runtime_handle(code?, n);
        let [shared, ..] = self.runtime_row(RtOp::CodeShare, &[Arg::Value(handle)], n)?;
        self.runtime_carrier(result, shared, n)
    }

    pub(super) fn lower_code_slot(
        &mut self,
        callable: TyId,
        loader: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let Some((adapter_sig, _, _)) = self.e.pack_export_signature(self.p, &mut self.t, callable)
        else {
            self.refuse(
                "PACK-14",
                n,
                "the operation requires a closed type with a compiled witness",
            );
            return None;
        };
        if !self.live() {
            return None;
        }
        let sig_id = self.e.pack_sig_row(adapter_sig);
        let [slot, ..] = self.runtime_row_with_ret(
            RtOp::CodeSlotNew,
            &[Arg::Value(loader?)],
            None,
            Some(sig_id),
            n,
        )?;
        self.runtime_carrier(result, slot, n)
    }

    pub(super) fn lower_code_identity(
        &mut self,
        code: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let handle = self.runtime_handle(code?, n);
        let res_id = self.runtime_type(result, n)?;
        let to = self.result_slot(PlaceTy::Declared(res_id), n);
        let out_ptr = self.pointer(to, n);
        self.runtime_row(
            RtOp::CodeIdentity,
            &[Arg::Value(handle), Arg::Value(out_ptr)],
            n,
        )?;
        Some(out_ptr)
    }

    pub(super) fn lower_code_revision(
        &mut self,
        code: Option<ValueId>,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let TyKind::Adt(_, arguments) = self.t.kind(result).clone() else {
            self.gap(n, "code.revision result is not an Option");
            return None;
        };
        let payload = arguments[0];
        let handle = self.runtime_handle(code?, n);
        let payload_id = self.runtime_type(self.bare(payload), n)?;
        let rev = self.new_slot(PlaceTy::Declared(payload_id), n);
        let payload_ptr = self.pointer(rev, n);
        let res_id = self.runtime_type(result, n)?;
        let to = self.result_slot(PlaceTy::Declared(res_id), n);
        let [present, ..] = self.runtime_row(
            RtOp::CodeRevision,
            &[Arg::Value(handle), Arg::Value(payload_ptr)],
            n,
        )?;
        let is_some = self.runtime_compare(Ty::Scalar(Scalar::U8), present, 0, n)?;
        let none_block = self.new_block(&[]);
        let some_block = self.new_block(&[]);
        let join = self.new_block(&[]);
        self.runtime_branch(is_some, none_block, some_block, n);

        self.start(some_block);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 1,
            },
            n,
        );
        let payload_addr =
            self.runtime_field(to, &[Step::CaseField { case: 1, field: 0 }], payload, n)?;
        self.inst(
            Inst::Copy {
                to: payload_addr,
                from: rev,
                len: hirsel_core_ir::CopyLen::Whole,
                transfer: Transfer::Move,
            },
            n,
        );
        self.jump(join, &[], n);

        self.start(none_block);
        self.inst(
            Inst::SetCase {
                address: to,
                case: 0,
            },
            n,
        );
        self.jump(join, &[], n);

        self.start(join);
        Some(self.pointer(to, n))
    }
}

impl Emitter {
    pub fn pack_selection(
        &mut self,
        p: &Program,
        item: usize,
        selection: &hirsel_core_ids::module_build::ExportSelection,
    ) -> Option<Vec<TyId>> {
        let fd = &p.fns[item];
        if fd.generics.is_empty() {
            return (selection.arguments.is_empty() && selection.dictionaries.is_empty())
                .then(Vec::new);
        }
        let order = crate::identity::type_parameter_order(&p.decls, &p.types, fd)?;
        if order.len() != selection.arguments.len()
            || fd.generics.iter().filter(|g| !g.region).count() != order.len()
        {
            return None;
        }
        let mut args = vec![UNIT; fd.generics.len()];
        for (slot, name) in order.into_iter().zip(&selection.arguments) {
            let mut matches = (0..p.types.len()).map(|i| TyId(i as u32)).filter(|&ty| {
                !has_param(&p.types, ty)
                    && !super::code_describe::names_region(&p.types, ty)
                    && crate::identity::closed_type_text(&p.decls, &p.types, ty)
                        .is_some_and(|text| &text == name)
            });
            args[slot as usize] = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
        }
        let mut c = Cx::new(p, item, self);
        let found = args.iter().copied().map(Some).collect::<Vec<_>>();
        let n = c.header;
        c.determined(item, &found, &mut vec![false; args.len()], n, n);
        if !c.out.refusals.is_empty() || c.out.resource_refusal.is_some() {
            return None;
        }
        let (raw, _) = c.instance_row(item, &args, n).ok()?;
        let identity = c.code_identity_recipe(item, raw, &args)?.render(&[])?;
        let checked = hirsel_core_ids::module_build::ExportSelection::from_descriptor(&identity)?;
        (checked == *selection).then_some(args)
    }
}
