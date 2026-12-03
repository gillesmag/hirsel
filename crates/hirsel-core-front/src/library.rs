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
    #[serde(default)]
    pub(crate) key_of_definitions: Vec<(hirsel_core_resolve::DefinitionId, Def)>,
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
    /// `outward` marks the definitions other packages can name.
    pub fn publish(&self, writer: &mut impl Publisher, outward: &[bool]) -> std::io::Result<Self> {
        Ok(Self {
            has_test_functions: self.has_test_functions,
            key_of_definitions: self.key_of_definitions.clone(),
            types: Arc::new(self.types.publish(writer)?),
            decls: Arc::new(writer.table(&self.decls)?),
            fns: Arc::new(writer.table(&self.fns)?),
            constants: Arc::new(writer.table(&self.constants)?),
            constant_parts: Arc::new(writer.table(&self.constant_parts)?),
            constant_strings: Arc::new(writer.table(&self.constant_strings)?),
            constant_ids: Arc::new(writer.table(&self.constant_ids)?),
            paths: writer.map(&self.paths)?,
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
            key_of_definitions: self.key_of_definitions.clone(),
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
        self.key_of_definitions
            .extend(image.key_of_definitions.iter().copied());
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
        let own_def_base = self.by_definition.base_len();
        let paths = self.own_paths().map(|(p, d)| (p.clone(), d)).collect();
        Library {
            has_test_functions: self.has_test_functions,
            key_of_definitions: self
                .key_of_definitions
                .into_iter()
                .filter(|(id, _)| (id.0 as usize) >= own_def_base)
                .collect(),
            paths,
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
            key_of_definitions: self.key_of_definitions,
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
