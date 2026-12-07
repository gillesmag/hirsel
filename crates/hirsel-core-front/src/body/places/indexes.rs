use super::*;

impl Cx<'_, '_, '_> {
    /// LANG-21's closed index row, shared by named and temporary bases.
    pub(in crate::body) fn index_element(
        &mut self,
        collection: TyId,
        n: NodeId,
    ) -> Result<TyId, ()> {
        match self.t.kind(collection) {
            TyKind::Array(elem, _) => Ok(*elem),
            TyKind::Adt(d, args)
                if matches!(
                    self.p.decls[d.index()].role,
                    Some(Role::List | Role::FixedSpan)
                ) =>
            {
                Ok(args[0])
            }
            TyKind::Error => Err(()),
            _ => {
                let a = self.shown(collection);
                let required = "an array, list or fixed span";
                self.refuse_compared(
                    "LANG-21",
                    n,
                    a,
                    required,
                    "this type has no index operation",
                );
                Err(())
            }
        }
    }
    /// An index operand is a `u64` (LANG-11); one whose own type is `u8`, `u16` or
    /// `u32`, through parentheses, is zero-extended to it (LANG-21). No other type
    /// converts: a signed or other index is refused as any `u64` operand is.
    pub(in crate::body) fn index_operand(&mut self, mut e: NodeId) -> Option<ValueId> {
        while self.kind(e) == NodeKind::Group {
            e = self.kids(e)[0];
        }
        let u64_ty = scalar(Scalar::U64);
        if matches!(
            self.kind(e),
            NodeKind::Block | NodeKind::If | NodeKind::Match | NodeKind::Loop
        ) || !self.synthesises(e)
        {
            return self.expr(e, expect(u64_ty)).1;
        }
        let (t, v) = self.operand(e, expect(u64_ty));
        if !matches!(int_of(t), Some((false, 8 | 16 | 32))) {
            if t != NEVER {
                self.coerce(t, expect(u64_ty).unwrap(), e);
            }
            return v;
        }
        let operand = v?;
        if !self.live() {
            return None;
        }
        let result = self.value(Ty::Scalar(Scalar::U64));
        self.inst(
            Inst::Convert {
                result,
                flag: None,
                operand,
                mode: ConvertMode::Widen,
            },
            e,
        );
        Some(result)
    }
    /// A member access refused on a local that has the name of a visible module
    /// with that member: the local wins as the head of a dotted path (LANG-7),
    /// so the refusal says the module is shadowed and where the local is declared.
    pub(in crate::body) fn push_field_refusal(&mut self, mut r: Refusal, at: &At, member: &str) {
        self.name_shadowed_module(&mut r, at, member);
        self.push_refusal(r);
    }
    fn name_shadowed_module(&self, r: &mut Refusal, at: &At, member: &str) {
        if at.place.len != 0 {
            return;
        }
        let index = self.p.index;
        let from = self.p.modules[self.at.module as usize].id;
        let local = self.slot_name(at.place.slot);
        let Some(head) = index.symbols.find(local) else {
            return;
        };
        let Some(module) = index.qualified_module(from, [local]) else {
            return;
        };
        let Some(symbol) = index.symbols.find(member) else {
            return;
        };
        let hidden_module = index
            .members_named(
                from,
                module,
                symbol,
                hirsel_core_resolve::Namespace::Value,
                false,
            )
            .next()
            .or_else(|| {
                index
                    .members_named(
                        from,
                        module,
                        symbol,
                        hirsel_core_resolve::Namespace::Type,
                        true,
                    )
                    .next()
            })
            .map(|id| index.get(id).site.module)
            .or_else(|| index.qualified_module(from, [local, member]));
        let Some(hidden_module) = hidden_module else {
            return;
        };
        let (kind, reach) = if index.is_dependency_alias(from, head) {
            ("dependency alias", "dependency")
        } else {
            ("module", "module")
        };
        r.message = format!(
            "{}: the local `{local}` shadows the {kind} `{local}`, so `{local}.{member}` is a field of the local; rename the local to reach the {reach}",
            r.message
        );
        r.causal
            .push(Cause::declared(self.declared_at(at.place.slot)));
        r.causal.push(Cause::declared(hirsel_core_resolve::Site {
            module: hidden_module,
            source: None,
            item: u32::MAX,
            span: hirsel_core_syntax::Span::default(),
        }));
    }
    /// A moving place written where a `View` of its type is expected, as in
    /// `Some(name)` against an `Option[View[String]]`: no conversion makes the
    /// view (LANG-11), and moving the place is not what the reader meant, so one
    /// refusal asks for `view` instead of a move refusal beside a type refusal.
    pub(in crate::body) fn value_place(
        &mut self,
        n: NodeId,
        want: Option<Want>,
    ) -> Result<Option<At>, ()> {
        match self.place(n)? {
            Some(at) if self.place_wants_view(at, want, n) => Err(()),
            at => Ok(at),
        }
    }
    fn place_wants_view(&mut self, at: At, want: Option<Want>, n: NodeId) -> bool {
        let Some(w) = want.filter(|w| w.payload == 0) else {
            return false;
        };
        let fits = matches!(self.t.kind(w.ty), TyKind::View(x) if *x == at.ty
            && !crate::decls::stable_parameter(&self.p.decls, &self.t, at.ty, *x));
        // Only a view parameter: a field or element of a view already reads as one.
        let whole = at.place.len == 0 && self.var(at.place.slot).origin == Origin::ViewParam;
        if !fits || !whole || self.copies(at.ty) {
            return false;
        }
        let (a, b) = (self.shown(w.ty), self.shown(at.ty));
        let message = format!("expected `{a}`, found `{b}`: {VIEW_THE_PLACE}");
        self.refuse_compared_detail(
            "LANG-11",
            n,
            b,
            a,
            RefusalDetail::ViewRequiredBeforePlace,
            message,
        );
        true
    }

    pub(super) fn refuse_unavailable_slot(&mut self, s: u32, n: NodeId) {
        let v = self.var(s);
        let name = self.slot_name(s);
        let (rule, message, detail) = match v.avail {
            Avail::Live => return,
            Avail::Maybe => ("OWN-16", format!("`{name}` may have been moved"), None),
            Avail::Moved => (
                "OWN-5",
                format!("`{name}` was moved"),
                Some(RefusalDetail::MovedPlace {
                    place: name.to_owned(),
                }),
            ),
            Avail::Uninit => ("OWN-5", format!("`{name}` is not initialised"), None),
        };
        let cause = Cause {
            site: self.cause(v.at),
            role: match v.avail {
                Avail::Moved | Avail::Maybe => CausalRole::MovedHere,
                Avail::Uninit => CausalRole::DeclaredHere,
                Avail::Live => CausalRole::ConflictsHere,
            },
        };
        match detail {
            Some(detail) => {
                self.refuse_from_detail(rule, self.span(n), vec![cause], detail, message)
            }
            None => self.refuse_from(rule, self.span(n), vec![cause], message),
        }
        // Refused once; later uses are not refused again for it.
        self.set(s, Avail::Live, n);
    }
}
/// The end of the LANG-11 message whose fix writes `view` before the place.
pub const VIEW_THE_PLACE: &str = "write `view` before the place";
