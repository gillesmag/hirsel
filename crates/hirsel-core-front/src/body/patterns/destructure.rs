//! Owned destructuring (T3.7, FAIL-12): a pattern over an owned subject consumes it
//! and hands each owned field to its binding, its sub-pattern or its cleanup.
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
    /// The payload transfer of an owned destructure (OWN-14, OWN-15, T3.7): the bound
    /// parts are owners now, so the source is consumed whole and the omitted fields
    /// are dropped in declaration order.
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
    /// An owned subject is consumed before its parts are bound: each owned field the
    /// pattern holds (bound, destructured further, or omitted) is an owner until its
    /// binding or pattern takes it, and a destructured resource's block is one, freed
    /// last. The omitted fields are then cleaned in declaration order, so a field drop
    /// that fails (FAIL-12) cleans the fields after it and the block, never the
    /// subject or a part already taken (T3.7).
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
        // Begun last to first, so they are cleaned in declaration order.
        for i in (0..pat.fields.len).rev() {
            let child = self.patterns.fields[(pat.fields.start + i) as usize];
            // A literal tests the field without taking ownership of it.
            if matches!(
                self.pat_head(child),
                Head::Any | Head::Range(..) | Head::String | Head::Bytes
            ) || self.pat_head(child) == Head::Or && !self.patterns.named.contains_key(&child)
            {
                let ty = self.pattern_field_ty(pat.ty, case, i as usize);
                if self.drop_id(ty).is_some() {
                    let field = self.pattern_at(subject, case, i, ty, pat.site);
                    self.temp(ty, field.value);
                }
                continue;
            }
            let c = self.pat(child);
            let field = self.pattern_at(subject, case, i, c.ty, pat.site);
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
