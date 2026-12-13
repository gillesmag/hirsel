//! Validate a sealed archive's own objects before any use as a link input.
use crate::code_admission::AdmissionError;
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::decode::{Debit, DecodeBudget};
use hirsel_core_ir::release_recipe::{ForeignCode, ForeignLeaf, ForeignTarget, ObjectRef};
use hirsel_core_resolve::{ForeignArchiveCapture, ForeignModuleCapture};
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) mod contained;
mod imports;
pub mod late_load;
#[cfg(test)]
mod macho;

/// A sealed archive or module as the release recipe names it.
pub(crate) fn archive_ref(row: &ForeignArchiveCapture) -> ObjectRef {
    ObjectRef {
        hash: ContentHash(row.pin.0),
        len: row.bytes.len() as u64,
    }
}

/// The recipe's `Foreign` bindings that carry FFI-1's launch rules: a
/// binding whose pin is a contained module's gives no process authority, so
/// it needs no `--grant` approval and writes no `foreign:` line (FFI-14).
pub fn native_bindings(
    recipe: &hirsel_core_ir::release_recipe::Recipe,
) -> impl Iterator<Item = &hirsel_core_ir::release_recipe::GrantBinding> {
    let contained =
        |pin: ObjectRef| (recipe.foreign_modules.iter()).any(|leaf| leaf.wasm() == Some(pin));
    recipe.launch.grants.iter().filter(move |grant| {
        grant.kind == hirsel_core_ids::launch::GrantKind::Foreign
            && !grant.archive.is_some_and(contained)
    })
}

/// A module's code as the release recipe records it: its thread declaration and
/// archives by target, or its one contained module and import table (FFI-2,
/// FFI-10, FFI-16).
pub(crate) fn recipe_code(
    capture: &ForeignModuleCapture,
    imports: impl FnOnce() -> hirsel_core_ir::release_recipe::ContainedImports,
) -> ForeignCode {
    match &capture.code {
        hirsel_core_resolve::ForeignCode::Native { thread, archives } => ForeignCode::Native {
            thread: *thread,
            targets: archives
                .iter()
                .map(|(target, row)| ForeignTarget {
                    target: target.clone(),
                    archive: archive_ref(row),
                    system: row.system.clone(),
                })
                .collect(),
        },
        hirsel_core_resolve::ForeignCode::Wasm { module: row, .. } => ForeignCode::Wasm {
            module: archive_ref(row),
            imports: imports(),
        },
    }
}

/// FFI-3: a linked module's archive for `target`, of its `archives`.
pub(crate) fn select<'a>(
    module: &DefPath,
    archives: &'a BTreeMap<String, ForeignArchiveCapture>,
    target: &str,
) -> Result<&'a ForeignArchiveCapture, AdmissionError> {
    archives.get(target).ok_or_else(|| {
        let targets = if archives.is_empty() {
            "none".into()
        } else {
            archives
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        };
        AdmissionError::Refused(format!(
            "FFI-3: {} has no archive for target {target}; its archives are for {targets}",
            module
        ))
    })
}

pub(crate) use hirsel_code_admission::foreign::seal;
use hirsel_code_admission::foreign::{
    ArchiveInputs, c_name, collision, context, elf_version, refuse,
};

#[derive(Default)]
pub struct LinkArchives {
    inputs: ArchiveInputs,
    audits: BTreeMap<ContentHash, late_load::ArchiveAudit>,
}

pub(crate) struct ForeignDefinitions<'a>(
    pub(crate) hirsel_code_admission::foreign::ForeignDefinitions<'a>,
);

impl LinkArchives {
    pub(super) fn from_checked(
        inputs: ArchiveInputs,
        recipe: &hirsel_core_ir::release_recipe::Recipe,
    ) -> Self {
        let audits = inputs
            .native_pins()
            .map(|pin| {
                (
                    pin,
                    late_load::ArchiveAudit::admitted(&recipe.launch.target, pin),
                )
            })
            .collect();
        Self { inputs, audits }
    }

