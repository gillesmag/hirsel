//! The receiver of the launcher's secret rights (docs/spec/launch.md "Secret rights"):
//! the runtime reads the whole descriptor before any worker or guest code runs and holds
//! each right as a granted `Secret`. The program reaches one only as a `Secret` holder.
use super::{Made, Origin, Secret, Secrets};
use hirsel_core_net::{
    SecretPolicy,
    secret_aead::SecretBytes,
    secret_rights::{MAX_LEN, SECRET_RIGHTS_ENV, decode, designation},
};
use hirsel_rt_kernel::Context;
use std::{
    io::{self, Read},
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

/// Grant ordinals of secret rights start above every entry grant's.
const FIRST_ORDINAL: u64 = 1 << 32;

static RIGHTS: Mutex<Vec<(u64, Secret)>> = Mutex::new(Vec::new());

fn refusal() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "secret rights are not this launcher's",
    )
}

/// Every right of the descriptor behind `pipe`, read to its end.
pub fn receive(pipe: OwnedFd) -> io::Result<Vec<(u64, Secret)>> {
    // SAFETY: fstat fills the zeroed record for an owned descriptor.
    let fifo = unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        libc::fstat(pipe.as_raw_fd(), &mut stat) == 0
            && stat.st_mode & libc::S_IFMT == libc::S_IFIFO
    };
    if !fifo {
        return Err(refusal());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_LEN + 1));
    std::fs::File::from(pipe)
        .take(MAX_LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    let rights = decode(&bytes).ok_or_else(refusal)?;
    rights
        .into_iter()
        .zip(FIRST_ORDINAL..)
        .map(|(right, ordinal)| {
            let policy = SecretPolicy::parse(&right.policy).ok_or_else(refusal)?;
            let secret = Secret::new(
                Origin::root(Made::Granted(ordinal)),
                policy,
                Some(Arc::new(SecretBytes::new(right.material))),
                None,
            );
            Ok((right.label, secret))
        })
        .collect()
}

/// Runs once before any worker or guest code. Without the launcher's designation this
/// process holds no secret right.
/// # Safety
/// No other thread exists, and the launcher transferred the designated descriptor.
pub(crate) unsafe fn bootstrap() -> io::Result<()> {
    let Some(value) = std::env::var_os(SECRET_RIGHTS_ENV) else {
        return Ok(());
    };
    // SAFETY: the environment is read before any other thread starts.
    unsafe { std::env::remove_var(SECRET_RIGHTS_ENV) };
    let value = value.to_str().ok_or_else(refusal)?;
    let fd: i32 = value
        .split_once(':')
        .and_then(|(_, fd)| fd.parse().ok())
        .filter(|fd| *fd > libc::STDERR_FILENO)
        .ok_or_else(refusal)?;
    // SAFETY: getppid has no failure.
    if value != designation(unsafe { libc::getppid() }, fd) {
        return Err(refusal());
    }
    *RIGHTS.lock().unwrap() = receive(crate::entry::take_inherited(fd)?)?;
    Ok(())
}

/// `what` 1 is the label of right `index`, 0 for none; `what` 0 is a new holder of its
/// `Secret` in `secrets`, 0 for none.
pub fn take(rights: &[(u64, Secret)], secrets: &mut Secrets, index: u64, what: u64) -> u64 {
    let Some((label, secret)) = usize::try_from(index).ok().and_then(|at| rights.get(at)) else {
        return 0;
    };
    match what {
        0 => secrets.push(secret.clone(), None),
        1 => *label,
        _ => 0,
    }
}

/// Read one secret right of this process.
/// # Safety
/// The guest entry pins the context and its host files on this worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_secret_right(
    context: *mut Context,
    index: u64,
    what: u64,
) -> u64 {
    let rights = RIGHTS.lock().unwrap();
    // SAFETY: the run's grants outlive its units.
    let mut secrets = unsafe {
        (*crate::host_file::files(context))
            .registry
            .run_grants()
            .secrets()
            .lock()
            .unwrap()
    };
    take(&rights, &mut secrets, index, what)
}
