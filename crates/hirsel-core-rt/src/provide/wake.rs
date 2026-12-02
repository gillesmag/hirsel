//! Readying a port's callers and servers once its lock is released.
use super::Port;
use std::sync::MutexGuard;

pub(super) fn ready_all(tokens: impl IntoIterator<Item = u64>) {
    for token in tokens {
        if token & super::net::detached::DETACHED != 0 {
            super::net::detached::completed(token);
        } else {
            hirsel_rt_kernel::readiness::hirsel_core_ready(token);
        }
    }
}

thread_local! {
    static WAKE: std::cell::Cell<Vec<u64>> = const { std::cell::Cell::new(Vec::new()) };
}

/// Ready every server of `p` after its lock is released (a ready takes the
/// waiter list). The tokens pass through this thread's one reused buffer, so
/// a wake allocates nothing once the buffer holds a port's servers.
pub(super) fn ready_servers(p: MutexGuard<'_, Port>) {
    let mut tokens = WAKE.take();
    tokens.extend(p.servers.iter().map(|&(t, _)| t));
    drop(p);
    ready_all(tokens.drain(..));
    WAKE.set(tokens);
}
