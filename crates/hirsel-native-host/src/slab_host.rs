//! The slab host's process entry (Gavel CS-3). A development program is a slab image,
//! delivered as a script that execs `HOST SCRIPT ARGS...`. The host maps the image
//! at the offset recorded by the launcher prefix and binds its imports
//! to this host's own definitions and runs the image's `main` as an executable would
//! run it, with `ARGS` and the script's path as its name. The host's generated
//! `main` passes the table of names it defines, sorted by name.
use std::ffi::{CStr, c_char};

/// One name the host defines.
#[repr(C)]
pub struct HostSymbol {
    name: *const u8,
    len: usize,
    address: usize,
}

type Main = unsafe extern "C" fn(i32, *const *const c_char) -> i32;

/// Exit status 103, a run that did not start (PROG-3).
const NOT_STARTED: i32 = 103;

/// Written straight to fd 2, as the runtime's own stops are: a second caller of
/// std's `Stderr` formatting changes how a release program inlines it (AWFY).
fn refuse(reason: &str) -> i32 {
    use std::io::Write as _;
    use std::os::fd::FromRawFd as _;
    let line = format!("run stop: SlabImage: {reason}\n");
    // SAFETY: fd 2 is this process's standard error, which the borrow never closes.
    let mut stderr = std::mem::ManuallyDrop::new(unsafe { std::fs::File::from_raw_fd(2) });
    let _ = stderr.write_all(line.as_bytes());
    NOT_STARTED
}

/// # Safety
/// `argv` holds `argc` C strings; `symbols` holds `count` rows sorted by name, each
/// naming a live definition of this process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_slab_main(
    argc: i32,
    argv: *const *const c_char,
    symbols: *const HostSymbol,
    count: usize,
) -> i32 {
    if argc < 2 {
        return refuse("no image to run");
    }
    // SAFETY: the caller's contract.
    let (path, symbols) = unsafe {
        (
            CStr::from_ptr(*argv.add(1)),
            std::slice::from_raw_parts(symbols, count),
        )
    };
    let path = std::path::Path::new(
        <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path.to_bytes()),
    );
    let read = || {
        use std::io::Read as _;
        use std::os::unix::fs::MetadataExt as _;
        let mut file = std::fs::File::open(path)?;
        let held = file.metadata()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let image = hirsel_rt_kernel::running_image::SlabImage {
            path: std::fs::canonicalize(path)?,
            dev: held.dev(),
            ino: held.ino(),
        };
        Ok::<_, std::io::Error>((bytes, image))
    };
    let bytes = match read() {
        Ok((bytes, image)) => {
            hirsel_rt_kernel::running_image::record_slab(image);
            bytes
        }
        Err(error) => return refuse(&format!("{}: {error}", path.display())),
    };
    let Some(start) = hirsel_mod::slab::image_start(&bytes) else {
        return refuse("not a slab script");
    };
    let image = match hirsel_mod::slab::Image::parse(&bytes[start..]) {
        Ok(image) => image,
        Err(error) => return refuse(error),
    };
    drop(bytes);
    let resolve = |name: &str| {
        let at = symbols
            .binary_search_by(|row| {
                // SAFETY: each row names `len` bytes of the host's name table.
                unsafe { std::slice::from_raw_parts(row.name, row.len) }.cmp(name.as_bytes())
            })
            .ok()?;
        Some(symbols[at].address)
    };
    let entry = match hirsel_code::slab::install(&image, resolve) {
        Ok(entry) => entry,
        Err(error) => return refuse(&error),
    };
    drop(image);
    hirsel_code::slab::set_process_name(path);
    // SAFETY: the image's entry is its generated C `main`, installed executable above.
    unsafe {
        let main = std::mem::transmute::<usize, Main>(entry);
        main(argc - 1, argv.add(1))
    }
}
