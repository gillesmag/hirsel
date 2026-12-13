use super::*;

pub(super) struct WriteOver<I> {
    pub(super) deep: Vec<I>,
    pub(super) cased: Vec<(u32, I)>,
}

impl<I> Default for WriteOver<I> {
    fn default() -> Self {
        Self {
            deep: Vec::new(),
            cased: Vec::new(),
        }
    }
}

impl WriteOver<Id> {
    pub(super) fn record(&mut self, o: &Pl, p: &Pl, id: Id, single_place: bool) {
        let Some(&(1, case, _)) = o.steps.get(p.steps.len()) else {
            push(&mut self.deep, id);
            return;
        };
        let seen = if single_place {
            self.cased
                .iter()
                .rev()
                .take_while(|(_, previous)| *previous == id)
                .any(|&(tag, _)| tag == case)
        } else {
            self.cased.contains(&(case, id))
        };
        if !seen {
            self.cased.push((case, id));
        }
    }
}

pub(super) fn extend(base: &Pl, steps: &[(u8, u32, u32)], cut: bool) -> Pl {
    let mut p = base.clone();
    if !p.cut {
        for &s in steps {
            if p.steps.len() >= DEEP {
                p.cut = true;
                break;
            }
            p.steps.push(s);
        }
        p.cut |= cut;
    }
    p
}

pub(super) fn inside(o: &Pl, p: &Pl) -> bool {
    o.root == p.root && overlap(o, p) && !encloses(o, p)
}
pub(super) fn freed(o: &Pl, p: &Pl) -> bool {
    inside(o, p)
        && o.steps
            .iter()
            .skip(p.steps.len())
            .any(|&(k, ..)| matches!(k, 6 | 7))
}
pub(super) fn encloses(o: &Pl, p: &Pl) -> bool {
    !o.cut && p.steps.len() > o.steps.len() && p.steps.starts_with(&o.steps)
}
pub(super) fn under(o: &Pl, p: &Pl) -> bool {
    o.root == p.root
        && o.steps.len() > p.steps.len()
        && o.steps.starts_with(&p.steps)
        && o.steps[p.steps.len()..]
            .iter()
            .any(|&(k, ..)| matches!(k, 1 | 6 | 7))
}
pub(super) fn behind(p: &Pl, t: &Pl) -> bool {
    p.root == t.root
        && !t.cut
        && p.steps.len() > t.steps.len()
        && p.steps.starts_with(&t.steps)
        && p.steps[t.steps.len()..]
            .iter()
            .any(|&(k, ..)| matches!(k, 6 | 7))
}
pub(super) fn behind_box(o: &Pl, p: &Pl) -> bool {
    box_barrier_pos(o, p).is_some()
}

pub(super) fn under_box(o: &Pl, p: &Pl) -> bool {
    let Some(pos) = box_barrier_pos(o, p) else {
        return false;
    };
    o.steps[pos + 1..]
        .iter()
        .any(|&(k, ..)| matches!(k, 1 | 6 | 7))
}

fn box_barrier_pos(o: &Pl, p: &Pl) -> Option<usize> {
    if o.root != p.root || !overlap(o, p) {
        return None;
    }
    let skip = if !p.cut && o.steps.starts_with(&p.steps) {
        p.steps.len()
    } else {
        p.steps
            .iter()
            .zip(&o.steps)
            .take_while(|(a, b)| a == b)
            .count()
    };
    o.steps[skip..]
        .iter()
        .position(|&(k, _, boxed)| matches!(k, 6 | 7) && boxed != 0)
        .map(|i| skip + i)
}

pub(super) fn view_call_kills(
    b: &Body,
    l: &Names,
    slots: usize,
    view_call_sites: &[Arg],
    vals: &ByRoot<Id>,
    held: &ByRoot<(u32, bool)>,
    scratch: &Debit<'_>,
) -> Result<HashMap<Arg, Vec<Id>>, Error> {
    let mut view_calls: HashMap<Arg, Vec<Id>> = HashMap::new();
    if view_call_sites.is_empty() {
        return Ok(view_calls);
    }
    let closures: Vec<(usize, usize)> = b
        .insts
        .iter()
        .filter_map(|i| match *i {
            Inst::Closure { to, env, .. } => Some((to.index(), env.index())),
            _ => None,
        })
        .collect();
    for &arg in view_call_sites {
        scratch.check()?;
        let mut places = own_names::reaches(l, slots, l.places(arg), false, scratch)?.into_owned();
        if !closures.is_empty() {
            let mut i = 0;
            while i < places.len() {
                scratch.check()?;
                let p = places[i].clone();
                i += 1;
                for &(to, env) in &closures {
                    if l.addrs[to].iter().any(|t| overlap(&p, t)) {
                        for q in own_names::reaches(l, slots, &l.vals[env], false, scratch)?.iter()
                        {
                            if !places.contains(q) {
                                scratch.reserve(&mut places, 1)?;
                                places.push(q.clone());
                            }
                        }
                    }
                }
            }
        }
        let mut ids = Vec::new();
        for p in &places {
            for (o, id) in vals.at(p.root) {
                if under_box(o, p) {
                    push(&mut ids, *id);
                }
            }
            for (o, (e, lend)) in held.at(p.root) {
                if (*lend && behind_box(o, p)) || (!*lend && under_box(o, p)) {
                    push(&mut ids, Id::Hold(*e));
                }
            }
        }
        if !ids.is_empty() {
            scratch.allocation::<Id>(ids.len() + 1)?;
            view_calls.insert(arg, ids);
        }
    }
    Ok(view_calls)
}

