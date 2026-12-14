//! Support for the separate native integration test binary. These names are
//! not available in the compiler that ships.

pub use crate::checked::RejectedCheck;

pub mod assembly_memory {
    pub use crate::assembly_memory::collect;
}
pub mod callable_variants {
    pub use crate::callable_variants::{PREPARE_CALLS, Roots, prepare};
}
pub mod check_index {
    pub use hirsel_core_check::check_index::{ProgramIndex, Row, SELECTION, forge_bodies};
}
pub mod layers {
    pub use hirsel_core_check::layers::{Probe, SELECTION};
}
pub mod native_object {
    pub use crate::native_object::{Instance, load, load_debug};
}
pub mod tool_inputs {
    pub use crate::tool_inputs::{LLVM_LIBRARY, toolchain};
}

pub mod native {
    pub use crate::native::test_support::*;
}

pub mod host_probes {
    pub use crate::host::testing::*;
}
pub mod detached {
    pub use crate::native_debug::detached::slots::root as slot_root;
    pub use crate::native_debug::detached::{
        assert_rl1_image_symbols, assert_stripped_release_elf, read_revision_note,
    };
}
pub mod foreign {
    pub use crate::foreign_archive::LinkArchives;
    pub mod contained {
        pub use crate::foreign_archive::contained::{compile_fixture, validate_module};
    }
}

pub mod entry {
    pub use crate::native_entry::testing::{RuntimeUses, check_linked_sites};
    pub use crate::native_entry::{Plan, launch_plan};
}

use crate::prelude::*;
use crate::{
    CheckProduct, CoreImage, Driver, NativeStop, Reachable, native::NativeOptions,
    native::ObjectProduct, native::Publication,
};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::Identity;
use std::{collections::BTreeMap, io, path::Path, sync::Arc};

pub fn reach_native<'r>(
    reached: &'r crate::native::ReachedObjects<'_>,
) -> &'r crate::native::NativeInputs {
    &reached.native
}
pub fn reach_record<'r>(reached: &'r Reachable<'_>) -> Option<&'r crate::reach::Use> {
    reached.reach.as_ref()
}
pub fn materialized<'r>(reached: &'r Reachable<'_>) -> &'r crate::instances::InstanceSet {
    &reached.materialized
}
pub fn revisions(reached: &Reachable<'_>) -> Result<BTreeMap<Identity, ContentHash>, NativeStop> {
    reached.revisions()
}
pub fn header<'p>(product: &'p CheckProduct, path: &DefPath) -> Option<&'p crate::Header> {
    product.headers.get(path)
}
pub fn entry_decl(product: &CheckProduct) -> &crate::entry_binding::EntryDecl {
    product.native_entry.as_ref().unwrap().1.as_ref().unwrap()
}
pub fn image_inputs(image: &CoreImage) -> io::Result<hirsel_core_resolve::CorpusManifest> {
    Ok(image.directory()?.inputs.clone())
}
pub fn image_has_body(image: &CoreImage, path: &DefPath) -> io::Result<bool> {
    image.has_body(path)
}
pub fn tripwires(product: &CheckProduct) -> io::Result<&Arc<hirsel_core_ir::law::Tripwires>> {
    product.tripwires()
}
pub fn driver_layers(driver: &mut Driver) -> &mut layers::Probe {
    &mut driver.layers
}
pub fn stored_debug(obj: &ObjectProduct) -> Option<(&crate::Store, hirsel_store::Bare)> {
    obj.debug_record.as_ref().map(|(s, k)| (s, *k))
}
pub fn slot_key(options: &NativeOptions, identity: ContentHash) -> io::Result<ContentHash> {
    options.slot_key(identity)
}
pub fn set_observed(
    options: &mut NativeOptions,
    observed: (
        crate::tool_inputs::Toolchain,
        crate::tool_inputs::LinkRecipe,
    ),
) {
    options.observed = Some(Arc::new(observed));
}
pub fn exec_bindings(
    options: &mut NativeOptions,
) -> &mut Vec<hirsel_pkg::exec_binding::ExecBinding> {
    &mut options.exec_grants
}
pub fn builder_id(public: [u8; 32]) -> ContentHash {
    crate::remote::Builder::new(public).id
}
pub fn read_reach(bytes: Vec<u8>) -> Option<crate::reach::Reach> {
    crate::reach::Reach::read(bytes)
}
pub fn std_side(
    publication: &Publication,
    options: &NativeOptions,
    library: Option<&Path>,
) -> Result<Option<native::std_release::StdSide>, NativeStop> {
    publication.std_side(options, library)
}
pub fn assemble_over(
    publication: Publication,
    options: &NativeOptions,
    counters: crate::ReachCounters,
    std: Option<native::std_release::StdSide>,
    library: Option<&Path>,
) -> Result<crate::BuildProduct, NativeStop> {
    publication.assemble_over(options, counters, std, library)
}
pub fn prebuilt_std(
    product: &CheckProduct,
    target: &str,
) -> Result<crate::native::std_release::PrebuiltStd, NativeStop> {
    product.prebuilt_std(target)
}

pub fn prebuild_std_roots(
    product: &CheckProduct,
    target: &str,
    store: crate::Store,
    roots: Vec<Identity>,
) -> Result<(), NativeStop> {
    product.prebuilt_std_into(target, store, roots)?.lower(None)
}

pub fn bump_inline_builtin(publication: &mut Publication, store: &crate::code_store::CodeStore) {
    publication.bump_inline_builtin(store);
}
pub fn assemble_place_image(
    publication: crate::code_admission::VerifiedRelease,
    options: &NativeOptions,
    library: &Path,
) -> Result<crate::BuildProduct, NativeStop> {
    publication.assemble_place_image_with(options, Default::default(), None, Some(library))
}
pub fn runtime_serving_recipe(
    release: &crate::code_admission::RuntimeRelease,
) -> &hirsel_mod::ServingRecipe {
    &release
        .closure
        .place
        .as_ref()
        .expect("admitted Place")
        .recipe
}
pub fn header_has_body(header: &crate::Header) -> bool {
    header.has_body
}
pub use crate::reach::HEAD_SECTIONS;
pub use crate::source_rows::sources_digest;

pub fn lent_std_bytes(std: &native::std_release::StdSide) -> Result<Vec<u8>, NativeStop> {
    std.lent_bytes()
}

pub fn object_is_staged(object: &ObjectProduct) -> bool {
    object.bytes.is_none()
}
pub fn stored_object(object: &ObjectProduct) -> Option<(crate::Store, hirsel_store::Bare)> {
    Some((object.store.clone()?, object.bare()))
}

pub use crate::native::test_support::fixture_object;

pub fn without_lent_std(std: native::std_release::StdSide) -> native::std_release::StdSide {
    crate::native::std_release::without_lent(std)
}
