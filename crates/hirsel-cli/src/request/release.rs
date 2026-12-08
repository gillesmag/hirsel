//! A published release recipe can assemble without its checked source product.
use super::{Meter, NativeOptions, Output, Path, PathBuf, ReachableOutput};
use hirsel_core_driver::reach::ReachCounters;
use hirsel_core_driver::request_record::{self, Answer, Value};
use hirsel_core_driver::{BuildProduct, CheckProduct, GapStop, NativeStop, Reachable};
use hirsel_core_driver::{
    code_admission::limits::local_admission_limits,
    code_store::CodeStore,
    native::recipe_build::{PlaceLink, PlacePublication, Publication},
};
use hirsel_core_ids::ContentHash;
use std::time::Duration;

pub(super) fn dev_dedicated_reason(
    publication: &PlacePublication,
    options: &NativeOptions,
) -> Option<&'static str> {
    use hirsel_core_driver::native::recipe_build::ServingExecutor;
    let (plan, executor) = publication.serving_plan(options).ok()?;
    if executor == ServingExecutor::Dedicated("Resolve") {
        return Some("the release needs the launcher's resolver in its own process");
    }
    if executor != ServingExecutor::Packed {
        return Some("the release serves in a dedicated process");
    }
    let services = hirsel_core_driver::native_entry::launch_config::services(&plan);
    crate::launcher::pack_host::dev_pack_service_refusal(&services)
}

pub(super) enum Published {
    Native(Publication),
    Place(PlacePublication),
}

impl Published {
    pub(super) fn root(&self) -> ContentHash {
        match self {
            Self::Native(publication) => publication.root(),
            Self::Place(publication) => publication.root(),
        }
    }

    pub(super) fn into_native(self) -> Publication {
        match self {
            Self::Native(publication) => publication,
            Self::Place(_) => unreachable!("Place assembly returns with its module"),
        }
    }
}

pub(super) fn assemble_native(
    publication: Publication,
    options: &NativeOptions,
    counters: ReachCounters,
    library: Option<&Path>,
    manifest: Option<&Path>,
    grant_lines: bool,
    place_timeout: Duration,
) -> Result<Result<BuildProduct, NativeStop>, Box<dyn std::error::Error>> {
    let root = publication.root();
    let recipe = (manifest.is_some() || grant_lines).then(|| publication.recipe().clone());
    let built = publication.assemble_with(options, counters, library);
    if let (Ok(built), Some(path), Some(recipe)) = (&built, manifest, &recipe) {
        crate::release_manifest::write(path, &built.executable, root, recipe, place_timeout)?;
    }
    if let (true, Ok(_), Some(recipe)) = (grant_lines, &built, &recipe) {
        for line in hirsel_core_driver::native::recipe_build::foreign_grant_lines(recipe, root) {
            eprintln!("{line}");
        }
    }
    Ok(built)
}

pub(super) fn open_recipe(
    compiler: hirsel_core_ids::CompilerIdentity,
    path: PathBuf,
    root: ContentHash,
    target: &mut String,
    kind: hirsel_core_layout::OutputKind,
) -> Result<Publication, Box<dyn std::error::Error>> {
    let publication = Publication::open(
        compiler,
        &CodeStore::new(path),
        root,
        &local_admission_limits(),
    )?;
    target.clone_from(&publication.recipe().launch.target);
    super::output::admit_target(target, kind)?;
    Ok(publication)
}

pub(super) struct Report {
    root: String,
    files: usize,
    checked_definitions: usize,
    rechecked: usize,
    source_bytes: usize,
    bodies: usize,
    declarations: usize,
    first_stops: Vec<GapStop>,
    record: Option<(ContentHash, Value)>,
}

