use super::*;

impl<'c, 'a> Cx<'c, 'a, '_> {
    fn pattern_takes(&self, id: u32) -> bool {
        if id == 0 {
            return false;
        }
        if matches!(self.pat_head(id), Head::Bind(_, Mode::Take { .. })) {
            return true;
        }
        let fields = self.pat_fields(id);
        (0..fields.len)
            .any(|i| self.pattern_takes(self.patterns.fields[(fields.start + i) as usize]))
    }
    pub(super) fn chosen_pattern(&mut self, id: u32, mut subject: Subject, n: NodeId) -> Subject {
        if self.pattern_takes(id) && !subject.owned {
            if !subject.viewed
                && let Some(at) = subject.place
            {
                self.use_place(at, Use::Take, n);
                subject.owned = true;
            }
        }
        subject
    }

    pub(super) fn pattern_count(&self, pat: Pat) -> u32 {
        if pat.order.len == 0 {
            pat.fields.len
        } else {
            pat.order.len
        }
    }
    pub(super) fn pattern_index(&self, pat: Pat, at: u32) -> u32 {
        if pat.order.len == 0 {
            at
        } else {
            self.patterns.order[(pat.order.start + at) as usize]
        }
    }
    pub(super) fn destructure(
        &mut self,
        pat: Pat,
        case: Option<u32>,
        subject: Subject,
        mutable: bool,
    ) {
        if subject.place.is_none() {
            self.consume(subject.value, pat.site);
        }
        let mark = self.owner_mark();
        self.free_owner(subject.value, pat.ty, pat.site);
        let mut fields = vec![None; pat.fields.len as usize];
        let is_resource = matches!(
            self.rep(subject.ty),
            Ok(Rep::Place(r)) if self.e.is_resource(r)
        );
        let mut snapshotted = false;
        for i in (0..pat.fields.len).rev() {
            let child = self.patterns.fields[(pat.fields.start + i) as usize];
            if matches!(
                self.pat_head(child),
                Head::Any | Head::Range(..) | Head::String | Head::Bytes
            ) || self.pat_head(child) == Head::Or && !self.patterns.named.contains_key(&child)
            {
                let ty = self.pattern_field_ty(pat.ty, case, i as usize);
                if self.drop_id(ty).is_some() {
                    if snapshotted && let Some(case) = case {
                        self.assert_case(subject, case, pat.site);
                    }
                    let field = self.pattern_at(subject, case, i, ty, pat.site);
                    snapshotted |= is_resource;
                    self.temp(ty, field.value);
                }
                continue;
            }
            if snapshotted && let Some(case) = case {
                self.assert_case(subject, case, pat.site);
            }
            let c = self.pat(child);
            let field = self.pattern_at(subject, case, i, c.ty, pat.site);
            snapshotted |= is_resource;
            if !c.viewed
                && matches!(
                    c.head,
                    Head::Or | Head::Product(_) | Head::Bind(_, Mode::View | Mode::Take { .. })
                )
            {
                self.temp(c.ty, field.value);
            }
            fields[i as usize] = Some(field);
        }
        for at in 0..self.pattern_count(pat) {
            let i = self.pattern_index(pat, at);
            let child = self.patterns.fields[(pat.fields.start + i) as usize];
            let Some(field) = fields[i as usize] else {
                self.bind_refused(child);
                continue;
            };
            self.consume(field.value, pat.site);
            self.bind_pattern(child, field, mutable);
        }
        self.end_owners(mark, None, true, pat.site);
    }
}

