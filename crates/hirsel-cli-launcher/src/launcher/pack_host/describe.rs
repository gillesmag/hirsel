use super::*;
use std::io::{Read, Write};

#[doc(hidden)]
pub fn inspect_admitted_place(args: &[std::ffi::OsString]) -> i32 {
    let result = (|| -> Result<_, Error> {
        let [snapshot, root, digest, bytes] = args else {
            return Err("expected a private Describe file and its assembly binding".into());
        };
        let hash = |hex: &std::ffi::OsStr| {
            hirsel_core_driver::native::recipe_build::parse_root(hex.to_str().unwrap_or(""))
        };
        let (root, digest) = (hash(root)?, hash(digest)?);
        let bound = bytes.to_str().unwrap_or("").parse::<u64>()?;
        let mut input = Vec::new();
        File::open(snapshot)?
            .take(bound.saturating_add(1))
            .read_to_end(&mut input)?;
        if input.len() as u64 > bound {
            return Err(io::Error::from_raw_os_error(libc::EFBIG).into());
        }
        Ok(
            hirsel_core_driver::native::recipe_build::evaluate_packed_describe(
                &input, root, digest,
            )?,
        )
    })();
    print_result(result, "--describe-admitted", "Describe")
}

#[doc(hidden)]
pub fn inspect_packed_place(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: &[std::ffi::OsString],
    preview: bool,
    executable: bool,
) -> i32 {
    let (flag, answer) = if preview {
        ("--preview", "Preview")
    } else if executable {
        ("--describe-executable", "Describe")
    } else {
        ("--describe", "Describe")
    };
    let [code, root, recipe_len, decoded_bytes, module, n_place] = args else {
        eprintln!(
            "hirsel pack host {flag} requires <code> <root> <recipe_len> <decoded_bytes> <module> <n_place>"
        );
        return 2;
    };
    let code = PathBuf::from(code);
    let Some(root_str) = root.to_str() else {
        eprintln!("hirsel pack host {flag}: invalid root");
        return 2;
    };
    let Ok(hash) = hirsel_core_driver::native::recipe_build::parse_root(root_str) else {
        eprintln!("hirsel pack host {flag}: invalid root hash");
        return 2;
    };
    let Ok(len) = recipe_len.to_str().unwrap_or("").parse::<u64>() else {
        eprintln!("hirsel pack host {flag}: invalid recipe length");
        return 2;
    };
    let Some(decoded_bytes) = decoded_bytes
        .to_str()
        .unwrap_or("")
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
    else {
        eprintln!("hirsel pack host {flag}: invalid decoded length");
        return 2;
    };
    let root = ObjectRef { hash, len };
    let Ok(n_place) = n_place.to_str().unwrap_or("").parse::<u64>() else {
        eprintln!("hirsel pack host {flag}: invalid n_place");
        return 2;
    };
    let result = if executable {
        let digest = module
            .to_str()
            .and_then(|text| hirsel_core_driver::native::recipe_build::parse_root(text).ok());
        match digest {
            Some(digest) => {
                inspect_executable(compiler, &code, root, decoded_bytes, digest, n_place)
            }
            None => Err("invalid executable digest".into()),
        }
    } else {
        inspect_packed_inner(
            compiler,
            &code,
            root,
            decoded_bytes,
            &PathBuf::from(module),
            n_place,
            preview,
        )
    };
    print_result(result, flag, answer)
}

fn print_result(
    result: Result<hirsel_core_driver::test_eval::Evaluated, Error>,
    flag: &str,
    answer: &str,
) -> i32 {
    match result {
        Ok(result) => {
            let _ = hirsel_guard::output::stderr().write_all(&result.stderr);
            if !matches!(result.status, 0 | 2) || result.stdout.is_empty() {
                eprintln!(
                    "hirsel pack host {flag}: Serve exited with status {} before emitting {answer}",
                    result.status,
                );
                return if matches!(result.status, 0 | 2) {
                    70
                } else {
                    result.status
                };
            }
            if let Err(error) = hirsel_guard::output::stdout()
                .write_all(&result.stdout)
                .and_then(|()| hirsel_guard::output::stdout().flush())
            {
                eprintln!("hirsel pack host {flag}: {error}");
                return 70;
            }
            result.status
        }
        Err(error) => {
            eprintln!("hirsel pack host {flag}: {error}");
            70
        }
    }
}

fn inspect_packed_inner(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ObjectRef,
    decoded_bytes: u64,
    module: &std::path::Path,
    n_place: u64,
    preview: bool,
) -> Result<hirsel_core_driver::test_eval::Evaluated, Error> {
    let (release, plan) = admit_packed(compiler, code, root, decoded_bytes, None)?;
    let recipe = release.serving_recipe()?.ok_or("the release is no Place")?;
    let file = std::fs::File::open(module)?;
    let (_, digest) = hirsel_mod::named(&file).map_err(|refused| format!("module: {refused:?}"))?;
    let installer = start_installer(hirsel_compiler::DEFAULT_RETIRED_BYTES)
        .map_err(|refused| format!("start_serving: {refused:?}"))?;
    let image = PackedImage::open(installer, &recipe, &file, digest)
        .map_err(|refusal| format!("install: {refusal:?}"))?;
    drop((image, file));
    let mut launch =
        hirsel_core_ids::launch::Metadata::embedded(Some(digest.0), &plan.target, n_place, true)
            .with_launch_identity(Some(recipe.factory.revision.0), true);
    if preview {
        let mut input = Vec::new();
        io::stdin()
            .lock()
            .take(n_place.saturating_add(1))
            .read_to_end(&mut input)?;
        if input.len() as u64 > n_place {
            return Err(io::Error::from_raw_os_error(libc::EFBIG).into());
        }
        launch = launch.with_preview(input);
    }
    release
        .describe_packed(&launch)
        .map_err(|error| error.to_string().into())
}

fn inspect_executable(
    compiler: hirsel_core_ids::CompilerIdentity,
    code: &std::path::Path,
    root: ObjectRef,
    decoded_bytes: u64,
    digest: ContentHash,
    n_place: u64,
) -> Result<hirsel_core_driver::test_eval::Evaluated, Error> {
    use hirsel_core_driver::code_admission::{AdmissionLimits, admit_local};
    let limits = AdmissionLimits {
        recipe_bytes: usize::try_from(root.len).map_err(|_| "recipe length exceeds the host")?,
        decoded_bytes: usize::try_from(decoded_bytes)
            .map_err(|_| "decoded length exceeds the host")?,
        ..local_admission_limits()
    };
    let release = admit_local(
        compiler,
        &CodeStore::new(code),
        root.hash,
        &limits,
        &NativeSemantics,
    )?;
    let recipe = release.recipe();
    let entry = recipe.serve().ok_or("the release has no Serve entry")?;
    let revision = hirsel_core_ir::code_revision(entry.address);
    let launch = hirsel_core_ids::launch::Metadata::embedded(
        Some(digest.0),
        &recipe.launch.target,
        n_place,
        true,
    )
    .with_launch_identity(Some(revision.0), true);
    release
        .describe_packed(&launch)
        .map_err(|error| error.to_string().into())
}
