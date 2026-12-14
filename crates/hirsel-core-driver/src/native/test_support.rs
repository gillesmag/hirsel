use super::*;

pub use super::ImageUnitRead;
pub use super::entry_binding::{EntryAbi, entry_record};
pub use super::link::{command, direct_link};
pub use super::link_objects::Linked;
pub use super::options::{emit_unit, environment};
pub use super::{AFTER_CHECK, SEPARATE_IMAGE, UNIT};
pub use hirsel_core_ir::normal::EntryParameter;

pub mod release {
    pub use super::super::release::{
        PARTITION_PEAK, RELEASE_BUDGET, RELEASE_JOBS, RELEASE_LOWERED, RELEASE_PARTITION,
        RELEASE_PEAK, TAIL_FIXTURES, is_unit_record, join_modules,
    };
}
pub mod std_release {
    pub use super::super::std_release::adjacency_laws::{
        INSTALLED_REFUSED, capture, capture_installed, capture_std_only,
    };
    pub use super::super::std_release::{PREBUILT, StdSide};
}
pub mod slab {
    pub use super::super::slab::{hosts, runtime_names};
}
pub mod options {
    pub use super::super::options::optimized;
}
pub mod glue {
    pub use super::super::glue::Transient;
}

#[allow(clippy::too_many_arguments)]
pub fn link_objects(
    entry: &crate::native_entry::Plan<'_>,
    exports: &[&crate::PackExportDecl],
    objects: Vec<ObjectProduct>,
    archives: &crate::foreign_archive::LinkArchives,
    image: Option<&Store>,
    options: &NativeOptions,
    sources_digest: ContentHash,
    sources: impl FnOnce() -> io::Result<(Arc<hirsel_core_ir::source::SourceMap>, Option<ContentHash>)>,
    toolchain: ContentHash,
    recipe: crate::tool_inputs::LinkRecipe,
    closed_image: bool,
    counters: crate::reach::ReachCounters,
    record: impl FnOnce(ContentHash) -> io::Result<u64>,
    address: ContentHash,
    revisions: impl FnOnce() -> Result<BTreeMap<Identity, ContentHash>, NativeStop>,
    assembly: Option<link::Assembly>,
) -> Result<Linked, NativeStop> {
    super::link_objects(
        entry,
        exports,
        objects,
        archives,
        image,
        options,
        sources_digest,
        || sources().map(|(map, key)| (recipe_build::binding::Sources::Ready(map), key)),
        toolchain,
        recipe,
        closed_image,
        counters,
        record,
        address,
        revisions,
        assembly,
    )
}

pub fn native_inputs(
    product: &CheckProduct,
    options: &NativeOptions,
) -> io::Result<super::NativeInputs> {
    super::native_inputs(product, options)
}
pub fn reached_objects(
    product: &CheckProduct,
    entry: &DefPath,
    reached: &super::ReachedObjects<'_>,
    options: &NativeOptions,
) -> Result<Vec<ObjectProduct>, NativeStop> {
    product
        .emit_reached(entry, reached, options)
        .map(|(objects, _)| objects)
}
pub fn bind_entry_native(
    product: &CheckProduct,
    entry: &DefPath,
    options: &NativeOptions,
    inputs: &super::NativeInputs,
    damaged: &BTreeSet<Identity>,
) -> Result<(EntryAbi, Option<ObjectProduct>), NativeStop> {
    product.bind_entry_native(entry, options, inputs, damaged)
}
pub fn source_rows<'p>(
    product: &CheckProduct,
    items: &[&'p DefPath],
) -> io::Result<Vec<crate::native_sources::SourceRow<'p>>> {
    product.source_rows(items)
}
pub fn source_map(
    product: &CheckProduct,
    rows: &[crate::native_sources::SourceRow<'_>],
) -> io::Result<hirsel_core_ir::source::SourceMap> {
    product.source_map(rows)
}

pub fn fixture_entry_abi(
    recipe: hirsel_core_layout::Recipe,
    parameters: Vec<hirsel_core_ir::normal::EntryParameter>,
) -> EntryAbi {
    EntryAbi {
        recipe,
        parameters,
        exit_offset: None,
        error_text: None,
    }
}

#[cfg(feature = "native-test-fixtures")]
pub use super::object_product::fixture_object;
