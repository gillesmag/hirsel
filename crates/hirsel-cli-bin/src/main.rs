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
macro_rules! println {
    ($($arg:tt)*) => {
        ::hirsel_guard::output::write(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}

mod request_cost;

fn main() {
    hirsel_core_ids::ice::install();
    hirsel_core_driver::working_sets::configure_allocator();
    // A descriptor this process inherited open across exec (a shell's `3>`)
    // would pass on to every tool it starts. Mark them all close-on-exec, so
    // a child tool inherits stdin, stdout and stderr only.
    hirsel_host_tools::close_inherited_descriptors();
    // Host reads of a hooked schema run its rules on the canonical evaluator.
    hirsel_core_eval::validate::install();
    use hirsel_distribution::launcher::startup_json_failure;
    let raw_args: Vec<_> = std::env::args_os().skip(1).collect();
    let args = match raw_args
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
    {
        Some(args) => args,
        None => {
            let failure =
                hirsel_distribution::Failure::input("arguments", "invalid UTF-8 argument");
            if let Some(code) = startup_json_failure(&raw_args, &failure) {
                std::process::exit(code);
            }
            eprintln!("hirsel: invalid UTF-8 argument");
            std::process::exit(2);
        }
    };
    let _generation = if hirsel_cli::request::is_compiler_worker(&args) {
        None
    } else {
        match std::env::current_exe()
            .map_err(|e| {
                hirsel_distribution::Failure::new(
                    hirsel_distribution::Code::Filesystem,
                    format!("locate running compiler: {e}"),
                )
            })
            .and_then(|path| hirsel_distribution::launcher::compiler_lease(&path))
        {
            Ok(lease) => lease,
            Err(failure) => {
                if let Some(code) = startup_json_failure(&raw_args, &failure) {
                    std::process::exit(code);
                }
                eprintln!("hirsel: {}: {}", failure.code.name(), failure.detail);
                std::process::exit(failure.code.exit());
            }
        }
    };
    let compiler = hirsel_compiler_id::IDENTITY;
    #[cfg(hirsel_fault_laws)]
    let args = {
        let mut args = args;
        if let Err(error) = hirsel_cli::arm_faults(&mut args) {
            eprintln!("hirsel: {error}");
            std::process::exit(2);
        }
        args
    };
    if let Some((command, args)) = args.split_first()
        && command == "--core-request-cost"
    {
        if let Err(error) = request_cost::run(compiler, args) {
            eprintln!("Error: {error:?}");
            std::process::exit(1);
        }
        return;
    }
    hirsel_cli::request::main(compiler, args)
}
