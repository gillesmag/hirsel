use crate::request::output::Output;
use hirsel_core_driver::CheckProduct;
use hirsel_core_ids::PackageId;
use hirsel_core_ids::hirsel_version::Core;
use hirsel_pkg::installed::running_version;
use hirsel_pkg::package_content::{Id, PackageArchive};
use hirsel_pkg_registry::package_resolve::Resolution;
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::request) struct Minimums {
    pub declared: Option<Core>,
    same_core: BTreeSet<PackageId>,
}

impl Minimums {
    pub(in crate::request) fn archive(&mut self, archive: &PackageArchive) -> std::io::Result<()> {
        let declared = archive.entries[&archive.head].content.min_hirsel;
        self.declared = (declared != Core::LOCAL).then_some(declared);
        let running = running_version()?;
        if running.rolling_channel().is_some() {
            self.same_core
                .extend(archive.entries.values().filter_map(|library| {
                    (library.content.min_hirsel == running.core())
                        .then(|| library.content.id.compiler_id())
                }));
        }
        Ok(())
    }

    pub(in crate::request) fn resolution(
        &mut self,
        resolved: &Resolution,
        selected: &Id,
    ) -> std::io::Result<()> {
        self.declared = resolved.minimum(selected);
        let running = running_version()?;
        if running.rolling_channel().is_some() {
            self.same_core.extend(
                resolved
                    .workspace
                    .members
                    .keys()
                    .chain(resolved.published.keys())
                    .filter(|id| resolved.minimum(id) == Some(running.core()))
                    .map(|id| id.compiler_id()),
            );
        }
        Ok(())
    }

    pub(in crate::request) fn append(
        &self,
        product: &CheckProduct,
        output: &mut Output<'_>,
    ) -> std::io::Result<()> {
        if !output.accepted && !self.same_core.is_empty() {
            let running = running_version()?;
            let Some(channel) = running.rolling_channel() else {
                return Ok(());
            };
            let reported: BTreeSet<_> = product
                .diagnostics
                .iter()
                .map(|row| product.index.module_path(row.primary.module).package)
                .filter(|id| self.same_core.contains(id))
                .collect();
            let minimum = running.core();
            for id in reported {
                output.diagnostics.push(hirsel_envelope::Diagnostic::note(
                    hirsel_envelope::DiagnosticKind::Refusal,
                    hirsel_envelope::RefusalCode::CheckRefused,
                    format!("{}@{} requires Hirsel {minimum}, which this {channel} build ({running}) may predate; run: hirsel upgrade --channel {channel}", id.name, id.version),
                ));
            }
        }
        Ok(())
    }
}
