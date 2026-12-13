//! The Compiler capability workers that link no code-generation engine.
hirsel_guard::install!();

fn main() {
    hirsel_host_tools::close_inherited_descriptors();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let status = match args.as_slice() {
        [arg] if arg == hirsel_compiler::read_source::WORKER_ARG => {
            hirsel_pkg::read_source::run_worker()
        }
        _ => {
            let _ = std::io::Write::write_all(
                &mut hirsel_guard::output::stderr().lock(),
                b"hirsel-worker: unknown worker\n",
            );
            2
        }
    };
    std::process::exit(status);
}
