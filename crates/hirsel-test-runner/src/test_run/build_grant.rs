use hirsel_compiler::admission::Grant;
use std::sync::OnceLock;

/// Each cold compile may use the ordinary compiler allowance. Fund whole
/// requests from the process data limit, letting a lone request use whatever
/// fits when less than one allowance is available. The prepared product is
/// shared and already charged. Executing a built test holds no compiler seat.
pub(super) fn compile<T>(compile: impl FnOnce() -> T) -> T {
    static GRANT: OnceLock<Grant> = OnceLock::new();
    let grant = GRANT.get_or_init(|| {
        let workers = hirsel_guard::limit().map_or_else(hirsel_guard::jobs, |limit| {
            let left = limit.saturating_sub(hirsel_guard::data_used().unwrap_or(0));
            usize::try_from(left / hirsel_guard::DEFAULT_LIMIT)
                .unwrap_or(usize::MAX)
                .max(1)
        });
        Grant::new(workers, usize::MAX, 0)
    });
    let _seat = grant
        .take(0)
        .expect("in-process requests queue with shared input");
    hirsel_guard::with_one_job(compile)
}
