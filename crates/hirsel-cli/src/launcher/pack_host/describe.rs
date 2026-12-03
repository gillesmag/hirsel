//! One-shot, grant-free Describe for a Packed Place.
use super::*;

#[doc(hidden)]
pub fn describe_packed_place(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[std::ffi::OsString],
) -> i32 {
    let [code, root, module, n_place] = args else {
        eprintln!("hirsel pack host --describe requires <code> <root> <module> <n_place>");
        return 2;
    };
    let code = PathBuf::from(code);
    let Some(root_str) = root.to_str() else {
        eprintln!("hirsel pack host --describe: invalid root");
        return 2;
    };
    let Ok(root) = hirsel_core_driver::native::recipe_build::parse_root(root_str) else {
        eprintln!("hirsel pack host --describe: invalid root hash");
        return 2;
    };
    let module = PathBuf::from(module);
    let Ok(n_place) = n_place.to_str().unwrap_or("").parse::<u64>() else {
        eprintln!("hirsel pack host --describe: invalid n_place");
        return 2;
    };
    let result = describe_packed_inner(compiler, &code, root, &module, n_place);
    match result {
        Ok(result) => {
            use std::io::Write as _;
            let _ = std::io::stderr().write_all(&result.stderr);
            if !matches!(result.status, 0 | 2) || result.stdout.is_empty() {
                eprintln!(
                    "hirsel pack host --describe: Serve exited with status {} before emitting Describe",
                    result.status,
                );
                return if matches!(result.status, 0 | 2) {
                    70
                } else {
                    result.status
                };
            }
            if let Err(error) = std::io::stdout()
                .write_all(&result.stdout)
                .and_then(|()| std::io::stdout().flush())
            {
                eprintln!("hirsel pack host --describe: {error}");
                return 70;
            }
            result.status
        }
        Err(error) => {
            eprintln!("hirsel pack host --describe: {error}");
            70
        }
    }
}

fn describe_packed_inner(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ContentHash,
    module: &std::path::Path,
    n_place: u64,
) -> Result<hirsel_core_driver::test_eval::Evaluated, Error> {
    let (release, plan) = admit_packed(compiler, code, root)?;
    let recipe = release.serving_recipe()?.ok_or("the release is no Place")?;
    let bytes = std::fs::read(module)?;
    let digest = hirsel_mod::digest(&bytes);
    let installer = hirsel_pack::start_serving(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PROVIDER,
        BAND_BYTES,
        INSTALLED_BYTES,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    ))
    .map_err(|refused| format!("start_serving: {refused:?}"))?;
    let image = PackedImage::open(installer, &recipe, &bytes, digest)
        .map_err(|refusal| format!("install: {refusal:?}"))?;
    drop((image, bytes));
    let launch =
        hirsel_core_ids::launch::Metadata::embedded(Some(digest.0), &plan.target, n_place, true)
            .with_launch_identity(Some(recipe.factory.revision.0), true);
    release
        .describe_packed(&launch)
        .map_err(|error| error.to_string().into())
}
