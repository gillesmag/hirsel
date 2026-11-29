//! TEST ONLY. The installer worker with a fault at one named barrier, chosen
//! by `HIRSEL_FAULT=<kill-before|kill-after|fail>:<barrier>[:<errno>]`.
//! `kill-*` SIGKILLs this process; `fail` makes that step fail with `errno`
//! (`ENOSPC`, `EXDEV`, `EIO` or `EACCES`).
use hirsel_distribution::{Barrier, Hooks};
use rustix::io::Errno;
use std::io;

struct Fault {
    when: String,
    barrier: Barrier,
    errno: Errno,
}

impl Hooks for Fault {
    fn before(&self, barrier: Barrier) -> io::Result<()> {
        if barrier != self.barrier {
            return Ok(());
        }
        match self.when.as_str() {
            "kill-before" => kill(),
            "fail" => Err(io::Error::from_raw_os_error(self.errno.raw_os_error())),
            _ => Ok(()),
        }
    }

    fn after(&self, barrier: Barrier) {
        if barrier == self.barrier && self.when == "kill-after" {
            kill();
        }
    }
}

fn kill() -> ! {
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
    unreachable!("SIGKILL is not deliverable to itself")
}

hirsel_guard::install!();

fn main() {
    let spec = std::env::var("HIRSEL_FAULT").expect("HIRSEL_FAULT names the fault");
    let mut parts = spec.split(':');
    let when = parts.next().unwrap_or_default().to_owned();
    let name = parts.next().unwrap_or_default();
    let barrier = *Barrier::ALL
        .iter()
        .find(|barrier| barrier.name() == name)
        .expect("HIRSEL_FAULT names a barrier");
    let errno = match parts.next().unwrap_or("EIO") {
        "ENOSPC" => Errno::NOSPC,
        "EXDEV" => Errno::XDEV,
        "EACCES" => Errno::ACCESS,
        _ => Errno::IO,
    };
    let fault = Fault {
        when,
        barrier,
        errno,
    };
    std::process::exit(hirsel_distribution::worker::main(
        std::env::args_os().skip(1).collect(),
        &fault,
    ));
}
