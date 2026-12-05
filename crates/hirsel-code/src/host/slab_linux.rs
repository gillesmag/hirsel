//! Installing a development slab image (Gavel CS-3) in the Linux process that runs it.
//!
//! A slab host maps one image once, before any program thread starts, and never
//! replaces it, so this is not a [`Loader`](crate::Loader): no second view, no
//! publication barrier and no retirement. The text and data bands are private
//! anonymous pages a fork child inherits, as an executable's are. Text becomes RX
//! after its fixups; data stays writable, as an executable's `.data` is.

use hirsel_mod::slab::Image;

/// The name of a slab's text in `/proc/PID/maps`: `[anon:hirsel-slab]`.
const SLAB_TEXT_NAME: &std::ffi::CStr = c"hirsel-slab";

/// Map `image`, fill its import slots and words from `resolve`, apply its fixups and
/// return the address of its entry.
pub fn install_slab(
    image: &Image,
    mut resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<usize, String> {
    if image.target != super::HOST_TARGET {
        return Err(format!(
            "a slab image for {} on {}",
            image.target.triple(),
            super::HOST_TARGET.triple()
        ));
    }
    let page = super::page();
    let text_align = (image.text_align as usize).max(page);
    let text_bytes = image.text.len().next_multiple_of(page);
    let data_at = text_bytes.next_multiple_of((image.data_align as usize).max(page));
    let data_len = image.data_len();
    let total = data_at + data_len.next_multiple_of(page).max(page);
    // SAFETY: a fresh private anonymous mapping at an address the kernel picks.
    let mapped = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            total + text_align,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    if mapped == libc::MAP_FAILED {
        return Err(format!(
            "mapping a {total}-byte slab: {}",
            std::io::Error::last_os_error()
        ));
    }
    let t = (mapped as usize).next_multiple_of(text_align);
    let d = t + data_at;
    // SAFETY: `[t, t + total)` lies inside the writable mapping just made, which
    // nothing else names, and the text and data ranges are disjoint.
    let (text, data) = unsafe {
        (
            std::slice::from_raw_parts_mut(t as *mut u8, image.text.len()),
            std::slice::from_raw_parts_mut(d as *mut u8, data_len),
        )
    };
    text.copy_from_slice(&image.text);
    let slots = 8 * image.imports.len();
    data[slots..].copy_from_slice(&image.data);
    let mut addresses = Vec::with_capacity(image.imports.len());
    let mut missing = Vec::new();
    for (slot, name) in image.imports.iter().enumerate() {
        let address = resolve(name).unwrap_or_else(|| {
            missing.push(name.as_str());
            0
        });
        data[8 * slot..8 * slot + 8].copy_from_slice(&(address as u64).to_le_bytes());
        addresses.push(address as u64);
    }
    if !missing.is_empty() {
        return Err(format!("the slab host defines no {}", missing.join(", ")));
    }
    for word in &image.words {
        let value = addresses[word.import as usize].wrapping_add_signed(word.addend);
        let site = word.site as usize;
        data[site..site + 8].copy_from_slice(&value.to_le_bytes());
    }
    crate::fixup::apply(
        image.target.arch(),
        (text, t as u64),
        (data, d as u64),
        image.text_fixups.iter().copied(),
        image.data_fixups.iter().copied(),
    )
    .map_err(|index| format!("slab fixup {index} does not apply"))?;
    super::synchronize(t, t, text_bytes);
    // SAFETY: the text pages are this mapping's, and nothing runs them yet.
    if unsafe {
        libc::mprotect(
            t as *mut libc::c_void,
            text_bytes.max(page),
            libc::PROT_READ | libc::PROT_EXEC,
        )
    } != 0
    {
        return Err(format!(
            "making slab text executable: {}",
            std::io::Error::last_os_error()
        ));
    }
    // Name the text in /proc/PID/maps so a profiler can find it and read the
    // image's symbols from the script (`hirsel_prof`). A kernel built without
    // anonymous mapping names refuses; the program runs the same either way.
    // SAFETY: the range is this mapping's text, and the name is NUL-terminated.
    unsafe {
        libc::prctl(
            libc::PR_SET_VMA,
            libc::PR_SET_VMA_ANON_NAME as libc::c_ulong,
            t as libc::c_ulong,
            text_bytes.max(page) as libc::c_ulong,
            SLAB_TEXT_NAME.as_ptr() as libc::c_ulong,
        );
    }
    Ok(t + image.entry as usize)
}

/// Restore the Linux task name (`comm`) to the script's basename before entering
/// the image's `main`. The shell launcher `exec`s the slab host binary by its
/// store hash, which overwrites `comm` with the hash prefix instead of the
/// delivered program's name.
pub fn set_slab_process_name(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt as _;
    let Some(name) = path.file_name() else {
        return;
    };
    let bytes = name.as_bytes();
    let mut buf = [0u8; 16];
    let len = bytes.len().min(buf.len() - 1);
    buf[..len].copy_from_slice(&bytes[..len]);
    // SAFETY: `PR_SET_NAME` reads a NUL-terminated name of at most 16 bytes
    // from `arg2` and ignores the remaining arguments.
    unsafe {
        let _ = libc::prctl(
            libc::PR_SET_NAME,
            buf.as_ptr().cast::<libc::c_char>(),
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        );
    }
}
