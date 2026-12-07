use hirsel_compiler::admission::Grant;
use std::sync::OnceLock;

struct Seats {
    grant: Grant,
    share: usize,
}

/// Each cold compile may use the ordinary compiler allowance. Fund whole
/// requests from the process data limit, letting a lone request use whatever
/// fits when less than one allowance is available, and divide the process's
/// jobs across those seats so each compiling worker uses the cores it holds.
/// The prepared product is shared and already charged. Executing a built test
/// holds no compiler seat.
pub(super) fn compile<T>(compile: impl FnOnce() -> T) -> T {
    static SEATS: OnceLock<Seats> = OnceLock::new();
    let seats = SEATS.get_or_init(|| {
        let process_jobs = hirsel_guard::process_jobs();
        let workers = hirsel_guard::limit().map_or(process_jobs, |limit| {
            let left = limit.saturating_sub(hirsel_guard::data_used().unwrap_or(0));
            usize::try_from(left / hirsel_guard::DEFAULT_LIMIT)
                .unwrap_or(usize::MAX)
                .max(1)
        });
        let share = (process_jobs / workers).max(1);
        Seats {
            grant: Grant::new(workers, usize::MAX, 0),
            share,
        }
    });
    let _seat = seats
        .grant
        .take(0)
        .expect("in-process requests queue with shared input");
    hirsel_guard::with_job_share(seats.share, compile)
}
