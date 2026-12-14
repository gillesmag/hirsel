//! Native products compose the checked body and the two engines directly.
use super::*;
use crate::prelude::*;
use crate::store::Bare;
use crate::tool_inputs::system::source_link;
use hirsel_core_ir::Identity;
use hirsel_core_ir::normal::EntryParameter;
use hirsel_core_layout::{Layout, OutputKind, Recipe};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

#[path = "native_archive.rs"]
mod archive;
mod atom_executable;
#[path = "entry_cleanup.rs"]
mod cleanup;
mod entry_binding;
use crate::entry_binding::EntryDecl;
use entry_binding::{ENTRY_SCHEMA, EntryRecord, entry_abi, entry_record};
pub(crate) use entry_binding::{EntryAbi, bound_entry_abi, cleanup_identity};
#[path = "native_link.rs"]
mod link;
#[path = "link_input.rs"]
pub(crate) mod link_input;
#[path = "native_module.rs"]
pub(super) mod module;
#[path = "object_product.rs"]
mod object_product;
#[path = "release_publication.rs"]
pub mod recipe_build;
pub use crate::prebuild::Prebuilt;
pub use crate::tool_inputs::link_driver;
pub use recipe_build::Publication;
#[path = "recipe_grants.rs"]
pub mod recipe_grants;
#[path = "recipe_groups.rs"]
pub(crate) mod recipe_groups;
#[path = "release_native.rs"]
pub(crate) mod release;
#[path = "slab.rs"]
mod slab;
#[path = "std_release.rs"]
pub(crate) mod std_release;
use cleanup::result_cleanup;
pub(crate) mod glue;
mod table;
pub(crate) use link::command;
pub(crate) use link::{direct_link, direct_link_collecting};
pub use object_product::ObjectProduct;
use table::Table;
pub(crate) mod instance_emit;
pub(crate) mod options;
pub(crate) mod reached;
pub use reached::ReachedObjects;
pub(crate) use reached::build_target;
mod request_tuple;
pub(crate) use request_tuple::native_tuple;
pub use request_tuple::record_request;
pub(crate) mod staged;
pub(crate) mod variant_publish;
pub use options::BuildProduct;
pub use options::{EntryProvider, Link, NativeOptions, ReplayPlan, placement};
pub use staged::{StagedObjectBuild, StagedObjects};

#[cfg(any(test, feature = "native-test-fixtures"))]
std::thread_local! {
    /// A pass the release image runs on its joined module after its own
    /// passes, before it reads the module's coverage sites: a test stands in
    /// for a later pass that changes a unit's blocks.
    pub(crate) static RELEASE_PASS: std::cell::Cell<Option<fn(&mut Module)>> = const { std::cell::Cell::new(None) };
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Backend {
    Cranelift,
    Llvm,
}
impl Backend {
    pub fn resolve(
        backend: Option<Self>,
        release: bool,
        goal: Option<hirsel_core_ids::CodegenProfile>,
    ) -> (Self, hirsel_core_ids::CodegenProfile) {
        let profile =
            goal.unwrap_or_else(|| hirsel_core_ids::CodegenProfile::native_default(release));
        (
            backend.unwrap_or(if profile.optimized() {
                Self::Llvm
            } else {
                Self::Cranelift
            }),
            profile,
        )
    }

    pub fn supports_target(self, triple: &str) -> bool {
        match self {
            Self::Cranelift => hirsel_cranelift::core::supports_target(triple),
            Self::Llvm => hirsel_llvm_lazy::core::supports_target(triple),
        }
    }
}
impl std::str::FromStr for Backend {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "cranelift" => Ok(Self::Cranelift),
            "llvm" => Ok(Self::Llvm),
            _ => Err("expected cranelift or llvm"),
        }
    }
}

