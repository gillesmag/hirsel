use std::path::{Path, PathBuf};

/// `--test-outputs` (docs/spec/cli.md, "Test outputs"): write a run's streams at
/// `DIR/DEFINITION[.SEED].stdout` and `.stderr`, returning the stderr path.
pub(super) fn write(
    dir: &Path,
    test: &hirsel_core_ids::DefPath,
    seed: Option<u64>,
    output: &std::process::Output,
) -> std::io::Result<PathBuf> {
    let stem = dir.join(test.to_string());
    std::fs::create_dir_all(stem.parent().expect("a definition path has a module"))?;
    let mut stem = stem.into_os_string();
    if let Some(seed) = seed {
        stem.push(format!(".{seed}"));
    }
    let mut stdout = stem.clone();
    stdout.push(".stdout");
    stem.push(".stderr");
    let stderr = PathBuf::from(stem);
    std::fs::write(stdout, &output.stdout)?;
    std::fs::write(&stderr, &output.stderr)?;
    Ok(stderr)
}
