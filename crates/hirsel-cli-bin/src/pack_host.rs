#[cfg(feature = "mimalloc")]
hirsel_guard::install!(mimalloc::MiMalloc: mimalloc::MiMalloc);
#[cfg(not(feature = "mimalloc"))]
hirsel_guard::install!();

// Prints wait while a standard stream is full (`hirsel_guard::output`).
macro_rules! eprintln {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

fn generation_lease() -> Result<Option<std::os::fd::OwnedFd>, Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let prefix = executable
        .parent()
        .and_then(hirsel_core_driver::installation::libexec_prefix);
    match prefix {
        Some(prefix) => Ok(hirsel_distribution::launcher::compiler_lease(
            &prefix.join("hirsel"),
        )?),
        None => Ok(None),
    }
}

fn main() {
    hirsel_core_driver::working_sets::configure_allocator();
    hirsel_cli::enable_wake_phases_from_env();
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some((first, rest)) = args.split_first() {
        if first == "--describe-admitted" {
            std::process::exit(hirsel_cli::inspect_admitted_place(rest));
        }
        if first == "--prepare" {
            let _generation = generation_lease().unwrap_or_else(|error| {
                eprintln!("hirsel pack host: {error}");
                std::process::exit(1);
            });
            let status = hirsel_cli::run_packed_prepare(hirsel_compiler_id::IDENTITY, rest);
            std::process::exit(status);
        }
        if first == "--describe" || first == "--preview" || first == "--describe-executable" {
            let status = hirsel_cli::inspect_packed_place(
                hirsel_compiler_id::IDENTITY,
                rest,
                first == "--preview",
                first == "--describe-executable",
            );
            std::process::exit(status);
        }
    }
    let settings = match args.split_first() {
        Some((first, rest)) if first == hirsel_cli::WAKE_PHASES_FLAG => {
            hirsel_cli::enable_wake_phases();
            rest
        }
        _ => &args[..],
    };
    let Some((room, retired_code_bytes, workspace)) =
        settings.split_last().and_then(|(name, rest)| {
            let (retired_code_bytes, workspace) = rest.split_last()?;
            Some((
                name.to_str()?,
                hirsel_cli::parse_retired_code_bytes(retired_code_bytes)?,
                hirsel_cli::PackWorkspace::parse(workspace)?,
            ))
        })
    else {
        eprintln!("hirsel pack host takes its settings and orders from the launcher");
        std::process::exit(2);
    };
    // The launcher holds its own lease until it exits. Keep the generation
    // pinned while the pack worker finishes draining after that exit.
    let _generation = generation_lease().unwrap_or_else(|error| {
        eprintln!("hirsel pack host: {error}");
        std::process::exit(1);
    });
    // SAFETY: main is single-threaded and has taken no telemetry descriptor.
    let status = unsafe {
        hirsel_cli::serve_packed_places(
            hirsel_compiler_id::IDENTITY,
            workspace,
            room,
            retired_code_bytes,
        )
    };
    std::process::exit(status);
}
