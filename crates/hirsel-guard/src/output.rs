//! Where a crate's prints go. A thread inside [`capture`] prints into the
//! buffers it returns, as do the [`crate::in_order_on`] workers it starts;
//! every other print goes to the process's streams, as `std`'s print macros
//! send it. `hirsel build --workspace` runs each member's request inside
//! one, and prints what it holds in member order. A crate whose prints
//! belong to a request defines `print!`, `println!`, `eprint!` and
//! `eprintln!` over [`write`] at its root, which shadows `std`'s in every
//! module of the crate.
use std::cell::RefCell;
use std::io::Write;
use std::sync::{Arc, Mutex, PoisonError};

/// What a request printed, to standard output and to standard error.
#[derive(Default)]
pub struct Captured {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

pub(crate) type Sink = Arc<Mutex<Captured>>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// Run `run` with this thread's prints held, and return them with its
/// result, or with the panic it ended in.
pub fn capture<T>(run: impl FnOnce() -> T) -> (std::thread::Result<T>, Captured) {
    let sink = Sink::default();
    let ran = within(Some(Arc::clone(&sink)), || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
    });
    let captured = Arc::into_inner(sink)
        .expect("the capture's workers have ended")
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    (ran, captured)
}

/// Whether this thread's prints are held.
pub fn capturing() -> bool {
    SINK.with_borrow(Option::is_some)
}

/// This thread's sink, for the workers it starts.
pub(crate) fn sink() -> Option<Sink> {
    SINK.with_borrow(Clone::clone)
}

/// Run `run` with this thread's prints going to `sink`.
pub(crate) fn within<T>(sink: Option<Sink>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Sink>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SINK.set(self.0.take());
        }
    }
    let _restore = Restore(SINK.replace(sink));
    run()
}

/// Print `text` to standard error if `error`, else to standard output.
pub fn write(error: bool, text: std::fmt::Arguments<'_>) {
    let Some(sink) = sink() else {
        if error {
            std::eprint!("{text}");
        } else {
            std::print!("{text}");
        }
        return;
    };
    let mut captured = sink.lock().unwrap_or_else(PoisonError::into_inner);
    let stream = if error {
        &mut captured.err
    } else {
        &mut captured.out
    };
    stream.write_fmt(text).expect("a Vec takes every write");
}
