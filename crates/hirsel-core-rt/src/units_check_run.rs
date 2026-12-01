//! The checker cases that drive a concrete provider, and the campaign that
//! runs every case of the unit pool's interleaving checker
//! (`hirsel_rt_kernel::units::check`).
//!
//! - Run: `buck2 test //:hirsel-core-rt-unittest -- --test-arg=units::check`
//!   (or the harness binary with `--exact units::check::tests::<case>`).
use hirsel_rt_kernel::units::check::{
    self, CASES, Case, FLAG, conn, draw, now, served, sleep_producer,
};

#[path = "units_returnable_check.rs"]
mod returnable;

static RETURNABLE: &[Case] = &[
    // 16. A client that returned its stack at an owned receive boundary is
    // woken by its provider after another task reused and overwrote that
    // stack (mc-units-receive-park). Its provider sequence and carrier
    // lengths equal the stackful client's (`units_returnable_check.rs`).
    Case {
        name: "returnable_stack_reuse",
        workers: 2,
        units: 1,
        body: returnable::body,
        producers: &[("provider", returnable::producer)],
        goals: 0b1,
        params: |_| {},
        pct: None,
    },
    // 18. A receiver that returned its stack at a channel receive is woken
    // by each send after another task reused and overwrote that stack, and
    // cancelled while parked. What it receives equals the stackful
    // receiver's (`units_returnable_check.rs`).
    Case {
        name: "returnable_receive",
        workers: 2,
        units: 1,
        body: returnable::receive_body,
        producers: &[],
        goals: 0b1,
        params: |_| {},
        pct: None,
    },
    // 19. The same receivers, each reached through a transfer from a setup
    // root with a large record, which the receiver reuses for a scribbled
    // block once entered: what they receive equals the stackful receivers'
    // (`units_returnable_check.rs`).
    Case {
        name: "returnable_transfer",
        workers: 2,
        units: 1,
        body: returnable::receive_transfer_body,
        producers: &[],
        goals: 0b1,
        params: |_| {},
        pct: None,
    },
];

fn cases() -> impl Iterator<Item = &'static Case> {
    CASES.iter().chain(RETURNABLE)
}

fn run_one(case: &Case, seed: u64, out: &str) -> ! {
    check::run_one(case, seed, out, crate::coverage::exiting)
}

#[path = "units_conn_tests.rs"]
mod conn_laws;
#[path = "units_check_tests.rs"]
mod tests;
