use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn emit_callback(&self, a: NodeId) -> Option<(usize, NodeId, NodeId)> {
        if self.kind(a) != NodeKind::Call {
            return None;
        }
        let &[head, callback] = self.kids(a) else {
            return None;
        };
        let f = self.named_callee(head)?;
        self.is_emit(f).then_some((f, head, callback))
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn literal_parts(
        &mut self,
        a: NodeId,
        d: DeclId,
    ) -> Option<(
        Option<u32>,
        &'c [crate::decls::FieldDecl],
        bool,
        &'c [NodeId],
    )> {
        let p: &'c Program<'a> = self.p;
        let (callee, args): (NodeId, &'c [NodeId]) = match self.kind(a) {
            NodeKind::Call => {
                let c: &'c [NodeId] = self.kids(a);
                (c[0], &c[1..])
            }
            NodeKind::Path => (a, &[]),
            _ => return None,
        };
        if self.kind(callee) != NodeKind::Path {
            return None;
        }
        let decl = &p.decls[d.index()];
        match p.target(self.at, callee)? {
            Target::ContextualConstructor { name, module } => {
                let source = &p.modules[self.at.module as usize];
                let from = source.id;
                let tests = p.index.is_test_source(source.source);
                if module.is_some()
                    && !p
                        .index
                        .constructor_candidates(from, *name, *module, tests)
                        .any(|id| p.by_definition[id.0 as usize] == Some(Def::Type(d)))
                {
                    return None;
                }
                self.out.constructor_types.insert(decl.path.clone());
                let text = p.index.symbols.text(*name);
                match &decl.body {
                    DeclBody::Variant(cs) => {
                        let i = cs.iter().position(|c| c.name == text)?;
                        Some((Some(i as u32), &cs[i].fields, cs[i].labelled, args))
                    }
                    DeclBody::Record(fs) if decl.path.0.name == text => {
                        Some((None, fs, true, args))
                    }
                    _ => None,
                }
            }
            Target::Definition(id) => match (p.by_definition[id.0 as usize].as_ref(), &decl.body) {
                (Some(Def::Type(x)), DeclBody::Record(fs)) if *x == d && !args.is_empty() => {
                    Some((None, fs, true, args))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

impl<'c, 'a> Cx<'c, 'a, '_> {
    pub(super) fn copy_in(
        &mut self,
        region: ValueId,
        s: ValueId,
        result: TyId,
        n: NodeId,
    ) -> Option<ValueId> {
        let output = self.place_row(result, "Text requires a locator place", n)?;
        let Some(Pointee::Place(PlaceTy::Declared(input))) =
            self.e.pointee_of(self.b.values[s.index()]).cloned()
        else {
            return None;
        };
        let to = self.new_slot(PlaceTy::Declared(output), n);
        let source = self.address(AddressBase::Value(s), &[], PlaceTy::Declared(input), n);
        self.copy_to_region(
            region,
            source,
            output,
            to,
            hirsel_core_ir::RtOp::TextCopyIn { input, output },
            n,
        )
    }

    pub(super) fn copy_to_region(
        &mut self,
        region: ValueId,
        source: AddressId,
        output: TypeId,
        to: AddressId,
        op: hirsel_core_ir::RtOp,
        n: NodeId,
    ) -> Option<ValueId> {
        let Ty::Ptr(region_type) = self.b.values[region.index()] else {
            return None;
        };
        let signature = self.e.sig(Signature {
            params: vec![
                Param::Borrow {
                    pt: region_type,
                    loan: Loan::View,
                },
                Param::Address {
                    place: self.b.addresses[source.index()].ty,
                    loan: Loan::View,
                },
            ],
            dest: Some(output),
            results: vec![],
            anchors: vec![Kept {
                into: Held::Result,
                from: hirsel_core_ir::KeptFrom::Region(0),
                fields: vec![],
            }],
            never: false,
        });
        let args = PoolRange::push(
            &mut self.b.pools.args,
            [Arg::Address(to), Arg::Value(region), Arg::Address(source)],
        );
        let results = PoolRange::push(&mut self.b.pools.values, []);
        let fail = self.fail_to(n);
        let call = CallId(self.b.calls.len() as u32);
        self.b.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail,
            cold: false,
        });
        self.inst(Inst::Call { call }, n);
        Some(self.pointer(to, n))
    }
}
