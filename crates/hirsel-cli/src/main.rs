#[cfg(feature = "mimalloc")]
hirsel_guard::install!(mimalloc::MiMalloc: mimalloc::MiMalloc);
#[cfg(not(feature = "mimalloc"))]
hirsel_guard::install!();

fn main() {
    // Every write to stdout or stderr meets a reader that may close early
    // (`hirsel explain --list | head`). Rust's startup ignores SIGPIPE, which
    // turns each such write into a panic; the default action ends the process
    // quietly with the SIGPIPE status. A program run holds its own policy while
    // it runs (hirsel-core-rt `PipePolicy`), and spawned tools start with the
    // default action.
    // SAFETY: no other thread exists yet, and SIG_DFL installs no handler.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    // A descriptor this process inherited open across exec (a shell's `3>`)
    // would pass on to every tool it starts. Mark them all close-on-exec, so
    // a child tool inherits stdin, stdout and stderr only.
    hirsel_host_tools::close_inherited_descriptors();
    // Host reads of a hooked schema run its rules on the canonical evaluator.
    hirsel_core_eval::validate::install();
    let _generation = match std::env::current_exe()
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
            eprintln!("hirsel: {}: {}", failure.code.name(), failure.detail);
            std::process::exit(failure.code.exit());
        }
    };
    hirsel_cli::request::main(std::env::args().skip(1).collect())
}
