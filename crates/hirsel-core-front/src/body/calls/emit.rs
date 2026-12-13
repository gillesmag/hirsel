use super::*;
use templates::dispatch::{ORDERED_SORT_INTEGER, STABLE_SORT_OWNING};

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn writes_nothing(&self, n: NodeId) -> bool {
        match self.kind(n) {
            NodeKind::Path | NodeKind::Literal | NodeKind::Unit => true,
            NodeKind::Unary if matches!(self.token_text(n), "mut" | "take") => false,
            NodeKind::Ascription => self.writes_nothing(self.kids(n)[0]),
            NodeKind::Group
            | NodeKind::Unary
            | NodeKind::Binary
            | NodeKind::Index
            | NodeKind::Projection
            | NodeKind::BytesArgument => self.kids(n).iter().all(|&k| self.writes_nothing(k)),
            _ => false,
        }
    }

    pub(super) fn viewed_place(&mut self, at: At, n: NodeId) -> Option<ValueId> {
        let shape = crate::layout::carried_shape(&self.p.decls, &self.t, self.bare(at.ty));
        if matches!(shape, Some(crate::layout::CarriedShape::Pointer)) {
            self.emit_place(at, n)
        } else {
            self.place_ptr(at, n)
        }
    }

    pub(in crate::body) fn emit_call(
        &mut self,
        f: usize,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        self.builtin_use(f, n);
        let g = &self.p.fns[f];
        let flags = self.p.fn_flags(f);
        let ordered_sort = flags & crate::FN_CORE_SORT_ORDERED_COMPARISON != 0;
        if ordered_sort && self.ordered_sort_integer_type(types[0])? {
            let Some(integer) = self
                .p
                .fns
                .iter()
                .position(|f| f.path.is_core(ORDERED_SORT_INTEGER))
            else {
                self.gap(n, "the integer sort body is missing from core");
                return None;
            };
            return self.emit_call(integer, types, vals, result, n);
        }
        let stable_sort = flags & crate::FN_CORE_SORT_STABLE != 0;
        if stable_sort && self.element_cleans(types[0])? {
            let Some(owning) = self
                .p
                .fns
                .iter()
                .position(|f| f.path.is_core(STABLE_SORT_OWNING))
            else {
                self.gap(n, "the owning stable sort body is missing from core");
                return None;
            };
            return self.emit_call(owning, types, vals, result, n);
        }
        if flags & crate::FN_CORE_STRING_FROM != 0
            && let Some(&(_, len)) = self
                .frame_string_copies
                .iter()
                .find(|&&(call, _)| call == n)
        {
            return self.frame_string_copy(vals[0]?, len, result, n);
        }
        let codec = flags & crate::FN_STD_CODEC_OF != 0;
        let ordered = flags & crate::FN_STD_KEY_CODEC_OF != 0;
        if ordered && !has_param(&self.t, types[0]) {
            let ty = types[0];
            self.e.ensure_ordered_codec(self.p, &mut self.t, ty);
            let Some(row) = self.e.type_row(self.p, &mut self.t, ty) else {
                self.gap(n, "ordered key type layout is not built");
                return None;
            };
            let Ok((signature, abi)) = self.e.signature_inst(self.p, &mut self.t, f, types) else {
                self.gap(n, "ordered key codec layout is not built");
                return None;
            };
            let signature = self.e.sig_abi(signature, abi);
            return match ordered_codec::maker(&mut self.e.module, &g.path, row, signature) {
                Ok(maker) => self.call_maker(maker, result, n),
                Err(_) => {
                    self.refuse("LANG-12", n, "the type has no ordered key codec");
                    None
                }
            };
        }
        if codec && let Some(value) = self.codec_of(&g.path, types, vals, result, n) {
            return value;
        }
        if flags & crate::FN_CORE_CLOSED != 0
            && let Some(i) = closed(&g.path)
        {
            self.runtime_row(hirsel_core_ir::RtOp::Closed(i), &[], n)?;
        }
        if let Some(value) = self.core_operation(f, types, vals, result, n) {
            return value;
        }
        if let Some(value) = self.core_value(f, types, vals, result, n) {
            return value;
        }
        let (func, signature) = match self.instance_row(f, types, n) {
            Ok(row) => row,
            Err(what) => {
                self.gap(n, what);
                return None;
            }
        };
        if !self.live() {
            return None;
        }
        if ordered_sort && let Some(call) = self.e.generic_calls.get_mut(&func) {
            call.operation = Some(CallOperation::OrderedSort);
        }
        if stable_sort && let Some(call) = self.e.generic_calls.get_mut(&func) {
            call.operation = Some(CallOperation::StableSort);
        }
        if codec || ordered {
            let Some(row) = self.e.type_row(self.p, &mut self.t, types[0]) else {
                self.gap(n, "codec type layout is not built");
                return None;
            };
            if let Some(call) = self.e.generic_calls.get_mut(&func) {
                call.operation = Some(if ordered {
                    CallOperation::KeyCodecOf(row)
                } else {
                    CallOperation::CodecOf(row)
                });
            }
        }
        if !g.generics.is_empty()
            && g.body.is_none()
            && flags & crate::FN_CORE != 0
            && hub_codec_body(&g.path).is_none()
        {
            self.gap(n, "this generic core operation is not built");
            return None;
        }
        let sig = &self.e.module.signatures[signature.index()];
        let (dest, result_ty) = (sig.dest, sig.results.first().map(|r| r.ty()));
        let all_carried =
            sig.params.len() == g.params.len() && g.drop_of.is_none() && g.clone_of.is_none();
        let source_call = self.kind(n) == NodeKind::Call
            && matches!(self.call_target(self.kids(n)[0]), Some(Target::Definition(id))
                if matches!(self.p.by_definition[id.0 as usize], Some(Def::Fn(source)) if source as usize == f));
        let dest = dest.map(|id| {
            if source_call {
                self.result_place(result, id, n)
            } else {
                self.new_slot(PlaceTy::Declared(id), n)
            }
        });
        let witnesses = self.call_region_witnesses(g, types, n)?;
        let start = self.b.pools.args.len();
        self.b.pools.args.extend(dest.map(Arg::Address));
        for (i, p) in g.params.iter().enumerate() {
            if p.mode == Mode::Take {
                self.consume(vals[i], n);
            }
            let place = if all_carried {
                match self.e.module.signatures[signature.index()].params[i] {
                    Param::Value(_) | Param::Own(_) | Param::Borrow { .. } => None,
                    Param::Address { place, .. } => Some(place),
                }
            } else {
                let ty = subst(&mut self.t, p.ty, types);
                let rep = match self.rep(ty) {
                    Ok(Rep::None) if p.mode != Mode::Mut => continue,
                    Ok(rep) => rep,
                    Err(what) => {
                        self.gap(n, what);
                        return None;
                    }
                };
                match rep {
                    Rep::Scalar(Ty::Ptr(pt))
                        if matches!(self.e.module.pointees[pt.index()], Pointee::Writer(_)) =>
                    {
                        None
                    }
                    _ if p.mode == Mode::Mut => {
                        Some(self.e.mut_place(self.p, &mut self.t, ty, rep)?)
                    }
                    Rep::Place(id) => Some(PlaceTy::Declared(id)),
                    _ => None,
                }
            };
            let v = vals[i].expect("a live call has every carried argument value");
            let arg = match place {
                Some(place) => Arg::Address(self.address(AddressBase::Value(v), &[], place, n)),
                None => Arg::Value(v),
            };
            self.b.pools.args.push(arg);
        }
        self.b
            .pools
            .args
            .extend(witnesses.into_iter().map(Arg::Value));
        let args = PoolRange::new(start as u32, (self.b.pools.args.len() - start) as u32);
        let first = result_ty.map(|t| self.value(t));
        let results = PoolRange::push(&mut self.b.pools.values, first);
        let fail = self.fail_to(n);
        let cold = self.p.fns[f].cold;
        self.b.calls.push(CallSite {
            callee: Callee::Direct(func),
            signature,
            args,
            results,
            fail,
            cold,
        });
        let call = CallId(self.b.calls.len() as u32 - 1);
        self.inst(Inst::Call { call }, n);
        if let Some(release) = self.p.foreign_release_for(f) {
            let (function, _) = match self.instance_row(release, &[], n) {
                Ok(row) => row,
                Err(what) => {
                    self.gap(n, what);
                    return None;
                }
            };
            let fn_sig = self.e.module.functions[function.index()].signature;
            let fn_ty = self.e.fn_ptr(fn_sig);
            let result = self.value(fn_ty);
            self.inst(Inst::FunctionRef { result, function }, n);
        }
        if result == NEVER {
            self.end(Terminator::Unreachable, Some(n));
            return None;
        }
        match dest {
            Some(a) => {
                let p = self.pointer(a, n);
                self.temp(result, Some(p));
                Some(p)
            }
            None => first,
        }
    }
}
