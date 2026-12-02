//! Blocking calls leave their unit on a Reply while the call runs on a host thread.
use super::{Pool, Reply, in_unit, pool, pool_hooks, untied, wake_slot, xstats_enabled};
use std::{
    collections::VecDeque,
    io,
    sync::{Condvar, Mutex, atomic::Ordering},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum HostCall {
    /// A standalone call that can finish without another unit's host call.
    Bounded,
    /// Runtime signal relay, entropy or diagnostics.
    System,
    /// A call such as a FIFO open that can depend on another queued caller.
    PeerWait,
}

/// Leave the slot only when running inside the pool, then return the call's result.
pub fn off_slot<T: Send>(class: HostCall, call: impl FnOnce() -> T + Send) -> T {
    let mut call = Some(call);
    let mut answer = None;
    let mut run = || answer = Some((call.take().unwrap())());
    if !(untied() && (pool_hooks().off_slot)(class, &mut run)) {
        run();
    }
    answer.unwrap()
}

pub struct HostJob {
    call: *mut (dyn FnMut() + Send),
    reply: *const Reply,
}
// SAFETY: the parked unit pins the call and reply until completion.
unsafe impl Send for HostJob {}

#[derive(Default)]
pub struct Lane {
    pub jobs: VecDeque<HostJob>,
    pub live: usize,
    idle: usize,
}

#[derive(Default)]
pub struct State {
    pub lanes: [Lane; 2],
    /// Peer threads with a call, including one handed to an idle peer.
    pub peers: usize,
    idle_peers: usize,
    peer_jobs: VecDeque<HostJob>,
    pub peak_live: usize,
    pub peak_queued: usize,
    spawn_deferred: u64,
    closing: bool,
    threads: Vec<thread::JoinHandle<()>>,
}

impl State {
    fn keep(&mut self, thread: thread::JoinHandle<()>) {
        for done in self.threads.extract_if(.., |handle| handle.is_finished()) {
            done.join().unwrap();
        }
        self.threads.push(thread);
    }

    fn live(&self) -> usize {
        self.lanes[0].live + self.lanes[1].live + self.peers + self.idle_peers
    }

    pub fn queued(&self) -> usize {
        self.lanes[0].jobs.len() + self.lanes[1].jobs.len()
    }

    fn unoccupied_system(&self, reserve: usize) -> usize {
        reserve.saturating_sub(self.lanes[1].live)
    }

    fn update_peaks(&mut self) {
        if xstats_enabled() {
            self.peak_live = self.peak_live.max(self.live());
            self.peak_queued = self.peak_queued.max(self.queued());
        }
    }
}

#[derive(Default)]
pub struct Helpers {
    pub state: Mutex<State>,
    ready: [Condvar; 2],
    peer_ready: Condvar,
}

impl Helpers {
    fn try_enqueue(
        p: &std::sync::Arc<Pool>,
        class: HostCall,
        job: HostJob,
    ) -> Result<(), crate::run_stop::Stop> {
        let pool = &p.helpers;
        let mut s = pool.state.lock().unwrap();
        let reserve = p.plan.reserved_system_threads;
        let total = p.plan.host_thread_capacity;
        let stack = p.plan.host_stack_bytes;
        if class == HostCall::PeerWait {
            // An idle peer takes the call without a new thread.
            if s.idle_peers != 0 {
                s.idle_peers -= 1;
                s.peers += 1;
                s.peer_jobs.push_back(job);
                pool.peer_ready.notify_one();
                return Ok(());
            }
            // A peer cannot borrow an unused system seat.
            let spare = s.unoccupied_system(reserve);
            if s.live() >= total.saturating_sub(spare) {
                return Err(crate::run_stop::Stop::from_static(b"HostThreads"));
            }
            s.peers += 1;
            s.update_peaks();
            let owner = p.clone();
            let handle = thread::Builder::new()
                .name("hirsel-peer".into())
                .stack_size(stack)
                .spawn(move || Self::peer(&owner, job))
                .map_err(|_| {
                    s.peers -= 1;
                    crate::run_stop::Stop::from_static(b"HostThreads")
                })?;
            s.keep(handle);
            return Ok(());
        }

        let which = usize::from(class == HostCall::System && reserve != 0);
        let (lane_cap, keep_clear) = if which == 0 {
            (
                p.plan.max_host_threads - reserve,
                s.unoccupied_system(reserve),
            )
        } else {
            (reserve, 0)
        };
        let headroom = s.live() < total.saturating_sub(keep_clear);
        s.lanes[which].jobs.push_back(job);
        s.update_peaks();
        let lane = &mut s.lanes[which];
        if !headroom && lane.live == 0 {
            // The host envelope is full of peer calls and has no thread
            // that could drain this lane.
            lane.jobs.pop_back();
            return Err(crate::run_stop::Stop::from_static(b"HostThreads"));
        }
        if lane.jobs.len() > lane.idle && lane.live < lane_cap && headroom {
            let owner = p.clone();
            match thread::Builder::new()
                .name("hirsel-host".into())
                .stack_size(stack)
                .spawn(move || Self::run(&owner, which))
            {
                Ok(handle) => {
                    lane.live += 1;
                    s.keep(handle);
                    s.update_peaks();
                }
                Err(error) if lane.live > 0 && transient(&error) => {
                    if xstats_enabled() {
                        s.spawn_deferred += 1;
                    }
                }
                Err(_) => {
                    lane.jobs.pop_back();
                    return Err(crate::run_stop::Stop::from_static(b"HostThreads"));
                }
            }
        }
        pool.ready[which].notify_one();
        Ok(())
    }

    /// A peer serves calls until it idles out. The only idle peer stays, so
    /// a wake's peer call starts no thread and discards no stack.
    fn peer(p: &Pool, mut job: HostJob) {
        let pool = &p.helpers;
        loop {
            execute(&job);
            let mut s = pool.state.lock().unwrap();
            s.peers -= 1;
            complete(job);
            s.idle_peers += 1;
            let wait = if s.idle_peers == 1 {
                Duration::MAX
            } else {
                Duration::from_millis(p.plan.host_idle_ms)
            };
            let (mut s, _) = pool
                .peer_ready
                .wait_timeout_while(s, wait, |s| !s.closing && s.peer_jobs.is_empty())
                .unwrap();
            // The caller that handed over a call already counted this peer busy.
            match s.peer_jobs.pop_front() {
                Some(next) => job = next,
                None => {
                    s.idle_peers -= 1;
                    return;
                }
            }
        }
    }

    fn run(p: &Pool, which: usize) {
        let pool = &p.helpers;
        let mut s = pool.state.lock().unwrap();
        loop {
            if let Some(job) = s.lanes[which].jobs.pop_front() {
                drop(s);
                execute(&job);
                complete(job);
                s = pool.state.lock().unwrap();
                continue;
            }
            if s.closing
                || s.lanes.iter().map(|lane| lane.idle).sum::<usize>() >= p.plan.kept_host_threads
            {
                break;
            }
            s.lanes[which].idle += 1;
            let (next, waited) = pool.ready[which]
                .wait_timeout_while(s, Duration::from_millis(p.plan.host_idle_ms), |s| {
                    !s.closing && s.lanes[which].jobs.is_empty()
                })
                .unwrap();
            s = next;
            s.lanes[which].idle -= 1;
            if waited.timed_out() && s.lanes[which].jobs.is_empty() {
                break;
            }
        }
        s.lanes[which].live -= 1;
    }

    pub(super) fn shutdown(&self) {
        let threads = {
            let mut state = self.state.lock().unwrap();
            state.closing = true;
            for lane in &self.ready {
                lane.notify_all();
            }
            self.peer_ready.notify_all();
            std::mem::take(&mut state.threads)
        };
        for thread in threads {
            thread.join().unwrap();
        }
    }

    pub fn report(&self) -> (usize, usize, u64) {
        let s = self.state.lock().unwrap();
        (s.peak_live, s.peak_queued, s.spawn_deferred)
    }
}

fn transient(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::ENOMEM))
}

