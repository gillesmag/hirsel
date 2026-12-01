//! PACK-13 liveness: while one Execution computes without a step bound on one
//! of a pack host's two workers, the other worker goes on serving every sibling
//! Execution, including one whose ready Unit was queued on the computing worker.
use super::*;
use hirsel_rt_kernel::units::HostPool;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const SOURCE: &str = r#"
fn triple(take x: u64) -> u64 waits {
    let (tx, rx): (Sender[u64], Receiver[u64]) = channel.new(1)
    let _ = channel.send(tx, x)
    result.unwrap(channel.receive(rx)) * 7 + 3
}

// One serving round: a helper Unit round trip.
pub fn round(tasks: Tasks, x: u64) -> u64 waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 65536, x, triple))
    result.unwrap(task.join(take h))
}

// Computes with no step bound and no wait until its execution is stopped.
pub fn spin(stop: u64) -> u64 {
    let mut n: u64 = 0
    while stop == 0 {
        n = n ^ 1
    }
    n
}
"#;

/// `round(6)`: the helper's 6 * 7 + 3.
const ROUND: u64 = 45;
/// PACK-13: a live worker takes a ready Unit queued on another worker within
/// 61 of its own turns for each other worker.
const TURNS: u64 = 61;
/// The clause's bound, in rounds the other siblings serve while one serves
/// none. A round resumes its two Units a handful of times, each resume can
/// wait `TURNS` turns of the one live worker, and every round the others serve
/// takes that worker at least two turns. Sixteen such waits is above any round
/// and far below the unbounded count a passed-over sibling shows.
const PASSED_OVER: u64 = 16 * TURNS;
/// Only a pool that serves nobody reaches this.
const STALLED: Duration = Duration::from_secs(120);

type Ended = Receiver<Result<u8, EndReason>>;

/// Admit `body` as the root Unit of `execution`.
fn admit<F>(pool: &HostPool, execution: &Arc<Execution>, body: F) -> Ended
where
    F: FnOnce(*mut Context) -> u8 + Send + 'static,
{
    unsafe extern "C" fn trampoline<F: FnOnce(*mut Context) -> u8>(
        ctx: *mut Context,
        config: *const hirsel_rt_kernel::process::Config,
        _: *mut MainResult,
    ) -> u8 {
        // SAFETY: `state` is the boxed body, live until retirement.
        let body = unsafe { &mut *(*config).state.cast::<Option<F>>() };
        body.take().expect("a root runs once")(ctx)
    }
    struct Body(*mut u8);
    // SAFETY: the admitted root alone calls the body, and retirement alone frees it.
    unsafe impl Send for Body {}
    let held = Body(Box::into_raw(Box::new(Some(body))).cast());
    let (ended, end) = channel();
    let config = hirsel_rt_kernel::process::Config {
        launch: std::ptr::null(),
        describe_output: None,
        root_limit: 8 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: std::ptr::null(),
        state: held.0,
        diagnostic: report,
        describe: None,
        scheduler: SchedulerProvider::default(),
        stop_fd: 2,
        capabilities: std::ptr::null(),
        capabilities_len: 0,
        close_grants: None,
    };
    // SAFETY: the entry takes no grants; its code and state outlive retirement.
    unsafe {
        pool.admit_entry(
            execution.clone(),
            config,
            trampoline::<F>,
            move |_, result| {
                let held = held;
                // SAFETY: every Unit of the execution has retired.
                drop(unsafe { Box::from_raw(held.0.cast::<Option<F>>()) });
                // The test may have failed and gone.
                let _ = ended.send(result);
            },
        )
    }
    .unwrap();
    end
}

struct Sibling {
    rounds: Arc<AtomicU64>,
    end: Ended,
}

