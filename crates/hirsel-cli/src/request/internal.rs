use super::{Outcome, check_library, compile_module};
use crate::request::launch::dev::compiler;
use hirsel_pkg::read_source;
use std::path::Path;

/// Whether `args` invokes an internal `Compiler`-grant worker subprocess.
///
/// These workers are bounded children spawned by `hirsel-compiler` (including
/// Landlock-confined workers that cannot open the toolchain manager home);
/// the parent process holds the active generation lease for the worker's lifetime.
pub fn is_compiler_worker(args: &[String]) -> bool {
    match args {
        [arg, ..] if arg == hirsel_core_ids::module_build::WORKER => true,
        [arg] => matches!(
            arg.as_str(),
            hirsel_compiler::grant::module::WORKER
                | hirsel_compiler::grant::module::EVALUATE_WORKER
                | check_library::WORKER_ARG
                | hirsel_compiler::read_source::WORKER_ARG
                | hirsel_compiler::PUBLICATION_WORKER
        ),
        _ => false,
    }
}

pub(super) fn compiler_worker(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[String],
) -> Option<i32> {
    let [arg] = args else { return None };
    match arg.as_str() {
        compiler::WORKER => Some(compiler::run_worker(compiler)),
        hirsel_compiler::grant::module::WORKER => Some(compile_module::run_worker(compiler)),
        hirsel_compiler::grant::module::EVALUATE_WORKER => {
            Some(compile_module::run_evaluate_worker(compiler))
        }
        check_library::WORKER_ARG => Some(check_library::run_worker(compiler)),
        hirsel_compiler::read_source::WORKER_ARG => Some(read_source::run_worker()),
        hirsel_compiler::PUBLICATION_WORKER => {
            Some(hirsel_core_driver::native::recipe_build::run_publication_worker(compiler))
        }
        _ => None,
    }
}

pub(super) fn try_run(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[String],
) -> Result<Option<Outcome>, Box<dyn std::error::Error>> {
    if let [command, left, right, stores @ ..] = args
        && command == "--compare-pack-stores"
    {
        hirsel_store::compare_pack_stores(Path::new(left), Path::new(right), stores)?;
        return Ok(Some(Outcome::Exit(0)));
    }
    if let [command, root, target, source, packages @ ..] = args
        && command == "prepare-libraries"
    {
        let source = (source != "installed").then(|| Path::new(source));
        let digest = hirsel_core_driver::installation::Installed::prepare_libraries(
            compiler,
            Path::new(root),
            target,
            source,
            packages,
        )?;
        println!("{digest}");
        return Ok(Some(Outcome::Exit(0)));
    }
    if let [command, root, inputs, arguments @ ..] = args
        && command == "platform-pack"
    {
        use hirsel_core_driver::installation::Installed;
        let root = Path::new(root);
        // The archive ships one target's pack; a cross bundle's is built by
        // the build host's compiler, whose dev objects are the target's own.
        let usage = "platform-pack ROOT INPUTS --target TRIPLE [--reproduce SEALS]";
        let [flag, target, arguments @ ..] = arguments else {
            return Err(usage.into());
        };
        if flag != "--target" {
            return Err(usage.into());
        }
        match arguments {
            [] => {
                let key = ring::signature::Ed25519KeyPair::generate_pkcs8(
                    &ring::rand::SystemRandom::new(),
                )
                .map_err(|_| "creating the platform signing key failed")?;
                let signer = ring::signature::Ed25519KeyPair::from_pkcs8(key.as_ref())
                    .map_err(|_| "invalid platform signing key")?;
                Installed::publish_platform(compiler, root, Path::new(inputs), target, &signer)?;
            }
            [flag, seals] if flag == "--reproduce" => Installed::reproduce_platform(
                compiler,
                root,
                Path::new(inputs),
                target,
                Path::new(seals),
            )?,
            _ => return Err(usage.into()),
        }
        return Ok(Some(Outcome::Exit(0)));
    }
    if let [command, root] = args
        && command == "toolchain-images"
    {
        let root = Path::new(root);
        let installed = hirsel_core_driver::installation::Installed::at(root)?
            .ok_or("toolchain-images requires an installed prefix")?;
        let scratch = tempfile::tempdir()?;
        installed.produce_images(
            compiler,
            scratch.path(),
            &mut hirsel_core_driver::Meter::new(false),
        )?;
        return Ok(Some(Outcome::Exit(0)));
    }
    if let Some((command, rest)) = args.split_first()
        && command == "toolchain-docs"
    {
        crate::docs::produce::run_cli(compiler, rest)?;
        return Ok(Some(Outcome::Exit(0)));
    }
    if let [worker, directory, libraries @ ..] = args
        && worker == "--stage-toolchain-package"
        && libraries.len() <= 1
    {
        hirsel_cli_package::package_add::edit::stage(
            compiler,
            Path::new(directory),
            libraries.first().map(Path::new),
        )?;
        return Ok(Some(Outcome::Exit(0)));
    }
    Ok(None)
}
