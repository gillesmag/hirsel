//! A published release recipe can assemble without its checked source product.
use super::launch::dev::compiler;
use super::{Meter, NativeOptions, Outcome, Output, Path, PathBuf, ReachableOutput};
use hirsel_core_driver::reach::ReachCounters;
use hirsel_core_driver::request_record::{self, Answer, Value};
use hirsel_core_driver::{BuildProduct, CheckProduct, GapStop, NativeStop, Reachable};
use hirsel_core_driver::{
    code_admission::limits::local_admission_limits,
    code_store::CodeStore,
    native::recipe_build::{PlacePublication, Publication},
};
use hirsel_core_ids::ContentHash;
use std::collections::BTreeMap;
use std::time::Duration;

#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_product(
    compiler: hirsel_core_ids::CompilerIdentity,
    store: &Path,
    install_root: Option<&Path>,
    std: bool,
    target: &str,
    runtime: Option<PathBuf>,
    additional_runtimes: BTreeMap<hirsel_core_driver::installation::Flavour, PathBuf>,
    link_kit: Option<&Path>,
    exec_helper: Option<&Path>,
    consumer_compiler: Option<&Path>,
    consumer_llvm: Option<&Path>,
    meter: &mut Meter,
) -> std::io::Result<hirsel_core_driver::PackageProduct> {
    if let Some(root) = install_root {
        publish_product(
            compiler,
            root,
            std,
            target,
            runtime,
            additional_runtimes,
            link_kit,
            exec_helper,
            consumer_compiler,
            consumer_llvm,
            meter,
        )
    } else if std {
        hirsel_core_driver::PackageProduct::bundled_std(compiler, store, meter)
    } else {
        hirsel_core_driver::PackageProduct::bundled(compiler, store, meter)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn publish_product(
    compiler: hirsel_core_ids::CompilerIdentity,
    root: &Path,
    std: bool,
    target: &str,
    runtime: Option<PathBuf>,
    mut additional_runtimes: BTreeMap<hirsel_core_driver::installation::Flavour, PathBuf>,
    link_kit: Option<&Path>,
    exec_helper: Option<&Path>,
    consumer_compiler: Option<&Path>,
    consumer_llvm: Option<&Path>,
    meter: &mut Meter,
) -> std::io::Result<hirsel_core_driver::PackageProduct> {
    if let Some(path) = runtime {
        additional_runtimes.insert(hirsel_core_driver::installation::Flavour::PLAIN, path);
    }
    let runtimes = additional_runtimes
        .iter()
        .map(|(flavour, path)| (*flavour, (path.as_path(), target)))
        .collect();
    let consumer = hirsel_core_driver::installation::InstallConsumer {
        compiler: consumer_compiler,
        llvm: consumer_llvm,
    };
    hirsel_core_driver::installation::publish_product(
        compiler,
        root,
        std,
        runtimes,
        link_kit,
        exec_helper,
        consumer,
        meter,
    )
}

pub(super) fn dev_dedicated_reason(
    product: &CheckProduct,
    entry: &hirsel_core_ids::DefPath,
    options: &NativeOptions,
) -> Option<&'static str> {
    use hirsel_core_driver::native::recipe_build::ServingExecutor;
    let (plan, executor) = product.dev_serving_plan(entry, options).ok()?;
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
        dev: Option<(
            &mut hirsel_core_driver::dev_build::Build<'_>,
            &std::os::unix::net::UnixStream,
        )>,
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
                let (retained, channel) = dev
                    .map(|(build, channel)| (build.place_link(), channel))
                    .unzip();
                publication.assemble_place(store, options, counters, retained, |root| {
                    if let Some(channel) = channel {
                        compiler::admitted(channel, root)?;
                    }
                    Ok(())
                })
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
        let mut module_unsupported = None;
        let (native, undelivered, stopped) = match built {
            Ok(build) => (Some(build), None, None),
            Err(NativeStop::Output { product, error }) => (
                None,
                Some(*product),
                Some(hirsel_core_driver::executable::output_stop(&error)),
            ),
            Err(error) => {
                let message = super::launch::handle_native_stop(&error, &mut module_unsupported)?;
                (None, None, Some(message))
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
) -> std::io::Result<Outcome> {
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
    Ok(Outcome::Exit(0))
}
