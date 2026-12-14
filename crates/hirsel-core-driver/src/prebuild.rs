//! An installation's prebuilt objects. Every program-independent instance of
//! an image's packages is emitted once, for the development engine and a
//! request's default options ([`NativeOptions::development`]), by the walk and
//! emission a program's build runs, into the image's own native store: a
//! program's first build then finds each of them under the key it computes
//! itself. Each is emitted both as a `run` links it and as a recipe's
//! assembly (`build`) links it. Program-independent means a plain identity (no
//! dictionaries, no closures) of a non-generic function the image checked
//! whole; the set is read from the image, never listed.
use super::*;
use crate::native::{Link, NativeOptions, NativeStop};
use crate::prelude::*;
use hirsel_core_ir::Identity;

/// What one prebuild found and emitted.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Prebuilt {
    /// Plain instances of the image's non-generic functions.
    pub instances: usize,
    /// Of them, those whose object was compiled now, not already stored.
    pub compiled: usize,
    /// Of their recipe objects, those compiled now, not already stored.
    pub recipe_compiled: usize,
    /// Non-generic functions skipped: a body the image refused, or one whose
    /// instance stops, which a program's build stops on too.
    pub skipped: usize,
}

pub trait PrebuildProduct {
    /// Emit every plain instance of this product's image for a development
    /// request on `target` linking `runtime` with `link`; `scratch` holds what
    /// the emission writes outside the image's store.
    fn prebuild(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<Prebuilt, NativeStop>;
}

pub(crate) trait PrebuildSteps {
    /// Share the immutable image tables, but release decoded bodies, files and
    /// materialization memo entries when a batch of offline work finishes.
    fn prebuild_batch(&self, image: &CoreImage) -> Self;

    /// The fixed roots of the checked library, shared by both native engines.
    /// A template or a refused body has no program-independent machine code.
    fn fixed_library_roots(
        &self,
        include: impl Fn(&PackageId) -> bool,
    ) -> Result<Vec<Identity>, NativeStop>;

    fn prepare_library(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<(Prebuilt, crate::installation::PreparedLibrary), NativeStop>;

    fn prepare_fixed_library(
        &self,
        image: &CoreImage,
        options: &NativeOptions,
        library: &Store,
        roots: Vec<Identity>,
    ) -> Result<(Prebuilt, crate::installation::PreparedLibrary), NativeStop>;
}

impl PrebuildProduct for CheckProduct {
    fn prebuild(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<Prebuilt, NativeStop> {
        self.prepare_library(target, runtime, link, scratch)
            .map(|(report, _)| report)
    }
}

impl PrebuildSteps for CheckProduct {
    fn prebuild_batch(&self, image: &CoreImage) -> Self {
        Self {
            image: Some(Arc::new(image.prebuild_reader())),
            shared: Arc::default(),
            ..self.clone()
        }
    }

    fn fixed_library_roots(
        &self,
        include: impl Fn(&PackageId) -> bool,
    ) -> Result<Vec<Identity>, NativeStop> {
        let image = self.image.as_ref().ok_or_else(|| {
            NativeStop::Entry("a library prebuild requires a checked image".into())
        })?;
        let directory = image.directory()?;
        let mut roots = Vec::new();
        for (definition, &record) in directory
            .definitions
            .iter()
            .filter(|(d, _)| include(&d.0.package))
        {
            let body = image.read_body(&directory, definition, record)?;
            if body.check.function.is_some() && body.check.template.is_none() {
                roots.push(Identity::plain(definition.clone()));
            }
        }
        roots.sort();
        Ok(roots)
    }

    fn prepare_library(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<(Prebuilt, crate::installation::PreparedLibrary), NativeStop> {
        let image = self
            .image
            .as_ref()
            .ok_or_else(|| NativeStop::Entry("a prebuild emits an image's instances".into()))?;
        let library = Store::cas_artifact(
            &image
                .store_root()
                .join(crate::native::recipe_build::LIBRARY_OBJECTS),
        )?;
        let options = NativeOptions::development(
            self.compiler,
            target,
            runtime,
            link,
            scratch.join("program"),
            crate::store::collect::user()?,
        );
        self.prepare_fixed_library(
            image,
            &options,
            &library,
            self.fixed_library_roots(|_| true)?,
        )
    }

    fn prepare_fixed_library(
        &self,
        image: &CoreImage,
        options: &NativeOptions,
        library: &Store,
        roots: Vec<Identity>,
    ) -> Result<(Prebuilt, crate::installation::PreparedLibrary), NativeStop> {
        let mut inputs = crate::native::native_inputs(self, options).map_err(NativeStop::Input)?;
        inputs.library = Some(library.clone());
        if let Some(records) = &mut inputs.records {
            records.library = Some(library.clone());
        }
        let mut materialized = crate::instances::InstanceSet::default()
            .materialize_hits()
            .for_target(Some(
                crate::native::build_target(options).map_err(NativeStop::Input)?,
            ));
        let mut resolver = hirsel_core_materialize::Resolver::default();
        let mut prebuilt = Prebuilt::default();
        let no_damage = std::collections::BTreeSet::new();
        let mut instances = Vec::new();
        for key in roots {
            match self.instance_step(
                &key,
                options.instances(),
                &mut materialized,
                inputs.records.as_ref().map(|records| {
                    let expand = crate::instances::Expand {
                        prior: None,
                        changed: &[],
                        damaged: &no_damage,
                    };
                    (records, expand)
                }),
                &mut resolver,
            ) {
                Ok(_) => instances.push(key),
                Err(_) => prebuilt.skipped += 1,
            }
        }
        let mut prepared = crate::installation::PreparedLibrary::new(
            self.compiler.0,
            image.identity,
            &options.target,
        );
        let mut items = Vec::new();
        for identity in &instances {
            items.extend(materialized.get(identity).anchored_items()?);
        }
        let sources = self.native_sources(&items)?;
        let positions = sources.positions();
        for identity in &instances {
            let instance = materialized.get(identity);
            prepared.verify_unit(
                &instance.code.shared(),
                instance.annex(&positions)?.encode(),
            )?;
        }
        let (objects, _) =
            self.emit_instances(&instances, &materialized, &inputs, None, options)?;
        prebuilt.instances = objects.len();
        prebuilt.compiled = objects.iter().filter(|o| o.compiled).count();
        prebuilt.recipe_compiled =
            self.prebuild_recipe_objects(&instances, &materialized, options, library)?;
        Ok((prebuilt, prepared))
    }
}
