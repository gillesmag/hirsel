//! Round trips between a root task and a helper unit through the language's
//! entry points. Usage: units_lang <n> [workers]; HIRSEL_PROFILE captures the run.
#[cfg(debug_assertions)]
hirsel_guard::install!();
// The runtime defines the calls the kernel leaves to its embedding.
use hirsel_core_rt as _;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let n = a[1].parse().expect("a number");
    #[cfg(feature = "prof")]
    let profile = hirsel_rt_kernel::prof::Run::start();
    let workers = hirsel_rt_kernel::units::resolve_workers(
        a.get(2).map_or(0, |s| s.parse::<u64>().expect("workers")),
        0,
    );
    let code = hirsel_rt_kernel::units_lang::bench::pingpong(workers, n);
    #[cfg(feature = "prof")]
    drop(profile);
    std::process::exit(code.into());
}
