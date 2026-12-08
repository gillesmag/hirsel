//! FFI-3 import admission against the inputs the target permits.
use super::{ForeignDefinitions, c_name, collision, context, elf_version, recipe_binaries, refuse};
use crate::code_admission::AdmissionError;
use crate::tool_inputs::LinkRecipe;
use crate::tool_inputs::system::{SymbolKind, SystemSymbol};
use hirsel_code_admission::foreign::Import;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[cfg(test)]
mod tests;

impl ForeignDefinitions<'_> {
    pub(crate) fn check_tool_inputs(
        &mut self,
        runtime: &Path,
        recipe: &LinkRecipe,
    ) -> Result<(), AdmissionError> {
        if self.0.rows.is_empty() {
            return Ok(());
        }
        self.check_link_input(&std::fs::read(runtime)?, "the runtime")?;
        for input in recipe_binaries(recipe, self.0.macho)? {
            self.check_input(
                &std::fs::read(&input)?,
                &format!("link input {}", input.display()),
                false,
            )?;
        }
        for (library, symbols) in self.system_lists(recipe) {
            for name in symbols.keys() {
                let (name, _) = elf_version(name.as_bytes(), self.0.macho);
                if let Some(&archive) = self.0.defined.get(name) {
                    return Err(collision(
                        name,
                        archive,
                        &format!("link input {library}"),
                        self.0.macho,
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_link_input(
        &mut self,
        bytes: &[u8],
        label: &str,
    ) -> Result<(), AdmissionError> {
        self.check_input(bytes, label, true)
    }

    fn check_input(
        &mut self,
        bytes: &[u8],
        label: &str,
        resolve_imports: bool,
    ) -> Result<(), AdmissionError> {
        hirsel_native_link::input_definitions(bytes, &mut |name| {
            let (base, _) = elf_version(name, self.0.macho);
            if let Some(&archive) = self.0.defined.get(base) {
                return Err(collision(base, archive, label, self.0.macho));
            }
            if resolve_imports {
                self.0.unresolved.remove(name);
            }
            Ok(())
        })
        .ok_or_else(|| {
            AdmissionError::Refused(format!("FFI-3: cannot read symbol definitions of {label}"))
        })?
    }

    fn system_lists<'a>(
        &self,
        recipe: &'a LinkRecipe,
    ) -> impl Iterator<Item = (&'a str, &'a BTreeMap<String, SystemSymbol>)> {
        let base = if self.0.macho { "libSystem" } else { "glibc" };
        let base_symbols: &BTreeMap<_, _> = &recipe.system.base;
        std::iter::once((base, base_symbols)).chain(
            recipe
                .system
                .libraries
                .iter()
                .map(|(name, library)| (name.as_str(), &library.symbols)),
        )
    }

    pub(crate) fn check_imports(&self, recipe: &LinkRecipe) -> Result<(), AdmissionError> {
        let target = &recipe.target;
        let mut unused = None;
        for &(archive, origin, system) in &self.0.rows {
            let context = || context(origin.object, origin.module, target, origin.path);
            let mut used = BTreeSet::new();
            for member in &archive.members {
                for import in &member.imports {
                    if !self.0.unresolved.contains(import.name.as_slice()) {
                        continue;
                    }
                    let (base, version) = elf_version(&import.name, self.0.macho);
                    let symbol = c_name(base, self.0.macho);
                    let Some((library, entry, declared)) =
                        self.find_import(recipe, &import.name, base, version, system)
                    else {
                        return Err(refuse(
                            &context(),
                            format!(
                                ": member {} imports {symbol}, which no admitted input defines",
                                member.name,
                            ),
                        ));
                    };
                    if !declared {
                        return Err(refuse(
                            &context(),
                            format!(
                                ": member {} imports {symbol} of system library {library}, which its row does not declare",
                                member.name,
                            ),
                        ));
                    }
                    if let Some((actual, expected)) = mismatch(import, version, entry) {
                        return Err(refuse(
                            &context(),
                            format!(
                                ": member {} imports {symbol} as {actual}, which the list of {library} gives as {expected}",
                                member.name,
                            ),
                        ));
                    }
                    used.insert(library);
                }
            }
            if unused.is_none()
                && let Some(library) = system.iter().find(|name| !used.contains(name.as_str()))
            {
                unused = Some((context(), library));
            }
        }
        if let Some((context, library)) = unused {
            return Err(refuse(
                &context,
                format!(" declares system library {library} and imports nothing from it",),
            ));
        }
        Ok(())
    }

    fn find_import<'a>(
        &self,
        recipe: &'a LinkRecipe,
        name: &[u8],
        base: &[u8],
        version: Option<&[u8]>,
        system: &[String],
    ) -> Option<(&'a str, &'a SystemSymbol, bool)> {
        let name = std::str::from_utf8(name).ok()?;
        let base = std::str::from_utf8(base).ok()?;
        let mut undeclared = None;
        self.system_lists(recipe)
            .enumerate()
            .filter_map(|(index, (library, symbols))| {
                // Resolve the recorded spelling first. A known symbol carrying
                // another version still gets the recorded-mismatch diagnostic.
                let entry = symbols.get(name).or_else(|| {
                    version?;
                    symbols.get(base).or_else(|| {
                        let prefix = format!("{base}@");
                        let (key, entry) = symbols.range(prefix.clone()..).next()?;
                        key.starts_with(&prefix).then_some(entry)
                    })
                })?;
                let declared = index == 0
                    || system
                        .binary_search_by(|name| name.as_str().cmp(library))
                        .is_ok();
                Some((library, entry, declared))
            })
            // Shared weak exports can have several real owners. Prefer the base,
            // then a declared owner, before reporting an undeclared library.
            .find(|row| {
                if !row.2 {
                    undeclared.get_or_insert(*row);
                }
                row.2
            })
            .or(undeclared)
    }
}

fn mismatch<'a>(
    import: &Import,
    version: Option<&'a [u8]>,
    entry: &'a SystemSymbol,
) -> Option<(std::borrow::Cow<'a, str>, &'a str)> {
    if let (Some(kind), Some(expected)) = (&import.kind, &entry.kind)
        && kind != expected
    {
        return Some((kind_name(kind).into(), kind_name(expected)));
    }
    if let Some(version) = version {
        let expected = entry.version.as_deref().unwrap_or("unversioned");
        if entry.version.as_deref().map(str::as_bytes) != Some(version) {
            return Some((String::from_utf8_lossy(version), expected));
        }
    }
    None
}

fn kind_name(kind: &SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "function",
        SymbolKind::Object => "data object",
    }
}
