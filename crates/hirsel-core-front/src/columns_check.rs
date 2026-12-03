//! FAIL-8: a Columns row and its stored fields must be finalizer-free.
use crate::decls::Role;
use crate::types::{TyId, TyKind, TyRead, subst};
use crate::{Rows, TypeDecl, layout_name};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::Site;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ColumnsChecks {
    pub parameters: BTreeSet<u32>,
    pub calls: Vec<ColumnsCall>,
}

impl ColumnsChecks {
    pub fn is_empty(&self) -> bool {
        self.parameters.is_empty() && self.calls.is_empty()
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.parameters.extend(other.parameters);
        self.calls.extend(other.calls);
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ColumnsCall {
    pub callee: DefPath,
    pub site: Site,
    pub arguments: Vec<(u32, ColumnsArgument)>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum ColumnsArgument {
    Parameters(Vec<u32>),
    Finalizing(String),
}

pub fn columns_message(finalizer: &str) -> String {
    format!(
        "Columns rows and their fields must be finalizer-free. \
         `{finalizer}` declares a finalizer. Use a List for these rows."
    )
}

/// Follow stored values to find a known finalizer or the open parameters
/// whose substitutions must be finalizer-free. LANG-12 makes the closure finite.
fn row_argument(
    decls: &Rows<TypeDecl>,
    types: &mut impl TyRead,
    row: TyId,
) -> Option<ColumnsArgument> {
    let mut seen = FxHashSet::default();
    let mut pending = vec![row];
    let mut parameters = Vec::new();
    while let Some(ty) = pending.pop() {
        if !seen.insert(ty) {
            continue;
        }
        match types.kind(ty) {
            TyKind::Param(i) => parameters.push(*i),
            TyKind::Anchored(inner, _) | TyKind::Array(inner, _) => pending.push(*inner),
            TyKind::Tuple(fields) => pending.extend(fields),
            TyKind::Adt(d, args) => {
                let decl = &decls[d.index()];
                if decl.finalizer.is_some() {
                    return Some(ColumnsArgument::Finalizing(layout_name(decls, types, ty)));
                }
                match decl.role {
                    Some(
                        Role::Box
                        | Role::Rc
                        | Role::Arc
                        | Role::Shared
                        | Role::List
                        | Role::Columns
                        | Role::Map
                        | Role::Cell,
                    ) => pending.extend(args),
                    None if !decl.summary.cycle => fields(decl, args.clone(), &mut pending, types),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    parameters.sort_unstable();
    (!parameters.is_empty()).then_some(ColumnsArgument::Parameters(parameters))
}

fn fields(decl: &TypeDecl, args: Vec<TyId>, pending: &mut Vec<TyId>, types: &mut impl TyRead) {
    if args.is_empty() {
        pending.extend(decl.all_fields().map(|f| f.ty));
    } else {
        pending.extend(decl.all_fields().map(|f| subst(types, f.ty, &args)));
    }
}

/// Scan formed types, including substituted fields, for Columns instances.
#[derive(Default)]
pub(crate) struct Types {
    seen: FxHashSet<TyId>,
    pending: Vec<TyId>,
    arguments: FxHashMap<TyId, Option<ColumnsArgument>>,
}

impl Types {
    pub(crate) fn clear_keep_capacity(&mut self) {
        self.seen.clear();
        self.pending.clear();
        self.arguments.clear();
    }

    pub(crate) fn argument(
        &mut self,
        decls: &Rows<TypeDecl>,
        types: &mut impl TyRead,
        ty: TyId,
    ) -> Option<ColumnsArgument> {
        match types.kind(ty) {
            TyKind::Param(i) => Some(ColumnsArgument::Parameters(vec![*i])),
            TyKind::Adt(d, _) => {
                let decl = &decls[d.index()];
                if decl.finalizer.is_none()
                    && let Some(role) = decl.role
                    && !matches!(
                        role,
                        Role::Box
                            | Role::Rc
                            | Role::Arc
                            | Role::Shared
                            | Role::List
                            | Role::Columns
                            | Role::Map
                            | Role::Cell
                    )
                {
                    return None;
                }
                self.arguments
                    .entry(ty)
                    .or_insert_with(|| row_argument(decls, types, ty))
                    .clone()
            }
            TyKind::Anchored(..) | TyKind::Array(..) | TyKind::Tuple(_) => self
                .arguments
                .entry(ty)
                .or_insert_with(|| row_argument(decls, types, ty))
                .clone(),
            _ => None,
        }
    }

    pub(crate) fn check(
        &mut self,
        decls: &Rows<TypeDecl>,
        types: &mut impl TyRead,
        ty: TyId,
        parameters: &mut BTreeSet<u32>,
    ) -> Result<(), String> {
        self.pending.push(ty);
        while let Some(ty) = self.pending.pop() {
            if !self.seen.insert(ty) {
                continue;
            }
            match types.kind(ty) {
                TyKind::Adt(d, args) => {
                    let decl = &decls[d.index()];
                    self.pending.extend(args);
                    if decl.role == Some(Role::Columns) {
                        let row = args[0];
                        match self.argument(decls, types, row) {
                            Some(ColumnsArgument::Parameters(required)) => {
                                parameters.extend(required)
                            }
                            Some(ColumnsArgument::Finalizing(finalizer)) => {
                                self.pending.clear();
                                return Err(columns_message(&finalizer));
                            }
                            None => {}
                        }
                    } else if decl.role.is_none() && !decl.summary.cycle && decl.summary.has_columns
                    {
                        fields(decl, args.clone(), &mut self.pending, types);
                    }
                }
                TyKind::Tuple(xs) => self.pending.extend(xs),
                TyKind::Array(x, _) | TyKind::Anchored(x, _) | TyKind::View(x) => {
                    self.pending.push(*x)
                }
                TyKind::Fn(ps, r, ..) => {
                    self.pending.extend(ps.iter().map(|p| p.1));
                    self.pending.push(*r);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl crate::Program<'_> {
    pub(crate) fn mark_columns_summaries(&mut self) {
        let base = self.decls.base_len();
        let n = self.decls.len() - base;
        let mut direct = vec![0u8; n];
        let mut refs: Vec<Vec<usize>> = vec![vec![]; n];
        let mut pending = Vec::new();
        for d in base..self.decls.len() {
            let decl = &self.decls[d];
            if decl.role == Some(Role::Columns) {
                direct[d - base] = 1;
                continue;
            }
            if decl.role.is_some() {
                continue;
            }
            pending.clear();
            pending.extend(decl.all_fields().map(|f| f.ty));
            while let Some(ty) = pending.pop() {
                match self.types.kind(ty) {
                    TyKind::Adt(other, args) => {
                        let idx = other.index();
                        if idx < base {
                            if self.decls[idx].summary.has_columns {
                                direct[d - base] = 1;
                            }
                        } else {
                            refs[d - base].push(idx - base);
                        }
                        pending.extend(args.iter().copied());
                    }
                    TyKind::Tuple(xs) => pending.extend(xs.iter().copied()),
                    TyKind::Array(x, _) | TyKind::Anchored(x, _) | TyKind::View(x) => {
                        pending.push(*x);
                    }
                    TyKind::Fn(ps, r, ..) => {
                        pending.extend(ps.iter().map(|p| p.1));
                        pending.push(*r);
                    }
                    _ => {}
                }
            }
        }
        let closed = Tarjan::close(&refs, &direct);
        for d in base..self.decls.len() {
            self.decls[d].summary.has_columns = closed[d - base] != 0;
        }
    }
}

pub(crate) struct Tarjan<'a> {
    index: Vec<u32>,
    low: Vec<u32>,
    on: Vec<bool>,
    stack: Vec<usize>,
    next: u32,
    refs: &'a [Vec<usize>],
    direct: &'a [u8],
    out: Vec<u8>,
}

impl<'a> Tarjan<'a> {
    /// Each row's facts with those of every row it reaches; a cycle shares them.
    pub(crate) fn close(refs: &'a [Vec<usize>], direct: &'a [u8]) -> Vec<u8> {
        let n = refs.len();
        let mut t = Tarjan {
            index: vec![u32::MAX; n],
            low: vec![0; n],
            on: vec![false; n],
            stack: vec![],
            next: 0,
            refs,
            direct,
            out: vec![0; n],
        };
        for d in 0..n {
            if t.index[d] == u32::MAX {
                t.visit(d);
            }
        }
        t.out
    }

    fn visit(&mut self, v: usize) {
        self.index[v] = self.next;
        self.low[v] = self.next;
        self.next += 1;
        self.stack.push(v);
        self.on[v] = true;
        for &w in &self.refs[v] {
            if self.index[w] == u32::MAX {
                self.visit(w);
                self.low[v] = self.low[v].min(self.low[w]);
            } else if self.on[w] {
                self.low[v] = self.low[v].min(self.index[w]);
            }
        }
        if self.low[v] == self.index[v] {
            let at = self.stack.iter().rposition(|&x| x == v).unwrap();
            let group: Vec<usize> = self.stack.drain(at..).collect();
            let mut h = 0;
            for &m in &group {
                self.on[m] = false;
                h |= self.direct[m];
                for &w in &self.refs[m] {
                    if !group.contains(&w) {
                        h |= self.out[w];
                    }
                }
            }
            for &m in &group {
                self.out[m] = h;
            }
        }
    }
}
