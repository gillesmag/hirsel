//! A chain of flow stages driven by one owner, on the calling thread or on
//! the worker pool. Usage:
//! flow_pool <thread|pool> <stages> <items> <rounds> [workers]
#[cfg(debug_assertions)]
hirsel_guard::install!();
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let num = |i: usize| a[i].parse::<u64>().expect("a number");
    let workers = match a[1].as_str() {
        "thread" => None,
        "pool" => Some(hirsel_rt_kernel::units::resolve_workers(
            a.get(5).map_or(0, |s| s.parse::<u64>().expect("workers")),
            0,
        )),
        m => panic!("mode {m}: thread or pool"),
    };
    let code = hirsel_core_rt::flow::bench::pool_pipeline(workers, num(2) as usize, num(3), num(4));
    std::process::exit(code.into());
}
