//! Confined Compiler capability entry for one canonical C source member.
use crate::package_content::Content;
mod inventory;
use bytes::Bytes;
use hirsel_compiler::{check_library, read_source::*};
use std::io::{self, Write};

pub fn run_worker() -> i32 {
    let run = || -> io::Result<i32> {
        check_library::seal_worker()?;
        let (content, path, limit) = read_request(io::stdin().lock())?;
        let Ok(archive) = Content::decode_as(&Bytes::from(content), false) else {
            return Ok(MALFORMED_ARCHIVE);
        };
        inventory::write(&archive, &path, limit)
    };
    match run() {
        Ok(status) => status,
        Err(error) => {
            let _ = writeln!(
                hirsel_guard::output::stderr().lock(),
                "read_source: {error}"
            );
            2
        }
    }
}
