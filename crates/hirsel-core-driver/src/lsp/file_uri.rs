use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub(super) fn file_uri(path: &Path) -> String {
    use std::fmt::Write;

    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            uri.push(char::from(byte));
        } else {
            write!(uri, "%{byte:02X}").unwrap();
        }
    }
    uri
}
