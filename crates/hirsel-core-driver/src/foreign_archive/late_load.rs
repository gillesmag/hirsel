//! FFI-3 closure reviews are part of the launcher. A native package supplies
//! bytes and declarations, never its own P3 verdict.
use crate::code_admission::AdmissionError;
use crate::installation::{Flavour, Installed};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::release_recipe::Recipe;
use hirsel_core_layout::{Os, Target};

#[derive(Clone, Debug, serde::Serialize)]
pub struct ArchiveAudit {
    archive: ContentHash,
    target: String,
    review: Option<&'static Review>,
}

#[derive(Debug, serde::Serialize)]
struct Review {
    archive: &'static str,
    target: &'static str,
    direct_loads: &'static [&'static str],
    transitive_loads: &'static [&'static str],
    indirect_loads: &'static [&'static str],
    executable_allocations: &'static [&'static str],
}

const REVIEWS: &[Review] = &[
    // laws.c uses a private normal mutex, an unnamed semaphore and write(2).
    // Its only indirect callback is initialize_semaphore. The static pthread
    // cancellation paths use the kit's linked unwinder. The trace exercises
    // both uncontended and blocked waits, including forced unwind of a waiter.
    Review {
        archive: "ec5823989814d3ab5a0554b291f00720d91e3bcd9a4c952b01a02d9208cea7db",
        target: "x86_64-unknown-linux-gnu",
        direct_loads: &[],
        transitive_loads: &[],
        indirect_loads: &[],
        executable_allocations: &[],
    },
    // The amalgamation omits load_extension and localtime. SQL reaches the
    // registered in-image VFS, mutex and authorizer callbacks. The Linux VFS
    // uses openat2 and maps WAL-index bytes only as READ|WRITE. Its snprintf
    // formats are fixed narrow strings and a serial. It exports no callback
    // registration or sqlite3_auto_extension interface.
    Review {
        archive: "c97c768ac50cc6bfe01d72dc150a5ce8c952a888d07942ef9f09e09308ddc83d",
        target: "x86_64-unknown-linux-gnu",
        direct_loads: &[],
        transitive_loads: &[],
        indirect_loads: &[],
        executable_allocations: &[],
    },
];

pub(crate) use crate::tool_inputs::link_closure;

impl ArchiveAudit {
    pub(super) fn admitted(target: &str, archive: ContentHash) -> Self {
        let pin = archive.to_string();
        Self {
            review: REVIEWS
                .iter()
                .find(|r| r.target == target && r.archive == pin),
            target: target.to_owned(),
            archive,
        }
    }

    fn review(&self) -> Result<&Review, AdmissionError> {
        self.review
            .ok_or_else(|| self.refused("no qualified late-load closure audit"))
    }

    fn refused(&self, reason: &str) -> AdmissionError {
        AdmissionError::Refused(format!(
            "FFI-3: P3 refuses native archive sha256 {} for {}: {reason}",
            self.archive, self.target
        ))
    }

    /// An x86_64 Linux review covers the closure `compiler` ships reviewed; a
    /// build without that staged evidence qualifies none.
    pub fn require_p3(
        &self,
        compiler: CompilerIdentity,
        closure: ContentHash,
    ) -> Result<(), AdmissionError> {
        let review = self.review()?;
        let qualified = match Target::from_triple(review.target) {
            Some(Target::X86_64Linux) => compiler.reviewed_x86_closure(),
            Some(Target::Aarch64Linux | Target::Aarch64Darwin) => None,
            Some(Target::Aarch64Ios | Target::Aarch64IosSim) | None => None,
        };
        if qualified != Some(closure) {
            return Err(self.refused("the selected link closure is unqualified"));
        }
        if !(review.direct_loads.is_empty()
            && review.transitive_loads.is_empty()
            && review.indirect_loads.is_empty()
            && review.executable_allocations.is_empty())
        {
            return Err(self.refused("the closure requires late loads or executable allocation"));
        }
        Ok(())
    }
}

