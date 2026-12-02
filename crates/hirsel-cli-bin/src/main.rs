#[cfg(feature = "mimalloc")]
hirsel_guard::install!(mimalloc::MiMalloc: mimalloc::MiMalloc);
#[cfg(not(feature = "mimalloc"))]
hirsel_guard::install!();

#[cfg(feature = "mimalloc")]
unsafe extern "C" {
    /// mimalloc's public API, linked by the `mimalloc` crate.
    fn mi_option_set(option: libc::c_int, value: libc::c_long);
}

/// `mi_option_page_commit_on_demand` (mimalloc v3 `mimalloc.h`).
#[cfg(feature = "mimalloc")]
const PAGE_COMMIT_ON_DEMAND: libc::c_int = 40;

mod request_cost;

fn main() {
    // The memory limit counts every writable page, touched or not (Linux
    // RLIMIT_DATA), and mimalloc commits a whole page, up to 4 MiB, when it
    // opens one. Committing on demand keeps the count near resident memory: a
    // release build of `platform_main` counted 1.99 GiB at 1.13 GiB resident
    // before, 1.60 GiB after. mimalloc reads its options before `main`, so
    // this sets the option rather than its default.
    #[cfg(feature = "mimalloc")]
    // SAFETY: no other thread exists yet; setting an option does not allocate.
    unsafe {
        mi_option_set(PAGE_COMMIT_ON_DEMAND, 1)
    };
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
    let compiler = hirsel_compiler_id::IDENTITY;
    let args: Vec<_> = std::env::args().skip(1).collect();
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
