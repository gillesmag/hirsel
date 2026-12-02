hirsel_guard::install!();

fn generation_lease() -> Result<Option<std::os::fd::OwnedFd>, Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let prefix = executable
        .ancestors()
        .nth(1)
        .filter(|directory| directory.ends_with("libexec/hirsel"))
        .and_then(|directory| directory.ancestors().nth(2));
    match prefix {
        Some(prefix) => Ok(hirsel_distribution::launcher::compiler_lease(
            &prefix.join("hirsel"),
        )?),
        None => Ok(None),
    }
}

fn main() {
    if std::env::args_os().nth(1).is_some() {
        eprintln!("hirsel pack host takes its orders on the launcher stream");
        std::process::exit(2);
    }
    // The launcher holds its own lease until it exits. Keep the generation
    // pinned while the pack worker finishes draining after that exit.
    let _generation = generation_lease().unwrap_or_else(|error| {
        eprintln!("hirsel pack host: {error}");
        std::process::exit(1);
    });
    // SAFETY: main is single-threaded and has taken no telemetry descriptor.
    let status = unsafe { hirsel_cli::serve_packed_places(hirsel_compiler_id::IDENTITY) };
    std::process::exit(status);
}