pub use crate::native_stop::NativeStop;
/// Dev Cranelift allocator totals of this process (`hirsel-build-work`).
pub use hirsel_cranelift::core::allocator_counts as cranelift_allocator_counts;
impl Backend {
    /// How a module this backend builds places its cells: a development backend leaves
    /// room for edits, a release backend packs.
    pub fn density(self) -> hirsel_mod::Density {
        match self {
            Self::Cranelift => hirsel_mod::Density::Edit,
            Self::Llvm => hirsel_mod::Density::Packed,
        }
    }
}
/// The libLLVM an LLVM object's key takes (`tool_inputs::llvm_library`):
/// none for Cranelift, which is part of the compiler executable.
fn engine_library(backend: Backend) -> io::Result<Option<ContentHash>> {
    matches!(backend, Backend::Llvm)
        .then(crate::tool_inputs::llvm_library)
        .transpose()
}
pub use hirsel_core_ids::encoding::key;
/// An ELF debug alias's key (`__hirsel_debug_<key>_<section>`). The object and
/// part cache keys name the libLLVM file, as they must: what the engine emits
/// is a function of it. The alias is only a name the link keeps for the debug
/// rows, so it derives from content that file never enters — what the part's
/// bitcode records or the instance the object is emitted for — and a Linux
/// executable does not differ by the engine file.
pub(crate) fn debug_alias(content: &[u8]) -> ContentHash {
    ContentHash::of_parts("hirsel.core-debug-alias.v1", [content])
}
pub fn selection(hash: ContentHash) -> String {
    hash.to_string()
}
use options::{emit_bound, emit_unit, environment_key};
pub(crate) use options::{environment, image_slot_key};
/// A build's native inputs: its toolchain and link recipe, and for a
/// Cranelift development build the instance records its walk reads.
pub struct NativeInputs {
    pub toolchain: crate::tool_inputs::Toolchain,
    pub recipe: crate::tool_inputs::LinkRecipe,
    pub records: Option<crate::instances::Records>,
    pub library: Option<Store>,
}
pub(crate) fn native_inputs(
    product: &CheckProduct,
    options: &NativeOptions,
) -> io::Result<NativeInputs> {
    let (toolchain, recipe) = match &options.observed {
        Some(observed) => observed.as_ref().clone(),
        None if options.output_kind == OutputKind::Module => {
            crate::tool_inputs::module_toolchain(&options.target)
        }
        None => crate::tool_inputs::native_toolchain(options)?,
    };
    let library = (product.image.as_ref())
        .map(|i| {
            let cache = Store::library(&options.cas, &i.store_root(), i.identity)?;
            io::Result::Ok(match &options.platform {
                Some(pack) => pack.dev_store(cache),
                None => cache,
            })
        })
        .transpose()?;
    // LLVM development objects keep the v4 key, and LLVM release reads full IR.
    let records = if matches!(options.backend, Backend::Cranelift) && !options.codegen.optimized() {
        let env = environment(options, toolchain.runtime)?;
        Some(crate::instances::Records {
            digest: ContentHash::of_parts("hirsel.core-environment.v1", [&env[..]]),
            env,
            store: Store::cas(&options.cas)?,
            library: library.clone(),
            remote: crate::remote::for_build(options)
                .map(|remote| remote as Arc<dyn crate::remote_access::InstanceRemote>),
            load: crate::remote::load_instance,
        })
    } else {
        None
    };
    Ok(NativeInputs {
        toolchain,
        recipe,
        records,
        library,
    })
}

pub(crate) use link_objects::Linked;

struct Emitted {
    objects: Vec<ObjectProduct>,
    /// The image was specialized for the hirsel launcher alone entering it
    /// (`step_contexts::specialize`): the entry runs with no step bound current.
    closed_image: bool,
    launch_digest_unused: bool,
    release_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    release_debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
}

