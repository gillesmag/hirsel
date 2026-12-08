/// `--test-outputs` (docs/spec/cli.md, "Test outputs"): a run's streams at
/// `DIR/DEFINITION[.SEED].stdout` and `.stderr`. A dot never occurs in a
/// definition path's identifiers, so no two runs share a file.
pub(super) fn write(
    dir: &std::path::Path,
    test: &hirsel_core_ids::DefPath,
    seed: Option<u64>,
    output: &std::process::Output,
) -> std::io::Result<()> {
    let stem = dir.join(test.to_string());
    std::fs::create_dir_all(stem.parent().expect("a definition path has a module"))?;
    let stem = match seed {
        Some(seed) => format!("{}.{seed}", stem.display()),
        None => stem.display().to_string(),
    };
    std::fs::write(format!("{stem}.stdout"), &output.stdout)?;
    std::fs::write(format!("{stem}.stderr"), &output.stderr)
}
