use super::*;

mod scalar;
mod walk;

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn is_codec_projection(&self, f: usize) -> bool {
        let function = &self.p.fns[f];
        let [parameter] = function.params.as_slice() else {
            return false;
        };
        if function.anchors != [0] || parameter.mode != Mode::View {
            return false;
        }
        let TyKind::Adt(d, _) = self.t.kind(parameter.ty) else {
            return false;
        };
        let owner = &self.p.decls[d.index()];
        let Some(via) = owner.codec().and_then(|c| c.via.as_ref()) else {
            return false;
        };
        if owner.at.module != function.at.module {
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
            && self.resolved(place).is_some_and(|u| {
                matches!(u.target, Target::Binder(_))
                    && (operand != place || u.projections.start < u.projections.end)
            })
    }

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
        if let TyKind::Adt(d, args) = self.t.kind(ty).clone()
            && let Some(maker) = self.p.decls[d.index()].codec().and_then(|c| c.maker)
        {
            return Some(self.emit_call(maker as usize, &args, vals, result, n));
        }
        if let TyKind::Adt(d, args) = self.t.kind(ty).clone()
            && let Some((maker, args)) = self.p.structural_codecs().maker(&self.t, d, &args)
        {
            if !self.codec_built(ty) {
                self.gap(n, "the codec of this type is not built");
                return Some(None);
            }
            return Some(self.emit_call(maker as usize, &args, vals, result, n));
        }
        if let TyKind::Tuple(_) | TyKind::Array(..) | TyKind::Vector(_) = self.t.kind(ty) {
            let Some(row) = self.e.type_row(self.p, &mut self.t, ty) else {
                self.gap(n, "codec type layout is not built");
                return Some(None);
            };
            self.e.ensure_codec(self.p, &mut self.t, ty);
            let maker = self.e.module.types[row.index()].codec;
            return Some(match maker {
                Some(maker) if self.codec_built(ty) => self.call_maker(FuncId(maker.0), result, n),
                _ => {
                    self.gap(n, "the codec of this type is not built");
                    None
                }
            });
        }
        let name = crate::decls::layout_name(&self.p.decls, &self.t, ty);
        let maker = templates::builtin_codec(&name).and_then(|maker| {
            let mut path = path.clone();
            path.item_mut().name = maker.into();
            self.p.function_id(&path)
        });
        let Some(maker) = maker else {
            self.gap(n, "the codec of this type is not built");
            return Some(None);
        };
        Some(self.emit_call(maker, &[], vals, result, n))
    }

    fn codec_built(&mut self, ty: TyId) -> bool {
        let mut ty = ty;
        while let TyKind::Anchored(x, _) | TyKind::View(x) = *self.t.kind(ty) {
            ty = x;
        }
        match self.t.kind(ty).clone() {
            TyKind::Param(_) | TyKind::Vector(_) => true,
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

pub(in crate::body) fn is_codec_of(path: &DefPath) -> bool {
    path.0.name == "of" && path.0.package.name == "std" && path.0.modules == ["codec"]
}
