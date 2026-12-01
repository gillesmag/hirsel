//! The producer's side of a package image's numbering.
use super::*;

/// The producer's side of an image's numbering: the checking request's
/// ordinals to the image's, listing each row of another image as it is named.
pub(super) struct Producing {
    /// The toolchain image's rows.
    pub(super) shared: Counts,
    /// Where the rows of the images the package was checked over end.
    pub(super) base: Counts,
    pub(super) own: Counts,
    pub(super) imports: Mutex<[Imported; KINDS]>,
}
#[derive(Default)]
pub(super) struct Imported {
    rows: Vec<u32>,
    places: rustc_hash::FxHashMap<u32, u32>,
}
impl Relocate for Producing {
    fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32> {
        let k = kind as usize;
        // A file ordinal counts the request's files, and so the image's.
        if kind == Kind::File || ordinal == u32::MAX || ordinal < self.shared[k] {
            return Ok(ordinal);
        }
        if let Some(local) = ordinal.checked_sub(self.base[k]) {
            // A row range ends one past its last row.
            if local < self.own[k] || (local == self.own[k] && !named(kind)) {
                return Ok(self.shared[k] + local);
            }
            return Err(io::Error::other(format!(
                "internal error: a package image row names {} row {ordinal} past its package's",
                kind.name()
            )));
        }
        if !named(kind) {
            return Err(io::Error::other(format!(
                "internal error: a package image row names {} row {ordinal} of another image",
                kind.name()
            )));
        }
        let mut imports = self.imports.lock().unwrap();
        let Imported { rows, places } = &mut imports[k];
        let place = *places.entry(ordinal).or_insert_with(|| {
            rows.push(ordinal);
            rows.len() as u32 - 1
        });
        Ok(self.shared[k] + self.own[k] + place)
    }
}
impl Producing {
    pub(super) fn finish(
        self: &Arc<Self>,
        toolchain: ContentHash,
        index: &NameIndex,
        base: &Library,
        types: &Types,
    ) -> io::Result<Imports> {
        // A type's kind names further types, declarations and symbols.
        let mut entries = vec![];
        loop {
            let next = self.imports.lock().unwrap()[Kind::Type as usize]
                .rows
                .get(entries.len())
                .copied();
            let Some(ty) = next else { break };
            let kind = types.kind(TyId(ty)).clone();
            let relocation: Arc<dyn Relocate> = self.clone();
            entries.push(relocate::with(Some(relocation), || encode(&kind))?);
        }
        let imports = self.imports.lock().unwrap();
        let rows = |kind: Kind| imports[kind as usize].rows.iter().map(|&row| row as usize);
        let text = |symbol| index.symbols.text(symbol).to_owned();
        Ok(Imports {
            toolchain,
            own: self.own.to_vec(),
            symbols: rows(Kind::Symbol)
                .map(|s| text(hirsel_core_syntax::Symbol(s as u32)))
                .collect(),
            types: entries,
            decls: rows(Kind::Decl)
                .map(|d| base.decls[d].path.clone())
                .collect(),
            functions: rows(Kind::Function)
                .map(|f| base.fns[f].path.clone())
                .collect(),
            constants: rows(Kind::Constant)
                .map(|c| base.constants[c].path.clone())
                .collect(),
            definitions: rows(Kind::Definition)
                .map(|d| index.definition_path(DefinitionId(d as u32)))
                .collect(),
            modules: rows(Kind::Module)
                .map(|m| index.module_path(ModuleId(m as u32)))
                .collect(),
            packages: rows(Kind::Package)
                .map(|p| {
                    let package = index.packages[p];
                    PackageId {
                        name: text(package.name),
                        version: text(package.version),
                    }
                })
                .collect(),
        })
    }
}
