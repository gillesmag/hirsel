//! Checked library rows are immutable. A request appends its own rows and types.
use crate::*;
use hirsel_core_ids::published::{Map, Publisher, Table};
use serde::{Deserialize, Serialize};
use std::ops::{Index, IndexMut};
use std::sync::Arc;

/// Shared library prefix with a request-owned suffix. Numeric row identities remain
/// unchanged when a request adds declarations; no library graph is cloned per body.
#[derive(Clone, Debug)]
pub struct Rows<T> {
    base: Arc<Table<T>>,
    base_len: usize,
    own: Vec<T>,
}
impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self {
            base: Arc::new(Table::default()),
            base_len: 0,
            own: vec![],
        }
    }
}
impl<T> Rows<T> {
    pub fn overlay(base: Arc<Table<T>>) -> Self {
        Self {
            base_len: base.len(),
            base,
            own: vec![],
        }
    }
    #[inline(always)]
    pub fn base_len(&self) -> usize {
        self.base_len
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.base_len + self.own.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn own_iter(&self) -> impl Iterator<Item = &T> {
        self.own.iter()
    }
    pub fn push(&mut self, row: T) {
        self.own.push(row);
    }
    pub fn reserve(&mut self, additional: usize) {
        self.own.reserve(additional);
    }
    pub(crate) fn extend_own(&mut self, rows: Vec<T>) {
        if self.own.is_empty() {
            self.own = rows;
        } else {
            self.own.extend(rows);
        }
    }
    /// Drop own rows from `len` on; library rows stay.
    pub fn truncate(&mut self, len: usize) {
        self.own.truncate(len - self.base_len);
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.base.iter().chain(&self.own)
    }
}
impl<T: Clone> Rows<T> {
    pub fn resize(&mut self, len: usize, value: T) {
        self.own.resize(len - self.base_len, value);
    }

