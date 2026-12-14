//! Compile explicit source and signature snapshots into published products.
#![cfg_attr(not(test), deny(clippy::disallowed_methods))]
#![cfg_attr(test, allow(clippy::disallowed_methods))]
#[macro_use]
mod prints;
pub mod app;
#[cfg(test)]
mod carried_law;
pub mod code_admission;
pub mod foreign_archive;
#[cfg(test)]
#[path = "host/front_reload_fixture.rs"]
mod front_reload_fixture;
mod image_unit;
pub mod installation;
pub mod native;
pub mod native_debug;
pub mod native_entry;
mod native_facts;
mod native_object;
pub mod native_sources;
mod prebuild;
pub mod remote;
pub mod resident_link;
#[cfg(test)]
mod secret_prompt_fixture;
#[cfg(test)]
mod terminal_fixture;
pub mod test_eval;
#[cfg(any(test, feature = "native-test-fixtures"))]
#[path = "../tests/support/mod.rs"]
pub mod test_fixtures;
pub mod test_inputs;
#[cfg(feature = "native-test-fixtures")]
#[doc(hidden)]
pub mod testing;
mod tool_inputs;
#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod closure_laws;
pub mod compute;
mod dev_retained;
#[cfg(test)]
mod edit_history_laws;
pub mod link_batch;
#[cfg(test)]
mod tests;

use checked::AuthorityReport;
use foreign_binding::ForeignModules;
use hirsel_code_admission::placement;
pub use hirsel_core_check::diagnostics::*;
pub use hirsel_core_check::source_rows::TripwireRow;
pub use hirsel_core_check::{
    AssemblyRecord, BuildProduct, CheckProduct, CheckRequest, CoreImage, DEFAULT_INSTANCE_LIMIT,
    DamagedBody, DefinitionKey, DefinitionProduct, Driver, ExportSelection, FileProduct, GapStop,
    Header, InstanceLimit, InstanceStop, LibraryInput, Measurements, Meter, NativeStop, OutputKind,
    PackExportDecl, PackageProduct, ReachCounters, Reachable, Stage, Store, Units, allowlist,
    build_product, checked, code_store, collect_instances, core_declarations, core_inventory,
    decode, default_target, dev_build, diagnostics, editor_cache, encode, entry_binding,
    exec_launch, executable, foreign_header, grant_insertion, guest_cache, host, image,
    is_recoverable_damaged_body, module_placement, native_stop, package, parse_cache, product,
    publication_proof, reach, reachability, remote_access, request_record, store_retain,
    validation, working_sets,
};
use hirsel_core_check::{
    assembly_memory, body, callable_variants, codec_schema, entry_show, foreign_binding,
    install_info, instance_record, instance_walk, instances, pass_facts, program_exports,
    read_only_map, source_delta, source_rows, unsupported_reach,
};
use hirsel_core_ids::{ContentHash, DefPath, PackageId, encoding};
use hirsel_core_ir::Module;
use hirsel_core_resolve::{CorpusManifest, PackageManifest};
use hirsel_meter as meter;
use hirsel_store as store;
use program_exports::ProgramExportRole;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::{io, path::Path, path::PathBuf, sync::Arc};

pub mod prelude {
    pub use crate::compute::ComputeDriver;
    pub use crate::dev_retained::DevRetainedBuild;
    pub use crate::installation::profiles::ProfilesDriver;
    pub use crate::native::NativeProduct;
    pub(crate) use crate::native::NativeSteps;
    pub(crate) use crate::native::instance_emit::InstanceEmitProduct;
    pub use crate::native::module::NativeModuleProduct;
    pub(crate) use crate::native::options::OptionsProduct;
    pub use crate::native::reached::ReachedProduct;
    pub(crate) use crate::native::reached::ReachedReach;
    pub(crate) use crate::native::reached::ReachedSteps;
    pub use crate::native::recipe_build::ReleasePublicationProduct;
    pub(crate) use crate::native::recipe_build::ReleasePublicationSteps;
    pub(crate) use crate::native::recipe_build::assembly::prebuild::ReleasePrebuildProduct;
    pub use crate::native::recipe_build::foreign::ReleaseRecipeForeignProduct;
    pub(crate) use crate::native::recipe_build::foreign::ReleaseRecipeForeignSteps;
    pub use crate::native::recipe_build::place_image::PlaceImageProduct;
    pub(crate) use crate::native::recipe_build::placement::ReleasePlacementProduct;
    pub(crate) use crate::native::recipe_build::release_units::ReleaseUnitsProduct;
    pub use crate::native::staged::StagedProduct;
    pub use crate::native::staged::cranelift::StagedCraneliftProduct;
    pub(crate) use crate::native::std_release::StdReleaseProduct;
    pub(crate) use crate::native::std_release::image::ImageProduct;
    pub use crate::native::variant_publish::VariantPublishVariant;
    pub use crate::native_debug::bundle::BundleProduct;
    pub(crate) use crate::native_entry::NativeEntryProduct;
    pub use crate::native_sources::NativeSourcesProduct;
    pub(crate) use crate::native_sources::NativeSourcesSteps;
    pub use crate::prebuild::PrebuildProduct;
    pub(crate) use crate::prebuild::PrebuildSteps;
    pub use crate::test_eval::TestEvalProduct;
    pub use crate::test_inputs::TestInputsProduct;
}
