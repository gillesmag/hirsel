use super::*;

mod scalar;
mod walk;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn is_codec_projection(&self, f: usize) -> bool {
        let [parameter] = self.fd.params.as_slice() else {
            return false;
        };
        if self.fd.anchors != [0] || parameter.mode != Mode::View {
            return false;
        }
        let TyKind::Adt(d, _) = self.t.kind(parameter.ty) else {
            return false;
        };
        let owner = &self.p.decls[d.index()];
        let Some(via) = owner.codec().and_then(|c| c.via.as_ref()) else {
            return false;
        };
        if owner.path.0.package != self.fd.path.0.package || owner.at.module != self.at.module {
            return false;
        }
        let to = self.p.item(owner.at).tree.children(via.node)[1];
        matches!(self.p.target(owner.at, to), Some(Target::Definition(id))
            if matches!(self.p.by_definition[id.0 as usize], Some(Def::Fn(index)) if index as usize == f))
    }

    pub(in crate::body) fn direct_codec_projection(&self, body: NodeId) -> bool {
        let [statement] = self.kids(body) else {
            return false;
        };
        if self.kind(*statement) != NodeKind::ExpressionStatement {
            return false;
        }
        let view = self.kids(*statement)[0];
        if self.kind(view) != NodeKind::Unary || self.token_text(view) != "view" {
            return false;
        }
        let operand = self.kids(view)[0];
        let mut place = operand;
        while self.kind(place) == NodeKind::Projection {
            place = self.kids(place)[0];
        }
        self.kind(place) == NodeKind::Path
            && self.p.resolved(self.at, place).is_some_and(|u| {
                matches!(u.target, Target::Binder(_))
                    && (operand != place || u.projections.start < u.projections.end)
            })
    }

    /// A call of `std.codec.of` (SEM-10, EXPANSION 9.1) whose T is not a parameter: a
    /// call of T's codec maker, std's for a scalar, String, List, Map, Option or Result. At a type parameter it is None, and the call stays a
    /// call of `of`'s instance row, which substitution replaces by the instance's maker.
    pub(super) fn codec_of(
        &mut self,
        path: &DefPath,
        types: &[TyId],
        vals: &[Option<ValueId>],
        result: TyId,
        n: NodeId,
    ) -> Option<Option<ValueId>> {
        let mut ty = types[0];
        while let TyKind::Anchored(x, _) | TyKind::View(x) = *self.t.kind(ty) {
            ty = x;
        }
        if let TyKind::Param(_) = self.t.kind(ty) {
            return None;
        }
        if crate::decls::holds_vector(&self.p.decls, &self.t, ty) {
            self.gap(n, "the codec of this type is not built");
            return Some(None);
        }
        // A declared codec type's maker is the derived `<Name>$codec` at its arguments.
        if let TyKind::Adt(d, args) = self.t.kind(ty).clone()
            && let Some(maker) = self.p.decls[d.index()].codec().and_then(|c| c.maker)
        {
            return Some(self.emit_call(maker as usize, &args, vals, result, n));
        }
        // A core List, Map, Option or Result's maker is std's `of_list` (`of_bytes` at u8) and the rest at
        // its arguments, when theirs are built.
        if let TyKind::Adt(d, args) = self.t.kind(ty).clone()
            && let Some((maker, args)) = self.p.structural_codecs().maker(&self.t, d, &args)
        {
            if !self.codec_built(ty) {
                self.gap(n, "the codec of this type is not built");
                return Some(None);
            }
            return Some(self.emit_call(maker as usize, &args, vals, result, n));
        }
        // A tuple or inline array uses the structural maker on its type row.
        if let TyKind::Tuple(_) | TyKind::Array(..) = self.t.kind(ty) {
            let Some(row) = self.e.type_row(self.p, &mut self.t, ty) else {
                self.gap(n, "codec type layout is not built");
                return Some(None);
            };
            self.e.product_codec(self.p, &mut self.t, ty, row);
            let maker = self.e.module.types[row.index()].codec;
            return Some(match maker {
                Some(maker) if self.codec_built(ty) => self.call_maker(FuncId(maker.0), result, n),
                _ => {
                    self.gap(n, "the codec of this type is not built");
                    None
                }
            });
        }
        // A sibling read of `of` (`crate::SIBLING_READS`).
        let name = crate::decls::layout_name(&self.p.decls, &self.t, ty);
        let maker = templates::builtin_codec(&name).and_then(|maker| {
            let mut path = path.clone();
            path.0.name = maker.into();
            self.p.function_id(&path)
        });
        let Some(maker) = maker else {
            self.gap(n, "the codec of this type is not built");
            return Some(None);
        };
        Some(self.emit_call(maker, &[], vals, result, n))
    }

    /// Whether `of` at `ty` reaches a maker: a parameter's is its instance's; a tuple's,
    /// or a List, Map, Option or Result's, is built when its arguments' are; a declared
    /// codec type has its derived one.
    fn codec_built(&mut self, ty: TyId) -> bool {
        let mut ty = ty;
        while let TyKind::Anchored(x, _) | TyKind::View(x) = *self.t.kind(ty) {
            ty = x;
        }
        if crate::decls::holds_vector(&self.p.decls, &self.t, ty) {
            return false;
        }
        match self.t.kind(ty).clone() {
            TyKind::Param(_) => true,
            TyKind::Tuple(xs) => xs.into_iter().all(|x| self.codec_built(x)),
            TyKind::Array(x, _) => self.codec_built(x),
            TyKind::Adt(d, _)
                if self.p.decls[d.index()]
                    .codec()
                    .and_then(|c| c.maker)
                    .is_some() =>
            {
                true
            }
            TyKind::Adt(d, args) if self.p.structural_codecs().has(d) => {
                args.into_iter().all(|x| self.codec_built(x))
            }
            _ => {
                let name = crate::decls::layout_name(&self.p.decls, &self.t, ty);
                templates::builtin_codec(&name).is_some()
            }
        }
    }
    /// A call of the maker row `maker`, `() -> Codec[T]`, whose result has type `result`.
    pub(super) fn call_maker(&mut self, maker: FuncId, result: TyId, n: NodeId) -> Option<ValueId> {
        if !self.live() {
            return None;
        }
        let signature = self.e.module.functions[maker.index()].signature;
        let dest = self.e.module.signatures[signature.index()].dest?;
        let at = self.new_slot(PlaceTy::Declared(dest), n);
        let args = PoolRange::push(&mut self.b.pools.args, [Arg::Address(at)]);
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        self.b.calls.push(CallSite {
            callee: Callee::Direct(maker),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        let call = CallId(self.b.calls.len() as u32 - 1);
        self.inst(Inst::Call { call }, n);
        let p = self.pointer(at, n);
        self.temp(result, Some(p));
        Some(p)
    }
}
