use crate::request::{
    Opt, Outcome, Request, conclude, environment, flags::CompilerFlags, module, output,
};
use hirsel_cli_output::{Effect, Envelope};
use hirsel_core_driver::{Backend, OutputKind, installation::Installed};
use hirsel_pkg::{package_lock::Mode, package_store::PackageStore};
use serde_json::json;
use std::path::{PathBuf, absolute};

pub(super) fn requested(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .any(|arg| arg == "--show-settings")
}

pub(super) fn run(
    mut invocation: Request<Opt>,
    mode: Mode,
    package_store: Option<PathBuf>,
    output_kind: OutputKind,
    emit_recipe: bool,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let command = invocation.command.name;
    let workspace = invocation.options.contains(&Opt::Workspace);
    let remote_test = crate::request::remote_test::requested(&invocation);
    invocation.options.retain(|option| {
        !matches!(
            option,
            Opt::ShowSettings | Opt::Workspace | Opt::TestRemote(_)
        )
    });
    let flags = CompilerFlags::read(invocation.options, command)?;
    output::validate_target_and_flags(command, module::admitted_kind(output_kind), &flags)?;
    let store = environment::store_path(flags.store, flags.install_root.as_deref())?;
    let package_store = PackageStore::new(package_store)?;
    let installed = Installed::discover(&hirsel_host_tools::compiler_executable()?)?;
    let checkout = flags.source_core || flags.source_std;
    let libraries =
        environment::libraries(flags.libraries.as_deref(), checkout || installed.is_none());
    let core_product = flags.core_product.or_else(|| {
        installed
            .as_ref()
            .filter(|_| flags.libraries.is_none())
            .map(Installed::cache)
    });
    let mut engines: Vec<_> = flags
        .test_schedule
        .engines
        .iter()
        .map(|engine| engine.name())
        .collect();
    if engines.is_empty() {
        engines.push(
            hirsel_test_runner::test_run::Engine::Native(flags.backend.unwrap_or(
                if flags.release {
                    Backend::Llvm
                } else {
                    Backend::Cranelift
                },
            ))
            .name(),
        );
    }
    let directory = if flags.manifest.is_none() && flags.recipe_root.is_none() {
        Some(absolute(invocation.positional.as_deref().unwrap_or("."))?)
    } else {
        None
    };
    let kind = match (emit_recipe, output_kind) {
        (true, _) => "recipe",
        (_, OutputKind::Executable) => "exe",
        (_, OutputKind::StaticLibrary) => "staticlib",
        (_, OutputKind::Module) => "module",
    };
    let settings = json!({
        "directory": directory,
        "workspace": workspace,
        "inputs": flags.manifest.as_deref().map(absolute).transpose()?,
        "recipe": flags.recipe_root,
        "target": flags.target,
        "engines": engines,
        "profile": if flags.release { "release" } else { "development" },
        "output_kind": kind,
        "entry": flags.entry,
        "grants": flags.grants,
        "store": absolute(store)?,
        "package_store": absolute(package_store.path())?,
        "locked": mode.locked,
        "offline": mode.offline,
        "libraries": libraries.map(absolute).transpose()?,
        "source_core": flags.source_core,
        "source_std": flags.source_std,
        "core_product": core_product.as_deref().map(absolute).transpose()?,
        "image": flags.image_path.as_deref().map(absolute).transpose()?,
        "remote_test": remote_test,
        "settings": {
            "root_bytes": flags.root_limit,
            "workers": flags.workers,
            "native_instance_limit": flags.instance_limit,
            "place_bytes": flags.n_place,
            "stack_bytes": flags.stack_reserve,
            "recording": flags.recording_build,
            "schema_limits": flags.schema_limits.unwrap_or_default(),
        },
    });
    if flags.json {
        let mut envelope = Envelope::read(command);
        envelope.set_outcome("settings", Effect::None);
        envelope.set_result(settings);
        conclude(Outcome::Exit(envelope.render(true)))
    } else {
        println!("{}", serde_json::to_string_pretty(&settings)?);
        conclude(Outcome::Exit(0))
    }
}
