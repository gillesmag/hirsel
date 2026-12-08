//! A `test` request's session over its connection (`docs/spec/cli.md`, "The
//! resident compiler"): the server checks and builds each unit the client
//! steps, on a thread of its own, and the client runs each launch it is
//! handed. Units step at once, so each answer names its unit.
use super::{Answer, CLIENT, Step, budget, exceeded, read_message, write_message};
use std::io::{self, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;

/// A test session's client: run each launch the server hands back here,
/// then ask the server to finish. The request's exit status. The units step
/// at once over the one connection; a reader hands each answer to its unit.
pub(super) fn drive(
    stream: &mut UnixStream,
    plan: &hirsel_test_runner::test_run::Plan,
) -> io::Result<i32> {
    use hirsel_test_runner::test_run::{LaunchSpec, Ran};
    use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The units waiting on their answer, until the server ends the session.
    #[derive(Default)]
    struct Waiting {
        units: std::collections::BTreeMap<usize, mpsc::Sender<Option<LaunchSpec>>>,
        closed: bool,
    }
    struct Remote<'a> {
        writer: Mutex<&'a mut UnixStream>,
        waiting: Mutex<Waiting>,
    }
    impl hirsel_test_runner::test_run::Steps for Remote<'_> {
        fn step(
            &self,
            unit: usize,
            ran: Option<Result<Ran, String>>,
        ) -> io::Result<Option<LaunchSpec>> {
            let (answer, answered) = mpsc::channel();
            {
                let mut waiting = lock(&self.waiting);
                if waiting.closed {
                    return Err(io::Error::other("the server ended the session"));
                }
                waiting.units.insert(unit, answer);
            }
            let step = serde_json::to_vec(&Step::Unit { unit, ran })?;
            write_message(&mut lock(&self.writer), &step, &[])?;
            answered
                .recv()
                .map_err(|_| io::Error::other("the server ended the session"))
        }
    }
    let lost =
        |error: io::Error| io::Error::other(format!("the server ended without an answer: {error}"));
    let mut reader = stream.try_clone()?;
    let remote = Remote {
        writer: Mutex::new(stream),
        waiting: Mutex::default(),
    };
    std::thread::scope(|scope| {
        let reading = scope.spawn(|| {
            let code = loop {
                let answer = read_message(&mut reader)
                    .and_then(|(bytes, _)| Ok(serde_json::from_slice::<Answer>(&bytes)?));
                match answer.map_err(lost) {
                    Ok(Answer::Test { unit, launch }) => {
                        let Some(waiting) = lock(&remote.waiting).units.remove(&unit) else {
                            break Err(io::Error::other("the server answered out of turn"));
                        };
                        let _ = waiting.send(launch);
                    }
                    Ok(Answer::Exit(code)) => break Ok(code),
                    Ok(Answer::Exceeded(why)) => break Ok(exceeded(&why)),
                    Ok(_) => break Err(io::Error::other("the server answered out of turn")),
                    Err(error) => break Err(error),
                }
            };
            // Each unit still waiting stops: the session has ended.
            let mut waiting = lock(&remote.waiting);
            waiting.closed = true;
            waiting.units.clear();
            code
        });
        let driven = hirsel_test_runner::test_run::drive(plan, &remote, LaunchSpec::run);
        let mut writer = lock(&remote.writer);
        let finished = driven
            .and_then(|()| write_message(&mut writer, &serde_json::to_vec(&Step::Finish)?, &[]));
        if finished.is_err() {
            // The server drops a session its client stops stepping.
            let _ = writer.shutdown(std::net::Shutdown::Write);
        }
        drop(writer);
        // The server's last answer, or why none came.
        reading.join().expect("the session reader does not panic")
    })
}

/// Serve a test session on the connection of its request, under the
/// client's descriptors and directory, until the client finishes it or hangs
/// up (which drops it). Each unit the client steps steps on a thread of its
/// own, so as many units build at once as the client runs. False when a step
/// panicked: its client is answered 101, and the caller forgets what the
/// session derived.
pub(super) fn serve(session: hirsel_test_runner::test_run::TestSession) -> bool {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::atomic::AtomicBool;
    use std::sync::{Mutex, PoisonError};
    let Some(stream) = CLIENT.with_borrow_mut(Option::take) else {
        return true;
    };
    let Ok(mut reader) = stream.try_clone() else {
        return true;
    };
    let writer = Mutex::new(stream);
    let send = |answer: &Answer| {
        let _ = hirsel_guard::output::stdout().flush();
        let _ = hirsel_guard::output::stderr().flush();
        let bytes = serde_json::to_vec(answer).expect("an answer encodes");
        let mut stream = writer.lock().unwrap_or_else(PoisonError::into_inner);
        budget::send(&mut stream, &bytes, matches!(answer, Answer::Exit(_)))
    };
    if send(&Answer::Session(session.plan().clone())).is_err() {
        return true;
    }
    let panicked = AtomicBool::new(false);
    let units = session.units();
    let finish = std::thread::scope(|scope| {
        loop {
            let Ok((bytes, _)) = read_message(&mut reader) else {
                return false;
            };
            let Ok(step) = serde_json::from_slice::<Step>(&bytes) else {
                return false;
            };
            let Step::Unit { unit, ran } = step else {
                return true;
            };
            let (send, panicked) = (&send, &panicked);
            let timing = hirsel_meter::law_report::active();
            let stepping = std::thread::Builder::new()
                .stack_size(hirsel_test_runner::test_run::UNIT_STACK)
                .spawn_scoped(scope, move || {
                    let _timing = hirsel_meter::law_report::enter(timing);
                    match catch_unwind(AssertUnwindSafe(|| units.step(unit, ran))) {
                        Ok(launch) => {
                            let _ = send(&Answer::Test { unit, launch });
                        }
                        Err(_) => {
                            panicked.store(true, Ordering::Release);
                            let _ = send(&Answer::Exit(101));
                        }
                    }
                });
            if stepping.is_err() {
                panicked.store(true, Ordering::Release);
                let _ = send(&Answer::Exit(101));
                return false;
            }
        }
    });
    if panicked.load(Ordering::Acquire) {
        return false;
    }
    if !finish {
        return true;
    }
    let _report = session.debug_report().cloned();
    let code = catch_unwind(AssertUnwindSafe(move || {
        session
            .finish()
            .unwrap_or_else(|error| crate::request::report_request_error(error.as_ref()))
    }));
    hirsel_meter::trace::finish();
    let finished = code.is_ok();
    let _ = send(&Answer::Exit(code.unwrap_or(101)));
    finished
}
