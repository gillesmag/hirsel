use std::io::{self, IoSlice, Write};

/// The most bytes one `write` hands the page cache. The kernel sizes the
/// folios it allocates for a buffered write to the write's length, so one
/// multi-megabyte write asks for 2 MiB folios. On a host whose free memory is
/// fragmented, each of those allocations compacts memory and drains every
/// CPU's free page lists under the zone lock: writing a 50 MB executable that
/// way took from 50 ms to over a second (edit-loop-d-2432). Writes of at most
/// this size take smaller folios from the per-CPU lists.
pub const WRITE_CHUNK: usize = 256 << 10;

/// Write `parts` in order, as one stream, in writes of at most
/// [`WRITE_CHUNK`] bytes, without copying them into one buffer.
pub fn write_bounded(out: &mut impl Write, parts: &[&[u8]]) -> io::Result<()> {
    let mut rest = parts.to_vec();
    let mut first = 0;
    loop {
        while rest.get(first).is_some_and(|part| part.is_empty()) {
            first += 1;
        }
        if first == rest.len() {
            return Ok(());
        }
        let mut budget = WRITE_CHUNK;
        let window: Vec<IoSlice<'_>> = rest[first..]
            .iter()
            .map_while(|part| {
                let take = part.len().min(budget);
                budget -= take;
                (take > 0).then(|| IoSlice::new(&part[..take]))
            })
            .collect();
        let mut written = match out.write_vectored(&window) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        while written > 0 {
            let take = rest[first].len().min(written);
            rest[first] = &rest[first][take..];
            written -= take;
            if rest[first].is_empty() {
                first += 1;
            }
        }
    }
}
