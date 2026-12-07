use super::Outcome;
use std::path::Path;

pub(super) fn try_run(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[String],
) -> Result<Option<Outcome>, Box<dyn std::error::Error>> {
    if let [command, left, right, stores @ ..] = args
        && command == "--compare-pack-stores"
    {
        hirsel_core_driver::store::compare_pack_stores(Path::new(left), Path::new(right), stores)?;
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
        crate::package_add::edit::stage(
            compiler,
            Path::new(directory),
            libraries.first().map(Path::new),
        )?;
        return Ok(Some(Outcome::Exit(0)));
    }
    Ok(None)
}
