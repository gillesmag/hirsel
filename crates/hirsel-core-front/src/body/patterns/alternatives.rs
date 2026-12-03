//! Named alternatives share the same local slots. A selection records its first
//! match so a successful guard commits the projections it actually inspected.
use super::*;
use hirsel_core_ir::SwitchArm;

struct JoinedBinding {
    slot: u32,
    initial: Option<Var>,
    selected: Option<Var>,
    descriptor: Option<u32>,
    anchors: anchors::Fact,
    loans: Vec<(Place, anchors::Fact)>,
}

impl Cx<'_, '_, '_> {
    fn binder_patterns(&self, id: u32, names: &mut Vec<(u32, Pat)>) {
        if let Head::Bind(slot, _) = self.pat_head(id) {
            names.push((slot, self.pat(id)));
            return;
        }
        let fields = self.pat_fields(id).get(&self.patterns.fields).unwrap();
        if self.pat_head(id) == Head::Or {
            self.binder_patterns(fields[0], names);
        } else {
            for &child in fields {
                self.binder_patterns(child, names);
            }
        }
    }

    pub(super) fn alternative_pattern(
        &mut self,
        n: NodeId,
        ty: TyId,
        fields: PoolRange<u32>,
    ) -> u32 {
        let mut first = Vec::new();
        self.binder_patterns(self.patterns.fields[fields.start as usize], &mut first);
        first.sort_unstable_by_key(|&(b, _)| b);
        for i in 1..fields.len {
            let alt = self.patterns.fields[(fields.start + i) as usize];
            let mut other = Vec::new();
            self.binder_patterns(alt, &mut other);
            other.sort_unstable_by_key(|&(b, _)| b);
            if first.len() != other.len() {
                return self.refused_pattern(n);
            }
            for (&(slot, a), (b, p)) in first.iter().zip(other) {
                if slot != b || p.ty == ERROR || a.ty == ERROR {
                    return self.refused_pattern(n);
                }
                if a.ty != p.ty {
                    let actual = self.shown(p.ty);
                    let expected = self.shown(a.ty);
                    self.refuse_compared(
                        "LANG-17",
                        p.site,
                        actual,
                        expected,
                        "an or-pattern binding must have the same type in each alternative",
                    );
                    return self.refused_pattern(n);
                }
            }
        }
        let id = self.pat_push(n, ty, Head::Or, fields);
        if !first.is_empty() {
            self.patterns
                .named
                .insert(id, first.into_iter().map(|(slot, _)| slot).collect());
        }
        id
    }

    pub(super) fn whole_mut(&self, id: u32) -> bool {
        match self.pat_head(id) {
            Head::Bind(_, Mode::Mut) => true,
            Head::Or => self
                .pat_fields(id)
                .get(&self.patterns.fields)
                .unwrap()
                .iter()
                .any(|&a| self.whole_mut(a)),
            _ => false,
        }
    }

    pub(super) fn has_choice(&self, id: u32) -> bool {
        self.patterns.named.contains_key(&id)
            || self
                .pat_fields(id)
                .get(&self.patterns.fields)
                .unwrap()
                .iter()
                .any(|&a| self.has_choice(a))
    }

    pub(super) fn bind_alternative(&mut self, id: u32, subject: Subject, mutable: bool) {
        let pat = self.pat(id);
        if self.live() && !self.patterns.choices.contains_key(&id) {
            // Irrefutable lets and target-selected constant arms can bypass arm tests.
            self.pattern_tests(id, subject, None);
        }
        let choice = self
            .patterns
            .choices
            .get(&id)
            .copied()
            .filter(|_| self.live())
            .map(|address| self.read_bits(address, Ty::Scalar(Scalar::U32), pat.site));
        if subject.owned && !subject.viewed {
            self.consume(subject.value, pat.site);
        }

        let mut bindings: Vec<_> = self.patterns.named[&id]
            .iter()
            .map(|&slot| JoinedBinding {
                slot,
                initial: self.vars[slot as usize],
                selected: None,
                descriptor: None,
                anchors: 0,
                loans: Vec::new(),
            })
            .collect();
        let scope = self.scope_slots.len();
        let holds = self.freezes.len();
        let mark = self.log.len();
        let owners = self.owner_mark();
        let mut arm_holds = Vec::new();
        let mut join = None;
        // Dispatch on the saved selection without charging a second pattern decision.
        let entries = choice.map(|value| {
            let entries: Vec<_> = (0..pat.fields.len).map(|_| self.new_block(&[])).collect();
            let (last, rest) = entries.split_last().unwrap();
            let cases: Vec<_> = rest
                .iter()
                .enumerate()
                .map(|(i, &block)| SwitchArm {
                    value: i as u64,
                    edge: self.edge(block, &[]),
                })
                .collect();
            let arms = PoolRange::push(&mut self.b.pools.arms, cases);
            let otherwise = self.edge(*last, &[]);
            self.end(
                Terminator::Switch {
                    value,
                    arms,
                    otherwise,
                },
                Some(pat.site),
            );
            entries
        });
        for i in 0..pat.fields.len {
            if let Some(entries) = &entries {
                self.start(entries[i as usize]);
            }
            let alt = self.patterns.fields[(pat.fields.start + i) as usize];
            self.bind_pattern(alt, subject, mutable);
            let mut args = Vec::new();
            for binding in &mut bindings {
                let v = self.var(binding.slot);
                if binding.selected.is_some_and(|previous| {
                    previous.ty != v.ty && previous.ty != ERROR && v.ty != ERROR
                }) {
                    self.refuse(
                        "LANG-17",
                        self.pat(alt).site,
                        "an or-pattern binding must have the same type in each alternative",
                    );
                }
                binding.selected = Some(v);
                binding.anchors = self.anchors.union(binding.anchors, v.anchors);
                binding
                    .loans
                    .extend_from_slice(v.lent.get(&self.patterns.loans).unwrap());
                binding.descriptor = self.union_descriptor(
                    binding.descriptor,
                    self.descriptors.slots.get(&binding.slot).copied(),
                );
                if self.live() {
                    let value = match v.binding {
                        Binding::Value(value) => value,
                        Binding::Slot(address) => address.map(|a| self.pointer(a, pat.site)),
                    };
                    args.extend(value);
                }
            }
            if self.live() {
                let block = *join.get_or_insert_with(|| {
                    let types: Vec<_> = args.iter().map(|v| self.b.values[v.index()]).collect();
                    self.new_block(&types)
                });
                self.jump(block, &args, pat.site);
            }
            // Branch-local owners protect selected fields while omitted fields
            // are dropped. On success the join takes custody of the bound values.
            self.owners.truncate(owners);
            self.changed();
            arm_holds.extend_from_slice(&self.freezes[holds..]);
            self.unfreeze(holds, |_| None);
            self.undo(mark);
            self.scope_slots.truncate(scope);
            for b in &bindings {
                self.vars[b.slot as usize] = b.initial;
            }
        }
        let params = join
            .filter(|_| !self.broken)
            .map(|join| {
                self.start(join);
                self.block_params(join)
            })
            .unwrap_or_default();
        let mut params = params.into_iter();
        for b in bindings {
            let selected = b.selected.unwrap();
            let ty = selected.ty;
            let binding = match selected.binding {
                Binding::Value(Some(_)) => Binding::Value(params.next()),
                Binding::Slot(Some(a)) => Binding::Slot(params.next().map(|pointer| {
                    let place = self.b.addresses[a.index()].ty;
                    self.address(AddressBase::Value(pointer), &[], place, pat.site)
                })),
                empty => empty,
            };
            self.declare(b.slot, ty, binding, selected.origin, pat.site);
            if !self.patterns.rebind {
                self.scope_slots.push(b.slot);
            }
            self.set_slot_descriptor(b.slot, b.descriptor);
            if let Binding::Value(Some(v)) = binding
                && let Some(d) = b.descriptor
            {
                self.descriptors.values.insert(v, d);
            }
            if !b.loans.is_empty() {
                self.vars[b.slot as usize].as_mut().unwrap().lent =
                    PoolRange::push(&mut self.patterns.loans, b.loans);
                if self.anchor_tracked(ty) {
                    self.lend_anchors(b.slot, b.anchors);
                }
            } else {
                self.set_slot_anchors(b.slot, b.anchors);
            }
            self.own(b.slot, pat.site);
        }
        // Each branch checked its own simultaneous loans. Outside the choice a
        // direct access to the scrutinee must respect every possible projection.
        for f in arm_holds {
            self.vars[f.place.slot as usize].as_mut().unwrap().holds += 1;
            self.freezes.push(f);
        }
    }
}