/// A review covers the complete native archive set. Joining separately reviewed
/// archives can change how their imports resolve.
pub(super) fn one_review(
    selected: &mut Option<ArchiveAudit>,
    archive: &ArchiveAudit,
) -> Result<(), AdmissionError> {
    archive.review()?;
    if selected
        .as_ref()
        .is_some_and(|prior| prior.archive != archive.archive)
    {
        return Err(archive.refused("the combined archive set is unqualified"));
    }
    *selected = Some(archive.clone());
    Ok(())
}

pub(super) fn linux(target: &str) -> bool {
    match Target::from_triple(target).map(Target::os) {
        Some(Os::Linux) => true,
        Some(Os::Macos | Os::Ios) | None => false,
    }
}

pub fn selected(recipe: &Recipe) -> Result<Option<ArchiveAudit>, AdmissionError> {
    if !linux(&recipe.launch.target) {
        return Ok(None);
    }
    let system =
        crate::tool_inputs::system::declared(&recipe.launch.target, &recipe.foreign_modules);
    crate::tool_inputs::system::require_place(&recipe.launch.target, &system)?;
    let mut selected = None;
    for leaf in recipe
        .foreign_modules
        .iter()
        .filter(|leaf| leaf.wasm().is_none())
    {
        let row = leaf
            .targets()
            .iter()
            .find(|row| row.target == recipe.launch.target)
            .ok_or(AdmissionError::Binding("missing native archive target"))?;
        one_review(
            &mut selected,
            &ArchiveAudit::admitted(&row.target, row.archive.hash),
        )?;
    }
    Ok(selected)
}

impl super::LinkArchives {
    pub(crate) fn require_place_p3(
        &self,
        compiler: CompilerIdentity,
        recipe: &crate::tool_inputs::LinkRecipe,
        runtime: ContentHash,
    ) -> Result<(), AdmissionError> {
        if !linux(&recipe.target) || !self.has_archives() {
            return Ok(());
        }
        let mut selected = None;
        for archive in self.closure_audits() {
            one_review(&mut selected, archive)?;
        }
        if let Some(audit) = selected {
            audit.require_p3(compiler, link_closure(recipe.identity, runtime))?;
        }
        Ok(())
    }
}

pub(crate) fn require_installed_p3(
    compiler: CompilerIdentity,
    recipe: &Recipe,
    recording: bool,
) -> Result<(), AdmissionError> {
    let Some(audit) = selected(recipe)? else {
        return Ok(());
    };
    let missing = || audit.refused("the launcher has no qualified installed link closure");
    let executable = hirsel_host_tools::compiler_executable()?;
    let installed = Installed::discover(&executable)?.ok_or_else(missing)?;
    let flavour = Flavour {
        record: recording,
        ..Flavour::PLAIN
    };
    let runtime = installed
        .runtime(&audit.target, flavour)
        .ok_or_else(missing)?;
    let link = installed.link(&audit.target).ok_or_else(missing)?;
    let (tools, recipe) = crate::tool_inputs::toolchain_for_runtime(
        &crate::native::Link::Installed(link),
        &audit.target,
        &runtime,
        installed.registered_runtime_digest(&audit.target, flavour)?,
    )?;
    audit.require_p3(compiler, link_closure(recipe.identity, tools.runtime))
}

/// A retained image is bound to the closure actually linked, even if its
/// launcher's current installation has changed.
pub fn require_stored_p3(
    compiler: CompilerIdentity,
    recipe: &Recipe,
    closure: ContentHash,
) -> Result<(), AdmissionError> {
    if let Some(audit) = selected(recipe)? {
        audit.require_p3(compiler, closure)?;
    }
    Ok(())
}

#[cfg(test)]
pub(crate) fn reviewed_pins(target: &str) -> impl Iterator<Item = &'static str> + '_ {
    REVIEWS
        .iter()
        .filter(move |review| review.target == target)
        .map(|review| review.archive)
}