    pub fn admit(
        &mut self,
        object: ObjectRef,
        leaf: &ForeignLeaf,
        target: &str,
        path: Option<&str>,
        budget: &Debit<'_>,
        bytes: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<(), AdmissionError> {
        self.inputs
            .admit(object, leaf, target, path, budget, bytes)?;
        self.audits
            .entry(object.hash)
            .or_insert_with(|| late_load::ArchiveAudit::admitted(target, object.hash));
        Ok(())
    }

    pub(crate) fn contain(&mut self, pin: ContentHash, artifact: Vec<u8>) {
        self.inputs.contain(pin, artifact);
    }

    pub(crate) fn listed_budget(&self) -> DecodeBudget {
        self.inputs.listed_budget()
    }
    pub(crate) fn system_libraries(&self) -> BTreeSet<&str> {
        self.inputs.system_libraries()
    }
    pub(crate) fn closure_audits(&self) -> impl Iterator<Item = &late_load::ArchiveAudit> {
        self.audits.values()
    }
    pub(crate) fn has_archives(&self) -> bool {
        self.inputs.has_archives()
    }
    pub(crate) fn pins(&self) -> impl Iterator<Item = ContentHash> + '_ {
        self.inputs.pins()
    }
    pub(crate) fn artifact(&self, pin: ContentHash) -> Option<&[u8]> {
        self.inputs.artifact(pin)
    }
    pub(crate) fn definitions(
        &self,
        budget: &Debit<'_>,
    ) -> Result<ForeignDefinitions<'_>, AdmissionError> {
        self.inputs.definitions(budget).map(ForeignDefinitions)
    }
    pub(crate) fn read_archives(&self) -> std::io::Result<Vec<(String, Vec<u8>)>> {
        self.inputs.read_archives()
    }

    pub(crate) fn link_recipe<'a>(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        recipe: &'a crate::tool_inputs::LinkRecipe,
        runtime: ContentHash,
        output: hirsel_core_layout::OutputKind,
    ) -> &'a crate::tool_inputs::LinkRecipe {
        if output == hirsel_core_layout::OutputKind::StaticLibrary
            || self.require_place_p3(compiler, recipe, runtime).is_err()
        {
            recipe.native_foreign.as_deref().unwrap_or(recipe)
        } else {
            recipe
        }
    }

    /// Check the actual generated inputs, the files `inputs` and the object
    /// bytes `members` the link bundles, then give LLD only the sealed
    /// descriptors. The owner lives across LLD's invocation.
    pub fn append_link_inputs(
        &self,
        inputs: &mut Vec<PathBuf>,
        members: &[crate::native::link_input::Member],
        runtime: &Path,
        recipe: &crate::tool_inputs::LinkRecipe,
    ) -> Result<(), AdmissionError> {
        if !self.inputs.has_archives() {
            return Ok(());
        }
        let mut symbols = self.definitions(&self.listed_budget().debit())?;
        symbols.check_tool_inputs(runtime, recipe)?;
        for input in inputs.iter() {
            symbols.check_link_input(&std::fs::read(input)?, "the generated code")?;
        }
        for member in members {
            symbols.check_link_input(member, "the generated code")?;
        }
        symbols.check_imports(recipe)?;
        self.inputs.append_paths(inputs)?;
        Ok(())
    }
}

/// The binary inputs of the toolchain's recipe.
pub(crate) fn recipe_binaries(
    recipe: &crate::tool_inputs::LinkRecipe,
    macho: bool,
) -> std::io::Result<Vec<PathBuf>> {
    Ok(if macho {
        recipe.binaries.clone()
    } else {
        hirsel_native_link::link_closure::closure(
            &recipe.args,
            crate::tool_inputs::INPUT_MARKER,
            true,
        )?
        .binaries
    })
}
