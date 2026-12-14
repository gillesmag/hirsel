//! The Compiler capability workers that link no code-generation engine.
use hirsel_compiler::{check_library, grant::module, read_source};

#[cfg(feature = "mimalloc")]
hirsel_guard::install!(mimalloc::MiMalloc: mimalloc::MiMalloc);
#[cfg(not(feature = "mimalloc"))]
hirsel_guard::install!();

fn main() {
    hirsel_core_ids::ice::install();
    hirsel_core_check::working_sets::configure_allocator();
    hirsel_host_tools::close_inherited_descriptors();
    hirsel_core_eval::validate::install();
    let compiler = hirsel_compiler_id::IDENTITY;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let status = match args.as_slice() {
        [arg] if arg == read_source::WORKER_ARG => hirsel_pkg::read_source::run_worker(),
        [arg] if arg == module::EVALUATE_WORKER => {
            hirsel_worker::module::serve(compiler, hirsel_worker::module::Serve::Evaluate)
        }
        [arg] if arg == check_library::WORKER_ARG => {
            hirsel_worker::check_library::run_worker(compiler)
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
