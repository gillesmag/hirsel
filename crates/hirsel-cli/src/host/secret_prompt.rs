use hirsel_core_net::host_envelope::PrivateBytes;
use std::io;

#[cfg(target_os = "linux")]
pub(crate) fn read(_: usize) -> io::Result<PrivateBytes> {
    use std::process::{Command, Stdio};
    // The caller selected terminal input. No cache key is supplied.
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let output = Command::new("/usr/bin/systemd-ask-password")
        .args(["--timeout=0", "--echo=no", "Hirsel secret:"])
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output()?;
    let mut bytes = PrivateBytes::new(output.stdout);
    if !output.status.success() {
        return Err(io::Error::other("secret input cancelled"));
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(bytes)
}

#[cfg(target_os = "macos")]
pub(crate) fn read(limit: usize) -> io::Result<PrivateBytes> {
    use std::ffi::{CStr, c_char, c_int};
    unsafe extern "C" {
        fn readpassphrase(
            prompt: *const c_char,
            buf: *mut c_char,
            bufsiz: usize,
            flags: c_int,
        ) -> *mut c_char;
    }
    let mut buf = PrivateBytes::new(vec![0; limit + 2]);
    // SAFETY: the live buffer includes space for the terminating NUL. The
    // Darwin libc routine disables echo, restores the terminal across signals,
    // and RPP_REQUIRE_TTY (0x02) refuses when there is no controlling terminal.
    let result = unsafe {
        readpassphrase(
            c"Hirsel secret: ".as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            2,
        )
    };
    if result.is_null() {
        return Err(io::Error::last_os_error());
    }
    let len = CStr::from_bytes_until_nul(&buf)
        .expect("readpassphrase terminates the buffer")
        .to_bytes()
        .len();
    buf.truncate(len);
    Ok(buf)
}
