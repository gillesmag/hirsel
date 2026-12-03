use super::*;

type Covered = HashSet<(Vec<TyId>, Vec<u32>)>;

impl Cx<'_, '_, '_> {
    /// Constructor specialization as in rustc_pattern_analysis::usefulness. The
    /// matrix is flat and recursion uses ranges into reusable per-body arenas.
    pub(super) fn pattern_missing(&mut self, start: usize, ty: TyId) -> Option<String> {
        if mentions_error(&self.t, ty) {
            return None;
        }
        let types = self.patterns.types.len();
        self.patterns.types.push(ty);
        let rows = PoolRange::new(start as u32, (self.patterns.matrix.len() - start) as u32);
        let result = self
            .missing(rows, types, 1, &mut Covered::default())
            .map(|mut v| v.remove(0));
        self.patterns.types.truncate(types);
        result
    }
    fn missing(
        &mut self,
        rows: PoolRange<u32>,
        types: usize,
        width: usize,
        covered: &mut Covered,
    ) -> Option<Vec<String>> {
        if width == 0 {
            return (rows.len == 0).then(Vec::new);
        }
        // Split just the column under inspection. Independent choices in later
        // fields stay in the row. Different heads can leave the same remaining
        // coverage problem (e.g. a tuple of `false | true` fields).
        if rows
            .get(&self.patterns.matrix)
            .unwrap()
            .chunks_exact(width)
            .any(|row| self.pat_head(row[0]) == Head::Or)
        {
            let key = (
                self.patterns.types[types..types + width].to_vec(),
                rows.get(&self.patterns.matrix).unwrap().to_vec(),
            );
            if covered.contains(&key) {
                return None;
            }
            let start = self.patterns.matrix.len();
            let mut unique = HashSet::default();
            for r in (0..rows.len).step_by(width) {
                let row = (rows.start + r) as usize;
                self.expand_column(self.patterns.matrix[row], row + 1..row + width, &mut unique);
            }
            let expanded =
                PoolRange::new(start as u32, (self.patterns.matrix.len() - start) as u32);
            let result = self.missing(expanded, types, width, covered);
            self.patterns.matrix.truncate(start);
            if result.is_none() {
                covered.insert(key);
            }
            return result;
        }
        let ty = self.pattern_type(self.patterns.types[types]);
        let heads = self.patterns.heads.len();
        // A column of wildcards is not split: specializing it by any constructor is
        // dropping it, and a type reaching itself through a link view would never end.
        let wild = rows.len > 0
            && (0..rows.len).step_by(width).all(|r| {
                let id = self.patterns.matrix[(rows.start + r) as usize];
                matches!(self.pat_head(id), Head::Any | Head::Bind(..))
            });
        if wild {
            self.patterns.heads.push(Head::Any);
        } else if let Some((lo, hi)) = self.pattern_domain(ty) {
            // Split intervals only where a pattern starts or ends, never enumerate
            // an integer domain. Char's surrogate hole has no inhabitants.
            let mut at = lo;
            while at <= hi {
                if ty == scalar(Scalar::Char) && at == 0xd800 {
                    at = 0xe000;
                    continue;
                }
                let mut end = hi;
                if ty == scalar(Scalar::Char) && at < 0xd800 {
                    end = 0xd7ff;
                }
                for r in (0..rows.len).step_by(width) {
                    let id = self.patterns.matrix[(rows.start + r) as usize];
                    if let Head::Range(a, b) = self.pat_head(id) {
                        if a > at {
                            end = end.min(a - 1);
                        }
                        if b >= at {
                            end = end.min(b);
                        }
                    }
                }
                self.patterns.heads.push(Head::Range(at, end));
                at = end + 1;
            }
        } else {
            match self.t.kind(ty) {
                TyKind::Adt(d, _) => match &self.p.decls[d.index()].body {
                    DeclBody::Variant(cs) => {
                        for i in 0..cs.len() {
                            self.patterns.heads.push(Head::Product(Some(i as u32)));
                        }
                    }
                    DeclBody::Record(_) => self.patterns.heads.push(Head::Product(None)),
                    _ => self.patterns.heads.push(Head::Any),
                },
                TyKind::Never => {}
                TyKind::Tuple(_) | TyKind::Unit => self.patterns.heads.push(Head::Product(None)),
                // A finite set of string or byte literals leaves other values uncovered.
                _ => self.patterns.heads.push(Head::Any),
            }
        }
        let end_heads = self.patterns.heads.len();
        for h in heads..end_heads {
            let head = self.patterns.heads[h];
            let child_types = self.patterns.types.len();
            let arity = match head {
                Head::Product(case) => match self.t.kind(ty) {
                    TyKind::Tuple(ts) => ts.len(),
                    TyKind::Adt(d, _) => match &self.p.decls[d.index()].body {
                        DeclBody::Record(fs) => fs.len(),
                        DeclBody::Variant(cs) => cs[case.unwrap() as usize].fields.len(),
                        _ => 0,
                    },
                    _ => 0,
                },
                _ => 0,
            };
            for i in 0..arity {
                let case = if let Head::Product(c) = head { c } else { None };
                let field = self.pattern_field_ty(ty, case, i);
                self.patterns.types.push(field);
            }
            for i in 1..width {
                let t = self.patterns.types[types + i];
                self.patterns.types.push(t);
            }
            let matrix = self.patterns.matrix.len();
            let mut survived = false;
            for r in (0..rows.len).step_by(width) {
                let row = (rows.start + r) as usize;
                let id = self.patterns.matrix[row];
                let ph = self.pat_head(id);
                let any = matches!(ph, Head::Any | Head::Bind(..));
                let covers = any
                    || match (ph, head) {
                        (Head::Product(a), Head::Product(b)) => a == b,
                        (Head::Range(a, b), Head::Range(c, d)) => a <= c && b >= d,
                        _ => false,
                    };
                if !covers {
                    continue;
                }
                survived = true;
                for i in 0..arity {
                    let field = if any {
                        0
                    } else {
                        self.patterns.fields[(self.pat_fields(id).start as usize) + i]
                    };
                    self.patterns.matrix.push(field);
                }
                for i in 1..width {
                    let p = self.patterns.matrix[row + i];
                    self.patterns.matrix.push(p);
                }
            }
            let sub = PoolRange::new(matrix as u32, (self.patterns.matrix.len() - matrix) as u32);
            // Width zero still needs to distinguish a matching empty row from no
            // matching row. An empty constructor is covered if some row survived.
            let result = if arity + width == 1 && survived {
                None
            } else {
                self.missing(sub, child_types, arity + width - 1, covered)
            };
            self.patterns.matrix.truncate(matrix);
            self.patterns.types.truncate(child_types);
            if let Some(mut fields) = result {
                let label = self.witness(ty, head, &fields[..arity]);
                fields.drain(..arity);
                fields.insert(0, label);
                self.patterns.heads.truncate(heads);
                return Some(fields);
            }
        }
        self.patterns.heads.truncate(heads);
        None
    }
    fn expand_column(
        &mut self,
        id: u32,
        tail: std::ops::Range<usize>,
        unique: &mut HashSet<Vec<u32>>,
    ) {
        if self.pat_head(id) == Head::Or {
            let fields = self.pat_fields(id);
            for i in 0..fields.len {
                let alt = self.patterns.fields[(fields.start + i) as usize];
                self.expand_column(alt, tail.clone(), unique);
            }
        } else {
            let start = self.patterns.matrix.len();
            self.patterns.matrix.push(id);
            self.patterns.matrix.extend_from_within(tail);
            if !unique.insert(self.patterns.matrix[start..].to_vec()) {
                self.patterns.matrix.truncate(start);
            }
        }
    }

    fn witness(&self, ty: TyId, head: Head, fields: &[String]) -> String {
        match head {
            Head::Range(lo, _) if ty == BOOL => {
                if lo == 0 {
                    "false".into()
                } else {
                    "true".into()
                }
            }
            Head::Range(lo, _) if ty == scalar(Scalar::Char) => {
                format!("{:?}", char::from_u32(lo as u32).unwrap())
            }
            Head::Range(lo, _) => lo.to_string(),
            Head::Product(case) => {
                let name = match self.t.kind(ty) {
                    TyKind::Adt(d, _) => match &self.p.decls[d.index()].body {
                        DeclBody::Variant(cs) => cs[case.unwrap() as usize].name.as_str(),
                        _ => self.p.decls[d.index()].path.0.name.as_str(),
                    },
                    _ => "",
                };
                if fields.is_empty() && !name.is_empty() {
                    name.into()
                } else {
                    format!("{}({})", name, fields.join(", "))
                }
            }
            _ => "_".into(),
        }
    }
}
