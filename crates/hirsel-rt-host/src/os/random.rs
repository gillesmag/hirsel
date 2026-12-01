//! getrandom(2) into a request's spare capacity or a caller's buffer.
use super::Request;
use hirsel_rt_kernel::provider::Outcome;
use std::io;

#[cfg(feature = "unit-check")]
pub type Read = fn(*mut u8, usize, u32) -> io::Result<usize>;

#[cfg(feature = "unit-check")]
thread_local! {
    pub static READ: std::cell::Cell<Option<Read>> = const { std::cell::Cell::new(None) };
}

pub(super) fn issue(request: &mut Request) -> Outcome {
    struct Pinned<'a>(&'a mut Request);
    // SAFETY: the unit is parked, with exclusive access to the pinned request
    // and its buffer transferred to the helper until it returns.
    unsafe impl Send for Pinned<'_> {}

    // Only an early boot's unseeded pool can wait.
    let result = match draw(request, hirsel_rt_kernel::host::sys::RANDOM_NOWAIT) {
        Err(error) if error.raw_os_error() == Some(libc::EAGAIN) => {
            let pinned = Pinned(request);
            hirsel_rt_kernel::units::off_slot(
                hirsel_rt_kernel::units::HostCall::System,
                move || {
                    let pinned = pinned;
                    draw(pinned.0, 0)
                },
            )
        }
        result => result,
    };
    // host.random has no error result. A failed draw ends the run before it
    // can publish bytes or record a delivery.
    result.unwrap_or_else(|error| {
        hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_bytes(
            format!("host.random: {error}").as_bytes(),
        ))
    })
}

fn draw(request: &mut Request, flags: u32) -> io::Result<Outcome> {
    let spare = request.buffer.capacity.saturating_sub(request.buffer.len);
    if spare != 0 {
        // SAFETY: the request pins the writable spare capacity, which may be uninitialized.
        let data = unsafe { request.buffer.data.add(request.buffer.len) };
        fill(data, spare, flags)?;
    }
    request.buffer.len += spare;
    Ok(Outcome {
        written: spare as u64,
        ..Outcome::default()
    })
}

pub(super) fn fill(mut data: *mut u8, mut remaining: usize, flags: u32) -> io::Result<()> {
    while remaining != 0 {
        let n = read(data, remaining, flags)?;
        if n == 0 {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        data = data.wrapping_add(n);
        remaining -= n;
    }
    Ok(())
}

fn read(data: *mut u8, len: usize, flags: u32) -> io::Result<usize> {
    #[cfg(feature = "unit-check")]
    if let Some(read) = READ.get() {
        return read(data, len, flags);
    }
    // SAFETY: fill's callers provide a live writable range of the given length.
    super::syscall(unsafe { hirsel_rt_kernel::host::sys::random(data, len, flags) })
        .map(|n| n as usize)
}
