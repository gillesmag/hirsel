//! Diagnostic owner only. Flush after EOF so formatting never crosses a turn.
use std::cell::{Cell, RefCell};
use std::io::Write;

thread_local! {
    static DATA: RefCell<Option<Trace>> = const { RefCell::new(None) };
    static ALLOC: Cell<u64> = const { Cell::new(0) };
}

#[derive(Default)]
struct Trace {
    ready: u64,
    resumed: u64,
    last: u64,
    counters: [u64; 11],
    gaps: [u64; 16],
    rows: Vec<[u64; 15]>,
}

pub fn now() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time is writable and the clock is system-wide on Linux.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) },
        0
    );
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

pub fn start() {
    let n: usize = std::env::var("FLOOR_ROWS").unwrap().parse().unwrap();
    DATA.set(Some(Trace {
        rows: Vec::with_capacity(n),
        ..Trace::default()
    }));
}

fn update(f: impl FnOnce(&mut Trace)) {
    DATA.with_borrow_mut(|state| {
        if let Some(t) = state {
            f(t)
        }
    });
}

pub fn allocated() {
    ALLOC.set(ALLOC.get() + 1);
}

pub fn count(index: usize) {
    update(|t| t.counters[index] += 1);
}

pub fn turn(empty: bool) {
    update(|t| {
        t.counters[7] += 1;
        t.counters[8] += u64::from(empty);
    });
}

pub fn look() {
    let at = now();
    update(|t| {
        if t.last != 0 {
            let bin = ((at - t.last).saturating_sub(1) / 100)
                .checked_ilog2()
                .map_or(0, |n| n as usize + 1);
            t.gaps[bin.min(15)] += 1;
        }
        t.last = at;
    });
}

pub fn blocking() {
    update(|t| t.last = 0);
}

pub fn park() {
    count(3);
}

pub fn ready() {
    let at = now();
    update(|t| {
        t.ready = at;
        t.resumed = 0;
    });
}

pub fn resume() {
    let at = now();
    update(|t| {
        if t.ready != 0 {
            t.resumed = at;
        }
    });
}

pub fn received() {
    let at = now();
    update(|t| {
        // A nonblocking read can succeed without an intervening completion.
        if t.ready == 0 {
            t.ready = at;
            t.counters[10] += 1;
        }
        if t.resumed == 0 {
            t.resumed = t.ready;
        }
    });
}

pub fn sent() {
    let at = now();
    update(|t| {
        assert!(t.ready != 0 && t.rows.len() < t.rows.capacity());
        let mut row = [0; 15];
        row[..4].copy_from_slice(&[t.ready, t.resumed, at, ALLOC.get()]);
        row[4..].copy_from_slice(&t.counters);
        t.rows.push(row);
        t.ready = 0;
        t.resumed = 0;
        t.counters.fill(0);
        if t.rows.len() == 1000 {
            t.gaps.fill(0);
            t.last = 0;
        }
    });
}

pub fn finish() {
    let t = DATA.take().unwrap();
    let mut out = std::io::BufWriter::new(std::fs::File::create("owner").unwrap());
    writeln!(out, "{:?}", t.gaps).unwrap();
    for row in t.rows {
        writeln!(out, "{row:?}").unwrap();
    }
    out.flush().unwrap();
}
