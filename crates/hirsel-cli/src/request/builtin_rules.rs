/// `hirsel builtin-rules [REPO]`: rewrite the rule artifact of every hooked
/// built-in root of the repository checkout at REPO (the current directory
/// by default). A maintainer command, so it is not in the command table.
pub(super) fn run(compiler: hirsel_core_ids::CompilerIdentity, args: &[String]) -> i32 {
    let repo = match args {
        [] => std::path::PathBuf::from("."),
        [repo] => std::path::PathBuf::from(repo),
        _ => {
            eprintln!("usage: hirsel builtin-rules [REPO]");
            return 2;
        }
    };
    let artifacts = match hirsel_core_driver::validation::builtin::artifacts(compiler, &repo) {
        Ok(artifacts) => artifacts,
        Err(error) => {
            eprintln!("error: {error}");
            return 1;
        }
    };
    for (path, bytes) in artifacts {
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, bytes));
        if let Err(error) = written {
            eprintln!("error: {}: {error}", path.display());
            return 1;
        }
        println!("{}", path.display());
    }
    0
}