/// Every sibling serves `more` rounds past this call, and none is passed over
/// for more than `PASSED_OVER` rounds of the others on the way.
fn serve_on(siblings: &[Sibling], more: u64, during: &str) {
    let served = || -> Vec<u64> {
        siblings
            .iter()
            .map(|sibling| sibling.rounds.load(Ordering::SeqCst))
            .collect()
    };
    let from = served();
    // Each sibling's last seen count, and what the others had served by then.
    let mut last: Vec<(u64, u64)> = from
        .iter()
        .map(|&own| (own, from.iter().sum::<u64>() - own))
        .collect();
    let stalled = Instant::now() + STALLED;
    loop {
        let now = served();
        let all: u64 = now.iter().sum();
        if now.iter().zip(&from).all(|(now, from)| *now >= from + more) {
            return;
        }
        for (at, sibling) in siblings.iter().enumerate() {
            if let Ok(end) = sibling.end.try_recv() {
                panic!("sibling {at} ended with {end:?} during {during}");
            }
            let others = all - now[at];
            if now[at] != last[at].0 {
                last[at] = (now[at], others);
            }
            assert!(
                others - last[at].1 <= PASSED_OVER,
                "sibling {at} served no round during {during} while the others served {}: {now:?}",
                others - last[at].1
            );
        }
        assert!(
            Instant::now() < stalled,
            "no sibling is served during {during}: {now:?}"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[test]
fn a_computing_execution_leaves_its_pool_siblings_served() {
    const CHILD: &str = "HIRSEL_SIBLING_LIVENESS_HOST_POOL";
    if std::env::var_os(CHILD).is_none() {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "mixed_place::sibling_liveness::a_computing_execution_leaves_its_pool_siblings_served",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{child:?}"
        );
        return;
    }
    HostPool::scope(2, 128 << 20, exercise).unwrap();
}

fn exercise(pool: &HostPool) {
    let _alone = alone();
    let (loader, handle) = primary_loader();
    let module = compile_pack_module(SOURCE, &["round", "spin"], Backend::Cranelift);
    loader.admit_module(&module.bytes).unwrap();
    let code = ["round", "spin"].map(|name| module.load_raw(loader, name));
    let [round, spin] = [0, 1].map(|at| code[at].entry());
    let execution = || Arc::new(Execution::in_pool(handle).unwrap());
    type Served = unsafe extern "C" fn(*mut Context, *mut u64, u64, u64) -> u8;
    type Rooted = unsafe extern "C" fn(*mut Context, *mut u64, u64) -> u8;

    /// Lets every root leave when the test does, passing or not.
    struct Release(Arc<AtomicBool>, Vec<Arc<Execution>>);
    impl Drop for Release {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
            for execution in &self.1 {
                execution.request_host_stop();
            }
        }
    }
    let mut release = Release(Arc::new(AtomicBool::new(false)), Vec::new());

    // More siblings than workers, so the computing Unit's worker has siblings queued.
    let siblings: Vec<Sibling> = (0..3)
        .map(|_| {
            let rounds = Arc::new(AtomicU64::new(0));
            let (released, served) = (release.0.clone(), rounds.clone());
            let end = admit(pool, &execution(), move |ctx| {
                // SAFETY: the loaded export has this ABI and outlives the pool.
                let round: Served = unsafe { std::mem::transmute(round) };
                while !released.load(Ordering::SeqCst) {
                    let mut out = 0;
                    if unsafe { round(ctx, &mut out, 0, 6) } != 0 || out != ROUND {
                        return 1;
                    }
                    served.fetch_add(1, Ordering::SeqCst);
                }
                0
            });
            Sibling { rounds, end }
        })
        .collect();
    serve_on(&siblings, 8, "admission");

    // Each computing Execution is taken by a worker that is serving siblings.
    for _ in 0..8 {
        let computing = execution();
        release.1.push(computing.clone());
        let entered = Arc::new(AtomicBool::new(false));
        let started = entered.clone();
        let end = admit(pool, &computing, move |ctx| {
            // SAFETY: as for `round`.
            let spin: Rooted = unsafe { std::mem::transmute(spin) };
            started.store(true, Ordering::SeqCst);
            let mut out = 0;
            unsafe { spin(ctx, &mut out, 0) }
        });
        let stalled = Instant::now() + STALLED;
        while !entered.load(Ordering::SeqCst) {
            assert!(Instant::now() < stalled, "the computing root never started");
            std::thread::sleep(Duration::from_millis(1));
        }
        serve_on(&siblings, 8, "a sibling's unbounded compute");
        assert!(computing.request_host_stop());
        assert_eq!(end.recv_timeout(STALLED), Ok(Err(EndReason::HostStop)));
    }

    release.0.store(true, Ordering::SeqCst);
    for (at, sibling) in siblings.iter().enumerate() {
        assert_eq!(sibling.end.recv_timeout(STALLED), Ok(Ok(0)), "sibling {at}");
    }
}