fn execute(job: &HostJob) {
    // SAFETY: the job's unit does not resume before completion.
    unsafe { (*job.call)() };
}

fn complete(job: HostJob) {
    // SAFETY: the parked unit outlives this job's only completion.
    unsafe { Reply::complete(job.reply) };
}

pub(super) fn run_off_slot(class: HostCall, call: &mut (dyn FnMut() + Send)) -> bool {
    if !in_unit() {
        return false;
    }
    let reply = Reply::new();
    // SAFETY: only the lifetime is erased. The unit pins the call and reply
    // while it waits, and the host thread never touches them after completion.
    let call: *mut (dyn FnMut() + Send + 'static) =
        unsafe { std::mem::transmute(call as *mut (dyn FnMut() + Send + '_)) };
    let issued = Helpers::try_enqueue(
        &pool(),
        class,
        HostJob {
            call,
            reply: &reply,
        },
    );
    if let Err(stop) = issued {
        crate::run_stop::raise(stop);
    }
    reply.wait();
    true
}

pub(super) fn stop_pool(p: &Pool) {
    if !p.stop.swap(true, Ordering::SeqCst) {
        for w in std::mem::take(&mut *p.idle.lock().unwrap()) {
            p.nsleep.fetch_sub(1, Ordering::SeqCst);
            wake_slot(p, w);
        }
    }
}

pub(super) fn wake_execution(end: &crate::run_stop::RunEnd) {
    if let Some(p) = super::installed_pool() {
        p.units.wake_execution(end);
    }
}
