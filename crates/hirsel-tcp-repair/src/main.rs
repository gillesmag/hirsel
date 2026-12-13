//! Single-use host service. Never install setuid or with file capabilities.
hirsel_guard::install!();
mod host;

fn main() -> std::process::ExitCode {
    if host::run().is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
