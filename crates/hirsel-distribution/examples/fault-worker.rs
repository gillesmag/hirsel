#[cfg(hirsel_fault_laws)]
use hirsel_distribution::{Barrier, Hooks};
#[cfg(hirsel_fault_laws)]
use hirsel_test_platform::fault::{Armed, CONTROLLER_FLAG, Point, Role};
#[cfg(hirsel_fault_laws)]
use std::io;
#[cfg(hirsel_fault_laws)]
use std::sync::Mutex;

#[cfg(hirsel_fault_laws)]
struct Fault(Mutex<Armed>);

#[cfg(hirsel_fault_laws)]
impl Hooks for Fault {
    fn before(&self, barrier: Barrier) -> io::Result<()> {
        self.0.lock().unwrap().hit(match barrier {
            Barrier::Extract => Point::ExtractBefore,
            Barrier::Publish => Point::PublishBefore,
            Barrier::Commit => Point::CommitBefore,
        })
    }

    fn after(&self, barrier: Barrier) {
        self.0
            .lock()
            .unwrap()
            .hit(match barrier {
                Barrier::Extract => Point::ExtractAfter,
                Barrier::Publish => Point::PublishAfter,
                Barrier::Commit => Point::CommitAfter,
            })
            .unwrap();
    }
}

#[cfg(hirsel_fault_laws)]
fn arm(args: &[std::ffi::OsString]) -> io::Result<(Option<Fault>, &[std::ffi::OsString])> {
    let [flag, fd, invocation @ ..] = args else {
        return Ok((None, args));
    };
    if flag != CONTROLLER_FLAG {
        return Ok((None, args));
    }
    let fd = fd.to_str().and_then(|fd| fd.parse().ok()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid controller descriptor")
    })?;
    // SAFETY: this test program adopts the designated inherited descriptor once,
    // before it can open any qualification inputs or start another program.
    let socket = unsafe { hirsel_test_platform::fault::inherit(fd) }?;
    socket.set_read_timeout(Some(std::time::Duration::from_secs(120)))?;
    socket.set_write_timeout(Some(std::time::Duration::from_secs(120)))?;
    let armed = Armed::receive(socket, |role| role == Role::Distribution)?;
    Ok((Some(Fault(Mutex::new(armed))), invocation))
}

hirsel_guard::install!();

#[path = "fault_worker/qualification.rs"]
mod qualification;
use qualification::Fixture;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(hirsel_fault_laws)]
    let (fault, args) = arm(&args).unwrap();
    if args.first().is_some_and(|verb| verb == "candidate") {
        return finish(qualification::candidate(&args[1..]));
    }
    let fixture = if args.first().is_some_and(|v| v == "qualify") {
        Fixture::explicit(&args[1..])
    } else {
        let directory = std::env::var_os("HIRSEL_QUALIFICATION_DIR")
            .expect("usage: fault-worker qualify ROOT GRANTS CATALOG ASSETS -- ARGV | candidate DIR TAG PAYLOAD");
        Ok(Fixture::directory(
            std::path::Path::new(&directory),
            args.to_vec(),
        ))
    };
    #[cfg(hirsel_fault_laws)]
    if let Some(fault) = fault {
        return finish(fixture.and_then(|fixture| fixture.run(&fault)));
    }
    finish(fixture.and_then(|fixture| fixture.run(&())));
}

fn finish(result: hirsel_distribution::Result<i32>) {
    if let Ok(code) = result {
        std::process::exit(code);
    }
    if let Err(error) = result {
        eprintln!("hirsel: {}: {}", error.code.name(), error);
        for next in &error.next {
            eprintln!("next {next}");
        }
        std::process::exit(error.code.exit());
    }
}
