//! The process's one pool for blocking host calls: libc's resolver, credential
//! fetches and Apple trust evaluation. It starts at most `WORKERS` threads, on
//! demand, and holds at most `QUEUE` waiting jobs. Work past both is refused
//! with `EAGAIN` and never starts a thread, so a flood of requests costs the
//! host a fixed number of threads.
use std::{
    collections::VecDeque,
    io,
    sync::{Condvar, Mutex},
};

pub const WORKERS: usize = 8;
pub const QUEUE: usize = 64;

type Job = Box<dyn FnOnce() + Send>;

pub struct Pool {
    state: Mutex<State>,
    ready: Condvar,
}

struct State {
    jobs: VecDeque<Job>,
    /// Workers waiting for a job.
    idle: usize,
    started: usize,
}

static HOST: Pool = Pool {
    state: Mutex::new(State {
        jobs: VecDeque::new(),
        idle: 0,
        started: 0,
    }),
    ready: Condvar::new(),
};

/// Run `job` on the host pool, or refuse it with `EAGAIN` when every worker is
/// busy and the queue is full.
pub fn submit(job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    HOST.submit(Box::new(job))
}

impl Pool {
    fn submit(&'static self, job: Job) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        // A waiting worker that no earlier job has claimed takes this one.
        if state.jobs.len() < state.idle {
            state.jobs.push_back(job);
            self.ready.notify_one();
            return Ok(());
        }
        if state.started < WORKERS {
            state.started += 1;
            drop(state);
            return std::thread::Builder::new()
                .name("hirsel-host-pool".into())
                .spawn(move || self.work(job))
                .map(drop)
                .inspect_err(|_| self.state.lock().unwrap().started -= 1);
        }
        // Jobs beyond the waiting workers' claims are the queue.
        if state.jobs.len() - state.idle >= QUEUE {
            return Err(io::Error::from_raw_os_error(libc::EAGAIN));
        }
        state.jobs.push_back(job);
        Ok(())
    }

    fn work(&self, first: Job) {
        let mut job = first;
        loop {
            // A job that panics has already lost its answer; the worker stays.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            let mut state = self.state.lock().unwrap();
            state.idle += 1;
            while state.jobs.is_empty() {
                state = self.ready.wait(state).unwrap();
            }
            state.idle -= 1;
            job = state.jobs.pop_front().unwrap();
        }
    }
}
