//! Private installer worker. The bootstrap script verifies and runs it.
hirsel_guard::install!();

fn main() {
    std::process::exit(hirsel_distribution::worker::main(
        std::env::args_os().skip(1).collect(),
        &(),
    ));
}
