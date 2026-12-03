use super::*;
use templates::dispatch::{ORDERED_SORT_COMPARISON, ORDERED_SORT_INTEGER, ordered_sort_integer};

impl<'c, 'a> Cx<'c, 'a, '_> {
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
        let ordered_sort =
            g.path.0.name == "sort_ordered_comparison" && g.path.is_core(ORDERED_SORT_COMPARISON);
        if ordered_sort && !has_param(&self.t, types[0]) {
            let ty = self.e.type_row(self.p, &mut self.t, types[0])?;
            if ordered_sort_integer(&self.e.module, ty) {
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
        }
        if g.path.is_core("string.from")
            && let Some(&(_, len)) = self
                .frame_string_copies
                .iter()
                .find(|&&(call, _)| call == n)
        {
            return self.frame_string_copy(vals[0]?, len, result, n);
        }
        let codec = is_codec_of(&g.path);
        let ordered = ordered_codec::is_key_of(&g.path);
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
        // LANG-20: a closed-list function without a body is marked at its call;
        // one with a body marks its entry (`run_row`).
        if g.body.is_none()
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
        if codec || ordered {
            // `of` at a type parameter P: the instance's P chooses the maker (9.1).
            if ordered {
                self.e.ensure_ordered_codec(self.p, &mut self.t, types[0]);
            } else {
                self.e.ensure_product_codec(self.p, &mut self.t, types[0]);
            }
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
        if !g.generics.is_empty() && g.body.is_none() && g.path.package_is("core", "1") {
            self.gap(n, "this generic core operation is not built");
            return None;
        }
        let sig = &self.e.module.signatures[signature.index()];
        let (dest, result_ty) = (sig.dest, sig.results.first().copied());
        // The source signature omits uncarried parameters. With no omissions,
        // it already supplies each argument's carriage in source order.
        let all_carried =
            sig.params.len() == g.params.len() && g.drop_of.is_none() && g.clone_of.is_none();
        // The destination is the first argument: a fresh place the result is written to.
        let source_call = self.kind(n) == NodeKind::Call
            && matches!(self.p.target(self.at, self.kids(n)[0]), Some(Target::Definition(id))
                if matches!(self.p.by_definition[id.0 as usize], Some(Def::Fn(source)) if source as usize == f));
        let dest = dest.map(|id| {
            if source_call {
                self.result_place(result, id, n)
            } else {
                self.new_slot(PlaceTy::Declared(id), n)
            }
        });
        let start = self.b.pools.args.len();
        self.b.pools.args.extend(dest.map(Arg::Address));
        for (i, p) in g.params.iter().enumerate() {
            if p.mode == Mode::Take {
                // A1 cleanup: the callee owns a taken argument from entry (T2.3).
                self.consume(vals[i], n);
            }
            let place = if all_carried {
                match self.e.module.signatures[signature.index()].params[i] {
                    Param::Value(_) => None,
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
                    _ if p.mode == Mode::Mut => {
                        Some(self.e.mut_place(self.p, &mut self.t, ty, rep)?)
                    }
                    Rep::Place(id) => Some(PlaceTy::Declared(id)),
                    _ => None,
                }
            };
            // A live call has a value for each carried source argument.
            let v = vals[i].expect("a live call has every carried argument value");
            let arg = match place {
                Some(place) => Arg::Address(self.address(AddressBase::Value(v), &[], place, n)),
                None => Arg::Value(v),
            };
            self.b.pools.args.push(arg);
        }
        let args = PoolRange::new(start as u32, (self.b.pools.args.len() - start) as u32);
        let first = result_ty.map(|t| self.value(t));
        let results = PoolRange::push(&mut self.b.pools.values, first);
        let fail = self.fail_to(n);
        // LANG-8: a call to a `cold fn` is a cold site.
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
            let result = self.value(Ty::Ptr);
            self.inst(Inst::FunctionRef { result, function }, n);
        }
        if result == NEVER {
            // The callee never returns normally; nothing follows the call (FORM v1a).
            self.end(Terminator::Unreachable, Some(n));
            return None;
        }
        match dest {
            Some(a) => {
                // A1 cleanup: an own result is a temporary until something takes it.
                let p = self.pointer(a, n);
                self.temp(result, Some(p));
                Some(p)
            }
            None => first,
        }
    }
}
