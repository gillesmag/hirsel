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

impl CheckProduct {
    /// Emit every plain instance of this product's image for a development
    /// request on `target` linking `runtime` with `link`; `scratch` holds what
    /// the emission writes outside the image's store.
    pub fn prebuild(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<Prebuilt, NativeStop> {
        self.prepare_library(target, runtime, link, scratch)
            .map(|(report, _)| report)
    }

    pub(crate) fn prepare_library(
        &self,
        target: String,
        runtime: PathBuf,
        link: Link,
        scratch: &Path,
    ) -> Result<(Prebuilt, crate::installation::PreparedLibrary), NativeStop> {
        let options = &NativeOptions::development(
            self.compiler,
            target,
            runtime,
            link,
            scratch.join("program"),
            crate::store::collect::user()?,
        );
        let image = self
            .image
            .as_ref()
            .ok_or_else(|| NativeStop::Entry("a prebuild emits an image's instances".into()))?;
        let mut inputs = crate::native::native_inputs(self, options).map_err(NativeStop::Input)?;
        // An installation writes its image's shipped objects themselves.
        let library = Store::cas_artifact(
            &image
                .store_root()
                .join(crate::native::recipe_build::LIBRARY_OBJECTS),
        )?;
        inputs.library = Some(library.clone());
        if let Some(records) = &mut inputs.records {
            records.library = Some(library.clone());
        }
        let mut materialized = crate::instances::InstanceSet::default()
            .materialize_hits()
            .for_target(Some(
                crate::reachability::build_target(options).map_err(NativeStop::Input)?,
            ));
        let mut resolver = hirsel_core_materialize::Resolver::default();
        let mut prebuilt = Prebuilt::default();
        // No prior reach record: every instance walks its own record or body.
        let no_damage = std::collections::BTreeSet::new();
        let mut instances = Vec::new();
        let directory = image.directory().map_err(NativeStop::Input)?;
        for definition in directory.definitions.keys() {
            let product = self.demand_body(definition).map_err(NativeStop::Input)?;
            if product.check.function.is_none() || product.check.template.is_some() {
                continue;
            }
            let key = Identity::plain(definition.clone());
            // A plain body reads no closure argument, so each walks alone; its
            // children are emitted as their own roots or by the program.
            match self.instance_step(
                &key,
                options.instance_limit,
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
                &mut |_, _| {},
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
            prepared.verify_unit(&instance.code, instance.annex(&positions)?.encode())?;
        }
        let (objects, _) =
            self.emit_instances(&instances, &materialized, &inputs, None, options)?;
        prebuilt.instances = objects.len();
        prebuilt.compiled = objects.iter().filter(|o| o.compiled).count();
        prebuilt.recipe_compiled =
            self.prebuild_recipe_objects(&instances, &materialized, options, &library)?;
        Ok((prebuilt, prepared))
    }
}