impl Report {
    pub(super) fn new(
        product: &CheckProduct,
        reached: &mut Reachable<'_>,
        key: Option<ContentHash>,
        json: bool,
    ) -> Self {
        let record = key.and_then(|key| {
            let value = Value::of(Answer {
                product,
                diagnostics: &[],
                incomplete: &[],
                resources: &[],
                reach: Some(reached),
                native: None,
            })?;
            Some((key, value))
        });
        Self {
            root: if json {
                product.root.to_string()
            } else {
                String::new()
            },
            files: product.files.len(),
            checked_definitions: product.checked_definitions(),
            rechecked: product.rechecked.len(),
            source_bytes: product.bytes,
            bodies: reached.bodies,
            declarations: reached.declarations,
            first_stops: std::mem::take(&mut reached.first_stops),
            record,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble(
        &mut self,
        publication: Published,
        store: &CodeStore,
        retained: Option<&mut PlaceLink>,
        options: &NativeOptions,
        counters: ReachCounters,
        library: Option<&Path>,
        manifest: Option<&Path>,
        grant_lines: bool,
        place_timeout: Duration,
        meter: &mut Meter,
    ) -> Result<Output<'_>, Box<dyn std::error::Error>> {
        let built = match publication {
            Published::Place(publication) => {
                publication.assemble_place(store, options, counters, retained)
            }
            Published::Native(publication) => assemble_native(
                publication,
                options,
                counters,
                library,
                manifest,
                grant_lines,
                place_timeout,
            )?,
        };
        let module_unsupported = match &built {
            Err(NativeStop::Module(reason)) => Some(reason.clone()),
            _ => None,
        };
        let (native, undelivered, stopped) = match built {
            Ok(build) => (Some(build), None, None),
            Err(NativeStop::Output { product, error }) => (
                None,
                Some(*product),
                Some(hirsel_core_driver::executable::output_stop(&error)),
            ),
            Err(error) => {
                if let NativeStop::ForeignRecording { site, .. } = &error {
                    eprintln!("{site}: recording refusal site");
                }
                (None, None, Some(crate::toolchain::diagnostic(&error)))
            }
        };
        let build = native.as_ref().or(undelivered.as_ref());
        if let Some(build) = build {
            meter.finish(
                if build.compiled == 0 && !build.linked && build.reach.std_lowered == 0 {
                    "build store/hit"
                } else {
                    "build store/miss"
                },
            );
            if let Some((key, value)) = self.record.take() {
                request_record::publish(
                    &options.cas,
                    options.remote.as_deref(),
                    key,
                    value.with_native(Some(build)),
                )?;
                meter.finish("request record/publish");
            }
        }
        let mut census = std::collections::BTreeMap::new();
        for stop in &self.first_stops {
            *census.entry(stop.construct.as_str()).or_insert(0) += 1;
        }
        Ok(Output {
            accepted: true,
            root: std::mem::take(&mut self.root),
            files: self.files,
            checked_definitions: self.checked_definitions,
            rechecked: self.rechecked,
            source_bytes: self.source_bytes,
            diagnostics: Vec::new(),
            incomplete: Vec::new(),
            resources: Vec::new(),
            image: None,
            native,
            module_unsupported,
            fix: None,
            stopped,
            sizing: None,
            reachable: Some(ReachableOutput {
                bodies: self.bodies,
                declarations: self.declarations,
                census,
                first_stops: &self.first_stops,
            }),
        })
    }
}

/// The v2 document of `build --recipe HASH --json` (docs/spec/cli.md, "Building
/// packages").
pub(super) fn built(native: &hirsel_core_driver::BuildProduct) {
    use hirsel_cli_output::{ContractMode, Effect, Envelope};
    let mut env = Envelope::read("build");
    env.contract = ContractMode::Execute;
    env.set_result(serde_json::json!({"accepted":true,"native":native}));
    env.set_outcome("Built", Effect::Committed);
    env.render(true);
}

pub(super) fn published(
    root: hirsel_core_ids::ContentHash,
    json: bool,
    meter: &Meter,
    metrics: Option<std::path::PathBuf>,
) -> std::io::Result<()> {
    if let Some(path) = metrics {
        meter.write_metrics(path)?;
    }
    if json {
        use hirsel_cli_output::{ContractMode, Effect, Envelope};
        let mut env = Envelope::read("build");
        env.contract = ContractMode::Execute;
        env.set_result(serde_json::json!({"recipe":root.to_string()}));
        env.set_outcome("Published", Effect::Committed);
        env.render(true);
    } else {
        println!("{root}");
    }
    Ok(())
}