pub trait NativeProduct {
    /// The objects of `entry`'s reached closure: each checked body as an
    /// independent development object, or, for an optimised LLVM build, the
    /// release image parts of the closure over the release std, and the std's
    /// objects.
    fn emit_reachable(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<Vec<ObjectProduct>, NativeStop>;

    /// Build through the real process runtime. Unsupported checker/entry products
    /// stop explicitly; no alternate scalar-main or interpreter path exists.
    fn build(&self, entry: &DefPath, options: &NativeOptions) -> Result<BuildProduct, NativeStop>;

    /// The entry's declaration part, bound by check.
    fn entry_decl(&self, entry: &DefPath) -> Result<&EntryDecl, NativeStop>;

    /// PROG-3: the text program for the checked entry's error value, placed on
    /// `module`'s rows with `dest` its `Result`; `None` when `E` is `Exit`.
    fn entry_error_text(
        &self,
        entry: &DefPath,
        module: &Module,
        dest: usize,
    ) -> Result<Option<hirsel_core_layout::show::Show>, String>;
}

impl NativeProduct for CheckProduct {
    fn emit_reachable(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<Vec<ObjectProduct>, NativeStop> {
        if !options.llvm_release() {
            let reached = self.reachable_objects(entry, options)?;
            let inputs = &reached.native;
            self.preflight_foreign_link(&reached, entry, options, inputs)?;
            let (objects, _) = self.emit_reached(entry, &reached, options)?;
            return Ok(objects);
        }
        let reached = self.reachable_recipe(entry, options)?;
        let inputs = native_inputs(self, options)?;
        self.preflight_foreign_link(&reached, entry, options, &inputs)?;
        reached.require_native(self, entry, options)?;
        let root = Identity::plain(entry.clone());
        let code = crate::code_store::CodeStore::cache(&options.cas)?;
        let released = self.release_units(
            &root,
            &reached,
            &code,
            None,
            None,
            recipe_build::UnitPreparation::Eager,
            options.coverage.as_ref(),
        )?;
        let (mut units, files) = (released.units, released.files);
        drop(reached);
        let generator = (inputs.toolchain.runtime, None, &[][..]);
        let library = self.image.as_ref().map(|image| image.store_root());
        let std = std_release::std_side(&units, &root, library.as_deref(), options, &files)?;
        units.retain(|identity, _| identity == &root || !std.roots.contains(identity));
        let none = BTreeMap::new();
        recipe_build::bind_annexes(&mut units, &none, &std.points, &files, true, None)?;
        let store = Store::cas(&options.cas)?;
        Ok(release::release_objects(units, &root, std, options, generator, &store, false)?.objects)
    }

    fn build(&self, entry: &DefPath, options: &NativeOptions) -> Result<BuildProduct, NativeStop> {
        if options.llvm_release() || options.output_kind == OutputKind::StaticLibrary {
            let reached = self.reachable_recipe(entry, options)?;
            let options = options.with_bound_exec()?;
            let code = crate::code_store::CodeStore::cache(&options.cas)?;
            let publication = self.publish_release(
                entry,
                &reached,
                &options,
                &code,
                hirsel_core_ids::launch::DEFAULT_N_PLACE,
            )?;
            let counters = reached.counters;
            drop(reached);
            let library = self.image.as_ref().map(|image| image.store_root());
            publication.assemble_with(&options, counters, library.as_deref())
        } else {
            let mut reached = self.reachable_objects(entry, options)?;
            self.build_objects(entry, &mut reached, options)
        }
    }

    fn entry_decl(&self, entry: &DefPath) -> Result<&EntryDecl, NativeStop> {
        let binding = self
            .native_entry
            .as_ref()
            .filter(|(path, _)| path == entry)
            .map(|(_, decl)| decl)
            .or_else(|| self.test_entries.get(entry))
            .ok_or_else(|| {
                NativeStop::Entry("no checked entry selected for this definition".into())
            })?;
        binding.as_ref().map_err(|e| NativeStop::Entry(e.clone()))
    }

    fn entry_error_text(
        &self,
        entry: &DefPath,
        module: &Module,
        dest: usize,
    ) -> Result<Option<hirsel_core_layout::show::Show>, String> {
        let decl = self.entry_decl(entry).map_err(|e| e.to_string())?;
        let recipes =
            hirsel_core_layout::compute(&module.types).map_err(|_| "invalid entry layout")?;
        decl.error
            .as_ref()
            .map(|e| crate::entry_show::place(e, &module.types, &recipes, dest))
            .transpose()
            .map_err(String::from)
    }
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub struct ImageUnitRead {
    pub key: ContentHash,
    pub store: crate::Store,
    pub unit: crate::store::Bare,
    pub prelinked: bool,
}

#[cfg(any(test, feature = "native-test-fixtures"))]
thread_local! {
    /// The image unit the last link on this thread read.
    pub static UNIT: std::cell::RefCell<Option<ImageUnitRead>> =
        const { std::cell::RefCell::new(None) };
    /// Set: a link reads the image objects one by one, not as their unit.
    pub static SEPARATE_IMAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Runs between the objects' check and the linker's spawn, with the objects.
    pub static AFTER_CHECK: std::cell::RefCell<Option<Box<dyn FnMut(&[&ObjectProduct])>>> =
        const { std::cell::RefCell::new(None) };
}

mod link_objects;
mod steps;
use link_objects::link_objects;
pub(crate) use steps::NativeSteps;

#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) mod test_support;
