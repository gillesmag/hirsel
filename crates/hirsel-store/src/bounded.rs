use std::io::{self, IoSlice, Write};

/// Cap each write so the kernel allocates small folios from per-CPU lists
/// rather than triggering 2 MiB folio compaction under the zone lock.
pub const WRITE_CHUNK: usize = 256 << 10;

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