pub(super) fn over(w: &Pl, p: &Pl) -> bool {
    w.root == p.root && !w.cut && p.steps.starts_with(&w.steps)
}

pub(super) struct Sources<'a> {
    pub(super) l: &'a Names,
    pub(super) slots: usize,
    pub(super) projected: Vec<Vec<Pl>>,
    pub(super) snapshots: Vec<region_tokens::Source>,
    pub(super) requirements: Vec<(usize, usize, usize)>,
    pub(super) shared_places: Vec<(usize, usize)>,
    pub(super) read_of: Vec<u32>,
    pub(super) stores: Vec<(usize, usize)>,
    pub(super) lends: Vec<(usize, usize)>,
}

impl Sources<'_> {
    pub(super) fn addr(&self, a: usize) -> &[Pl] {
        projection::address(self.l, &self.projected, a)
    }

    pub(super) fn resolve(&self, o: &Pl, depth: u8, out: &mut Vec<Pl>) {
        if !out.contains(o) {
            out.push(o.clone());
        }
        let u = o.root.checked_sub(self.slots);
        let Some(w) = u.map(|u| self.read_of[u]).filter(|&w| w != NONE) else {
            for &(to, from) in &self.lends {
                for t in self.addr(to).iter().filter(|t| over(t, o)) {
                    for f in self.addr(from) {
                        let p = extend(f, &o.steps[t.steps.len()..], o.cut);
                        if !out.contains(&p) {
                            out.push(p);
                        }
                    }
                }
            }
            return;
        };
        let words = &self.l.addrs[w as usize];
        if depth == 0 {
            return;
        }
        let mut sink = Vec::new();
        for &(a, v) in &self.stores {
            let meets = self
                .addr(a)
                .iter()
                .any(|t| words.iter().any(|p| t.root == p.root && overlap(t, p)));
            if !meets {
                continue;
            }
            for s in self.l.vals.get(v).into_iter().flatten() {
                sink.clear();
                self.resolve(s, depth - 1, &mut sink);
                for r in &sink {
                    let p = extend(r, &o.steps, o.cut);
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
}

pub(super) struct ByRoot<T> {
    pub(super) all: Vec<(Pl, T)>,
    pub(super) roots: HashMap<usize, Vec<usize>>,
}

impl<T: Copy> ByRoot<T> {
    pub(super) fn new() -> Self {
        ByRoot {
            all: Vec::new(),
            roots: HashMap::new(),
        }
    }
    pub(super) fn push(&mut self, p: Pl, t: T, scratch: &Debit<'_>) -> Result<(), Error> {
        scratch.allocation::<(Pl, T)>(1)?;
        scratch.allocation::<(u8, u32, u32)>(p.steps.len())?;
        self.roots.entry(p.root).or_default().push(self.all.len());
        self.all.push((p, t));
        Ok(())
    }
    pub(super) fn at(&self, root: usize) -> impl Iterator<Item = &(Pl, T)> {
        self.roots
            .get(&root)
            .into_iter()
            .flatten()
            .map(|&k| &self.all[k])
    }
}

impl<I> Default for At<I> {
    fn default() -> Self {
        At {
            full: Vec::new(),
            write: None,
            clear: Vec::new(),
            case_holds: Vec::new(),
            hold: Vec::new(),
            walk: Vec::new(),
            through: Vec::new(),
            payload: None,
            shared: false,
            view_carrier: false,
            through_shared: Vec::new(),
            contains_shared: Vec::new(),
            mutates_shared: Vec::new(),
        }
    }
}

impl At<Id> {
    pub(super) fn shared_writes(
        &mut self,
        m: &Module,
        ty: PlaceTy,
        walked: &crate::wf::places::Walked,
        places: &[Pl],
        targets: &ByRoot<u32>,
        first_share: usize,
        scratch: &Debit<'_>,
    ) -> Result<(), Error> {
        let declared = crate::wf::places::stated(m, ty);
        let writable_only = !walked.view;
        let mut writable_paths = None;
        for place in places {
            for (target, id) in targets.at(place.root) {
                if (*id as usize) < first_share {
                    continue;
                }
                let armed = Id::Armed(*id);
                if over(place, target) || place == target {
                    push(&mut self.contains_shared, armed);
                    let paths = match &writable_paths {
                        Some(paths) => paths,
                        None => writable_paths.insert(projection::carriers(
                            m,
                            &declared,
                            writable_only,
                            scratch,
                        )?),
                    };
                    if paths
                        .iter()
                        .any(|path| overlap(&extend(place, path, false), target))
                    {
                        push(&mut self.mutates_shared, armed);
                    }
                }
                if behind(place, target) {
                    let derefs = place.steps[target.steps.len()..]
                        .iter()
                        .filter(|&&(kind, ..)| matches!(kind, 6 | 7))
                        .count();
                    if !walked.access.barrier || derefs <= walked.access.storage {
                        push(&mut self.through_shared, armed);
                    }
                }
            }
        }
        Ok(())
    }
}