    fn freeze(self) -> Arc<Table<T>> {
        if self.base.is_empty() {
            return Arc::new(self.own.into());
        }
        Arc::new(
            self.base
                .iter()
                .cloned()
                .chain(self.own)
                .collect::<Vec<_>>()
                .into(),
        )
    }
}
impl<T> Index<usize> for Rows<T> {
    type Output = T;
    #[inline(always)]
    fn index(&self, i: usize) -> &T {
        if i < self.base_len {
            &self.base[i]
        } else {
            &self.own[i - self.base_len]
        }
    }
}
impl<T> IndexMut<usize> for Rows<T> {
    #[inline(always)]
    fn index_mut(&mut self, i: usize) -> &mut T {
        &mut self.own[i - self.base_len]
    }
}

/// One source-checked library's declarations, consumed without semantic revalidation.
/// The driver owns versioned external decoding and the immutable image sections.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Library {
    pub(crate) has_test_functions: bool,
    pub types: Arc<Types>,
    pub decls: Arc<Table<TypeDecl>>,
    pub fns: Arc<Table<FnDecl>>,
    pub constants: Arc<Table<Constant>>,
    pub constant_parts: Arc<Table<ConstValue>>,
    pub(crate) constant_strings: Arc<Table<Vec<u8>>>,
    pub constant_ids: Arc<Table<Option<u32>>>,
    pub paths: Map<hirsel_core_ids::DefPath, Def>,
    pub modules: usize,
    pub(crate) core_operations: Arc<Table<Option<u16>>>,
    pub definitions: Arc<Table<Option<Def>>>,
}
impl Library {
    /// Types transitively reachable from outward definitions, built-in roles,
    /// core/codec helpers, and constants. Value types (params, results, fields)
    /// are packed outward first; bare `fd.callable` signatures stay indexed in
    /// the tail so declaration work does not read unused callable rows.
    fn reachable_rows(&self, outward: &[bool]) -> (Vec<bool>, Vec<bool>, Vec<bool>, Vec<bool>) {
        let mut ty_seen = vec![false; self.types.len()];
        let mut decl_seen = vec![false; self.decls.len()];
        let mut fn_seen = vec![false; self.fns.len()];
        let mut ty_work = Vec::new();
        let mut decl_work = Vec::new();
        let mut fn_work = Vec::new();
        let mark_ty = |seen: &mut [bool], work: &mut Vec<TyId>, t: TyId| {
            let i = t.0 as usize;
            if i < seen.len() && !seen[i] {
                seen[i] = true;
                work.push(t);
            }
        };
        let mark_decl = |seen: &mut [bool], work: &mut Vec<DeclId>, d: DeclId| {
            let i = d.index();
            if i < seen.len() && !seen[i] {
                seen[i] = true;
                work.push(d);
            }
        };
        let mark_fn = |seen: &mut [bool], work: &mut Vec<usize>, f: usize| {
            if f < seen.len() && !seen[f] {
                seen[f] = true;
                work.push(f);
            }
        };
        for i in 0..self.types.len() {
            let t = TyId(i as u32);
            if matches!(
                self.types.kind(t),
                TyKind::Error
                    | TyKind::Never
                    | TyKind::Unit
                    | TyKind::Scalar(_)
                    | TyKind::Region(_)
                    | TyKind::Param(_)
                    | TyKind::Hole
                    | TyKind::Vector(_)
            ) {
                mark_ty(&mut ty_seen, &mut ty_work, t);
            }
        }
        for c in self.constants.iter() {
            mark_ty(&mut ty_seen, &mut ty_work, c.ty);
            if let Some(v) = c.value {
                mark_ty(&mut ty_seen, &mut ty_work, v.ty);
            }
            if let Some(targets) = c.targets {
                for v in targets {
                    mark_ty(&mut ty_seen, &mut ty_work, v.ty);
                }
            }
        }
        for p in self.constant_parts.iter() {
            mark_ty(&mut ty_seen, &mut ty_work, p.ty);
        }
        for (i, &is_out) in outward.iter().enumerate() {
            if is_out && let Some(def) = self.definitions.get(i).copied().flatten() {
                match def {
                    Def::Type(d) => mark_decl(&mut decl_seen, &mut decl_work, d),
                    Def::Fn(f) => mark_fn(&mut fn_seen, &mut fn_work, f as usize),
                }
            }
        }
        for (d, decl) in self.decls.iter().enumerate() {
            if decl.visibility.is_public()
                || decl.role.is_some()
                || decl.structural
                || decl.path.package_is("core", "1")
            {
                mark_decl(&mut decl_seen, &mut decl_work, DeclId(d as u32));
            }
        }
        for (f, fd) in self.fns.iter().enumerate() {
            if fd.visibility.is_public()
                || fd.drop_of.is_some()
                || fd.clone_of.is_some()
                || self.core_operations.get(f).copied().flatten().is_some()
                || fd.path.package_is("core", "1")
                || fd.path.0.modules.first().map(String::as_str) == Some("codec")
            {
                mark_fn(&mut fn_seen, &mut fn_work, f);
            }
        }
        let drain = |decl_seen: &mut [bool],
                     fn_seen: &mut [bool],
                     ty_seen: &mut [bool],
                     decl_work: &mut Vec<DeclId>,
                     fn_work: &mut Vec<usize>,
                     ty_work: &mut Vec<TyId>| {
            while !decl_work.is_empty() || !fn_work.is_empty() || !ty_work.is_empty() {
                while let Some(d) = decl_work.pop() {
                    let decl = &self.decls[d.index()];
                    match &decl.body {
                        DeclBody::Record(fields) => {
                            for f in fields {
                                mark_ty(ty_seen, ty_work, f.ty);
                            }
                        }
                        DeclBody::Variant(cases) => {
                            for c in cases {
                                for f in &c.fields {
                                    mark_ty(ty_seen, ty_work, f.ty);
                                }
                            }
                        }
                        DeclBody::Alias(ty) => mark_ty(ty_seen, ty_work, *ty),
                    }
                    if let Some(f) = decl.finalizer {
                        mark_fn(fn_seen, fn_work, f as usize);
                    }
                    if let Some(f) = decl.clone_body {
                        mark_fn(fn_seen, fn_work, f as usize);
                    }
                    if let Some(extra) = &decl.extra {
                        if let Some(codec) = &extra.codec {
                            if let Some(maker) = codec.maker {
                                mark_fn(fn_seen, fn_work, maker as usize);
                            }
                            if let Some(via) = &codec.via {
                                mark_ty(ty_seen, ty_work, via.ty);
                            }
                            for r in &codec.removed {
                                for f in &r.fields {
                                    mark_ty(ty_seen, ty_work, f.ty);
                                }
                            }
                        }
                        if let Some(validate) = &extra.validate
                            && let Some(f) = validate.function
                        {
                            mark_fn(fn_seen, fn_work, f as usize);
                        }
                    }
                }
                while let Some(f) = fn_work.pop() {
                    let fd = &self.fns[f];
                    mark_ty(ty_seen, ty_work, fd.result);
                    for p in &fd.params {
                        mark_ty(ty_seen, ty_work, p.ty);
                    }
                    for &r in &fd.region_anchors {
                        mark_ty(ty_seen, ty_work, r);
                    }
                    for &(a, b) in &fd.outlives {
                        mark_ty(ty_seen, ty_work, a);
                        mark_ty(ty_seen, ty_work, b);
                    }
                }
                while let Some(t) = ty_work.pop() {
                    match self.types.kind(t) {
                        TyKind::Tuple(xs) => {
                            for &x in xs {
                                mark_ty(ty_seen, ty_work, x);
                            }
                        }
                        TyKind::Array(x, _) | TyKind::View(x) => {
                            mark_ty(ty_seen, ty_work, *x);
                        }
                        TyKind::Anchored(x, r) => {
                            mark_ty(ty_seen, ty_work, *x);
                            mark_ty(ty_seen, ty_work, *r);
                        }
                        TyKind::Adt(d, xs) => {
                            mark_decl(decl_seen, decl_work, *d);
                            for &x in xs {
                                mark_ty(ty_seen, ty_work, x);
                            }
                        }
                        TyKind::Fn(ps, r, _, _) => {
                            for &(_, x) in ps {
                                mark_ty(ty_seen, ty_work, x);
                            }
                            mark_ty(ty_seen, ty_work, *r);
                        }
                        TyKind::Error
                        | TyKind::Never
                        | TyKind::Unit
                        | TyKind::Scalar(_)
                        | TyKind::Region(_)
                        | TyKind::Param(_)
                        | TyKind::Hole
                        | TyKind::Vector(_) => {}
                    }
                }
            }
        };
        drain(
            &mut decl_seen,
            &mut fn_seen,
            &mut ty_seen,
            &mut decl_work,
            &mut fn_work,
            &mut ty_work,
        );
        let ty_outward = ty_seen.clone();
        for (f, &seen) in fn_seen.iter().enumerate() {
            if seen {
                mark_ty(&mut ty_seen, &mut ty_work, self.fns[f].callable);
            }
        }
        drain(
            &mut decl_seen,
            &mut fn_seen,
            &mut ty_seen,
            &mut decl_work,
            &mut fn_work,
            &mut ty_work,
        );
        (decl_seen, fn_seen, ty_outward, ty_seen)
    }