impl Cx<'_, '_, '_> {
    pub(in crate::body) fn record_move_update(&mut self, n: NodeId) -> (TyId, Option<ValueId>) {
        let (&base, overrides) = self.kids(n).split_first().unwrap();
        let at = match self.place(base) {
            Ok(Some(at)) => at,
            Ok(None) => {
                self.refuse(
                    "OWN-6",
                    base,
                    "a record move-update needs a whole owned slot",
                );
                return (ERROR, None);
            }
            Err(()) => return (ERROR, None),
        };
        if at.place.len != 0 {
            self.refuse("OWN-14", base, "a record move-update consumes a whole slot");
            return (ERROR, None);
        }
        let ty = at.ty;
        if self.is_view(ty) || at.shared {
            self.refuse(
                "OWN-6",
                base,
                "a record move-update needs a whole owned slot",
            );
            return (ERROR, None);
        }
        let TyKind::Adt(d, args) = self.t.kind(self.bare(ty)) else {
            self.refuse("LANG-9", base, "a record move-update needs a record");
            return (ERROR, None);
        };
        let decl = &self.p.decls[d.index()];
        let fields = if let DeclBody::Record(fields) = &decl.body
            && decl.role.is_none()
        {
            fields
        } else {
            self.refuse("LANG-9", base, "a record move-update needs a record");
            return (ERROR, None);
        };
        if !self.p.representation_visible(self.at, decl) {
            self.refuse("PROG-2", n, decl.representation_refusal());
            return (ERROR, None);
        }
        let resource = decl.repr == Repr::Resource;
        if resource && decl.site.module != self.p.modules[self.at.module as usize].id {
            self.refuse(
                "OWN-14",
                base,
                "a resource is destructured only in its defining module",
            );
            return (ERROR, None);
        }
        if decl.repr == Repr::Region {
            self.refuse(
                "OWN-6",
                base,
                "a record move-update cannot consume a region value",
            );
            return (ERROR, None);
        }
        let args = args.clone();
        let Some(plan) = self.override_plan(n, fields, overrides) else {
            return (ERROR, None);
        };
        let field_types: Vec<_> = fields
            .iter()
            .map(|f| subst(&mut self.t, f.ty, &args))
            .collect();
        let mut replacements = vec![None; fields.len()];
        self.out.counts.uses += 1;
        self.need_live(at.place.slot, base);
        let reserved = self.freezes.len();
        self.freeze(at.place, Hold::Assign, base);
        for supplied in plan {
            let (t, value) = self.expr(supplied.operand, expect(field_types[supplied.field]));
            replacements[supplied.field] = Some((value, self.anchor_expression(supplied.operand)));
            if t == NEVER {
                self.unfreeze_at(reserved);
                return (NEVER, None);
            }
        }
        self.unfreeze_at(reserved);
        self.use_place(at, Use::Take, n);
        if !self.live() {
            return (ty, None);
        }
        let Some(Rep::Place(id)) = self.rep_at(ty, n) else {
            return (ty, None);
        };
        let Some(from) = self.place_ptr(at, n) else {
            return (ty, None);
        };
        let (to, result) = if resource {
            let result = self.snapshot(from, id, n);
            (self.pointer_address(result).unwrap(), Some(result))
        } else {
            (self.result_place(ty, id, n), None)
        };
        let source_anchors = if self.anchor_tracked(ty) {
            self.anchor_read(at)
        } else {
            0
        };
        let source = Subject {
            ty,
            value: result.or(Some(from)),
            anchors: source_anchors,
            place: None,
            address: None,
            owned: true,
            viewed: false,
            writable: false,
        };
        let mut result_anchors = source_anchors;
        let storage = self.fields_of(AddressBase::Address(to), id, n);
        let mut children = vec![None; fields.len()];
        let mut replaced = Vec::new();
        for (i, &field_ty) in field_types.iter().enumerate().rev() {
            let component = anchors::Component::Field(i as u32);
            let value = if let Some((replacement, anchors)) = replacements[i] {
                if self.drop_id(field_ty).is_some() {
                    let old = self.pattern_at(source, None, i as u32, field_ty, n);
                    replaced.push((field_ty, old.value));
                }
                result_anchors = self.anchors.replace(result_anchors, &[component], anchors);
                replacement
            } else if resource {
                continue;
            } else {
                self.pattern_at(source, None, i as u32, field_ty, n).value
            };
            children[i] = value;
            let Some(rep) = self.rep_at(field_ty, n) else {
                return (ty, None);
            };
            if let Some(place) = rep.stored() {
                let field = self.address(
                    AddressBase::Address(storage),
                    &[Step::Field(i as u32)],
                    place,
                    n,
                );
                self.install_typed(field, field_ty, rep, value, n);
            }
        }
        let result = result.unwrap_or_else(|| self.pointer(to, n));
        if result_anchors != 0 {
            self.anchors.values.insert(result, result_anchors);
        }
        for (i, &child) in children.iter().enumerate() {
            let component = anchors::Component::Field(i as u32);
            if !resource {
                self.descriptor_component(Some(result), component, child);
            } else if replacements[i].is_some() {
                self.replace_descriptor_component(result, component, child);
            }
        }
        self.temp(ty, Some(result));
        let mark = self.owner_mark();
        for (ty, value) in replaced {
            self.temp(ty, value);
        }
        self.end_owners(mark, None, true, n);
        (ty, Some(result))
    }
}