    /// `outward` marks the definitions other packages can name.
    pub fn publish(&self, writer: &mut impl Publisher, outward: &[bool]) -> std::io::Result<Self> {
        let (outward_decls, outward_fns, _outward_types, indexed_types) =
            self.reachable_rows(outward);
        Ok(Self {
            has_test_functions: self.has_test_functions,
            types: Arc::new(
                self.types
                    .publish_filtered(writer, &indexed_types, &indexed_types)?,
            ),
            decls: Arc::new(writer.outward_table(&self.decls, &outward_decls)?),
            fns: Arc::new(writer.outward_table(&self.fns, &outward_fns)?),
            constants: Arc::new(writer.table(&self.constants)?),
            constant_parts: Arc::new(writer.cold_table(&self.constant_parts)?),
            constant_strings: Arc::new(writer.table(&self.constant_strings)?),
            constant_ids: Arc::new(writer.table(&self.constant_ids)?),
            paths: writer.outward_indexed_map(&self.paths, &|def| match *def {
                Def::Type(d) => outward_decls.get(d.index()).copied().unwrap_or(false),
                Def::Fn(f) => outward_fns.get(f as usize).copied().unwrap_or(false),
            })?,
            modules: self.modules,
            definitions: Arc::new(writer.outward_table(&self.definitions, outward)?),
            core_operations: Arc::new(writer.table(&self.core_operations)?),
        })
    }
}
impl Library {
    /// A package image's rows (PKG §10): this library holds only the checked
    /// package's own (`Program::into_own_library`). Its types are listed with
    /// the image's imports, by structure.
    pub fn publish_own(&self, writer: &mut impl Publisher) -> std::io::Result<Self> {
        Ok(Self {
            has_test_functions: self.has_test_functions,
            types: Arc::new(Types::default()),
            decls: Arc::new(writer.table(&self.decls)?),
            fns: Arc::new(writer.table(&self.fns)?),
            constants: Arc::new(writer.table(&self.constants)?),
            constant_parts: Arc::new(writer.table(&self.constant_parts)?),
            constant_strings: Arc::new(writer.table(&self.constant_strings)?),
            constant_ids: Arc::new(writer.table(&self.constant_ids)?),
            paths: writer.map(&self.paths)?,
            modules: self.modules,
            definitions: Arc::new(writer.table(&self.definitions)?),
            core_operations: Arc::new(writer.table(&self.core_operations)?),
        })
    }
    /// How many rows of each ordinal kind this library has.
    pub fn ordinal_rows(&self) -> [(hirsel_core_ids::relocate::Kind, u32); 5] {
        use hirsel_core_ids::relocate::Kind;
        [
            (Kind::Decl, self.decls.len() as u32),
            (Kind::Function, self.fns.len() as u32),
            (Kind::Constant, self.constants.len() as u32),
            (Kind::ConstantPart, self.constant_parts.len() as u32),
            (Kind::ConstantString, self.constant_strings.len() as u32),
        ]
    }
    /// Append a package image's own rows, read in this library's numbering.
    /// `constant` maps a constant row of the image to its row here: the
    /// per-definition constant rows are bare ordinals.
    pub fn import(
        &mut self,
        image: &Library,
        constant: &dyn Fn(u32) -> std::io::Result<u32>,
    ) -> std::io::Result<()> {
        fn extend<T: Clone>(rows: &mut Arc<Table<T>>, image: &Table<T>) {
            Arc::make_mut(rows).extend(image.iter().cloned());
        }
        self.has_test_functions |= image.has_test_functions;
        extend(&mut self.decls, &image.decls);
        extend(&mut self.fns, &image.fns);
        extend(&mut self.constants, &image.constants);
        extend(&mut self.constant_parts, &image.constant_parts);
        extend(&mut self.constant_strings, &image.constant_strings);
        for row in image.constant_ids.iter() {
            Arc::make_mut(&mut self.constant_ids).push(row.map(constant).transpose()?);
        }
        for (path, def) in image.paths.iter() {
            self.paths.insert(path.clone(), *def);
        }
        self.modules += image.modules;
        extend(&mut self.definitions, &image.definitions);
        extend(&mut self.core_operations, &image.core_operations);
        Ok(())
    }
    /// Make the imported rows part of the prefix a request appends to, as
    /// `NameIndex::seal`.
    pub fn seal(&mut self, namespace: hirsel_core_ids::ContentHash, table: &mut u32) {
        let mut next = || {
            *table += 1;
            *table - 1
        };
        fn seal<T: Clone + Serialize + Send + Sync + 'static>(
            rows: &mut Arc<Table<T>>,
            namespace: hirsel_core_ids::ContentHash,
            table: u32,
        ) {
            *rows = Arc::new(rows.seal(namespace, table, false));
        }
        seal(&mut self.decls, namespace, next());
        seal(&mut self.fns, namespace, next());
        seal(&mut self.constants, namespace, next());
        seal(&mut self.constant_parts, namespace, next());
        seal(&mut self.constant_strings, namespace, next());
        seal(&mut self.constant_ids, namespace, next());
        self.paths = self.paths.seal(namespace, next());
        seal(&mut self.definitions, namespace, next());
        seal(&mut self.core_operations, namespace, next());
    }
}
impl Program<'_> {
    /// The rows this program appended to its library, for the package image
    /// of the one package it checked (PKG §10). A constant value that names
    /// a child image's part or string rows takes its own copy of them: those
    /// rows have no identity another image could name them by. `shared` is the
    /// toolchain image's library, whose rows every image numbers alike.
    pub fn into_own_library(mut self, shared: &Library) -> Library {
        let mut copies = Copies {
            parts: shared.constant_parts.len() as u32,
            strings: shared.constant_strings.len() as u32,
            copied_parts: Default::default(),
            copied_strings: Default::default(),
        };
        for part in self.constant_parts.base_len()..self.constant_parts.len() {
            let value = self.constant_parts[part];
            self.constant_parts[part] = copies.own(&mut self, value);
        }
        for constant in self.constants.base_len()..self.constants.len() {
            if let Some(value) = self.constants[constant].value {
                self.constants[constant].value = Some(copies.own(&mut self, value));
            }
            if let Some(mut targets) = self.constants[constant].targets {
                for value in &mut targets {
                    *value = copies.own(&mut self, *value);
                }
                self.constants[constant].targets = Some(targets);
            }
        }
        Library {
            has_test_functions: self.has_test_functions,
            paths: self.own_paths().map(|(p, d)| (p.clone(), d)).collect(),
            types: Arc::new(self.types),
            decls: Arc::new(self.decls.own.into()),
            fns: Arc::new(self.fns.own.into()),
            constants: Arc::new(self.constants.own.into()),
            constant_parts: Arc::new(self.constant_parts.own.into()),
            constant_strings: Arc::new(self.constant_strings.own.into()),
            constant_ids: Arc::new(self.constant_ids.own.into()),
            modules: self.modules.len(),
            definitions: Arc::new(self.by_definition.own.into()),
            core_operations: Arc::new(self.core_operations.own.into()),
        }
    }
}
struct Copies {
    /// The toolchain's part and string rows end here.
    parts: u32,
    strings: u32,
    copied_parts: std::collections::BTreeMap<(u32, u32), u32>,
    copied_strings: std::collections::BTreeMap<u32, u32>,
}
impl Copies {
    fn own(&mut self, p: &mut Program<'_>, value: ConstValue) -> ConstValue {
        let data = match value.data {
            ConstData::StaticString(string)
                if string >= self.strings && (string as usize) < p.constant_strings.base_len() =>
            {
                let own = *self.copied_strings.entry(string).or_insert_with(|| {
                    let bytes = p.constant_strings[string as usize].clone();
                    p.constant_strings.push(bytes);
                    (p.constant_strings.len() - 1) as u32
                });
                ConstData::StaticString(own)
            }
            ConstData::Fields { start, len, case }
                if len > 0
                    && start >= self.parts
                    && (start as usize) < p.constant_parts.base_len() =>
            {
                let own = match self.copied_parts.get(&(start, len)) {
                    Some(&own) => own,
                    None => {
                        let rows: Vec<_> = (start..start + len)
                            .map(|part| p.constant_parts[part as usize])
                            .collect();
                        let rows: Vec<_> = rows.into_iter().map(|row| self.own(p, row)).collect();
                        let own = p.constant_parts.len() as u32;
                        for row in rows {
                            p.constant_parts.push(row);
                        }
                        self.copied_parts.insert((start, len), own);
                        own
                    }
                };
                ConstData::Fields {
                    start: own,
                    len,
                    case,
                }
            }
            data => data,
        };
        ConstValue { data, ..value }
    }
}
impl Program<'_> {
    pub fn into_library(self) -> Library {
        let mut paths = self.library_paths.as_deref().cloned().unwrap_or_default();
        for (p, d) in self.own_paths() {
            paths.insert(p.clone(), d);
        }
        Library {
            has_test_functions: self.has_test_functions,
            types: Arc::new(self.types),
            decls: self.decls.freeze(),
            fns: self.fns.freeze(),
            constants: self.constants.freeze(),
            constant_parts: self.constant_parts.freeze(),
            constant_strings: self.constant_strings.freeze(),
            constant_ids: self.constant_ids.freeze(),
            paths,
            modules: self.modules.len(),
            definitions: self.by_definition.freeze(),
            core_operations: self.core_operations.freeze(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn freezing_owned_rows_moves_the_arena() {
        let mut rows = Rows::default();
        rows.push(String::from("first"));
        rows.push(String::from("second"));
        let allocation = rows.own.as_ptr();
        let frozen = rows.freeze();
        assert_eq!(allocation, frozen.as_ptr());
        assert_eq!(frozen.as_slice(), ["first", "second"]);
    }
}
