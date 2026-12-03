use super::*;

/// Each record boundary of the pack `bytes`: the head's end, each
/// payload's start and end, each row's start, each section's start, the
/// tail's fields and the end.
pub(crate) fn boundaries(bytes: &[u8]) -> Vec<usize> {
    let tail_at = bytes.len() - TAIL;
    let tail = &bytes[tail_at..];
    let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
    let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
    let bits = u32::from_le_bytes(tail[16..20].try_into().unwrap());
    let fano_at = rows_at + rows * ROW;
    let orig_at = fano_at + (4 << bits);
    let mut cuts = vec![0, HEAD, fano_at, orig_at, tail_at, bytes.len()];
    for at in (rows_at..fano_at).step_by(ROW) {
        let row = Row::decode(&bytes[at..at + ROW]);
        cuts.extend([
            at,
            row.offset as usize,
            (row.offset + u64::from(row.stored)) as usize,
        ]);
    }
    cuts.extend([TAIL_FIELDS, TAIL_AUTH, TAIL_CHECK, TAIL - 8].map(|at| tail_at + at));
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// The range of every row of the pack `bytes`.
fn rows_of(bytes: &[u8]) -> Vec<std::ops::Range<usize>> {
    let tail = &bytes[bytes.len() - TAIL..];
    let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
    let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
    (0..rows)
        .map(|at| rows_at + at * ROW..rows_at + (at + 1) * ROW)
        .collect()
}

/// Replace the payload at `start` of the pack `bytes` with `forged`, of
/// its length, and recompute everything but the Mac: its row's check,
/// the root and the pack's check. What someone without the store key
/// can forge.
pub(crate) fn forge(bytes: &mut Vec<u8>, start: usize, forged: &[u8]) {
    let row = rows_of(bytes)
        .into_iter()
        .find(|row| Row::decode(&bytes[row.clone()]).offset == start as u64)
        .unwrap();
    bytes[start..start + forged.len()].copy_from_slice(forged);
    bytes[row.start + 56..row.end].copy_from_slice(&xxh3(forged).to_le_bytes());
    reseal_keeping_mac(bytes);
}

/// Give the row of the entry `name` of `origin` in the pack `bytes` the
/// check `check` and seal the pack again under `key`: a pack whose index
/// vouches for bytes its payload no longer holds.
pub(crate) fn stale(
    bytes: &mut Vec<u8>,
    key: &Key,
    (kind, name): (u8, [u8; 32]),
    origin: [u8; 32],
    check: u64,
) {
    let tail_at = bytes.len() - TAIL;
    let tail = &bytes[tail_at..];
    let rows_at = u64::from_le_bytes(tail[..8].try_into().unwrap()) as usize;
    let rows = u32::from_le_bytes(tail[8..12].try_into().unwrap()) as usize;
    let bits = u32::from_le_bytes(tail[16..20].try_into().unwrap());
    let orig_at = rows_at + rows * ROW + (4 << bits);
    let row = rows_of(bytes)
        .into_iter()
        .find(|range| {
            let row = Row::decode(&bytes[range.clone()]);
            let at = orig_at + 32 * usize::from(row.origin);
            row.kind == kind && row.name == name && bytes[at..at + 32] == origin
        })
        .unwrap();
    bytes[row.start + 56..row.end].copy_from_slice(&check.to_le_bytes());
    let mut tail = bytes[tail_at..].to_vec();
    let head = bytes[..HEAD].to_vec();
    seal_tail(&head, &bytes[rows_at..tail_at], &mut tail, |root| {
        Seal::Mac(key).authenticator(root)
    })
    .unwrap();
    bytes.truncate(tail_at);
    bytes.extend_from_slice(&tail);
}

/// Recompute the root and the check of the pack `bytes`, keeping its
/// authenticator.
pub(crate) fn reseal_keeping_mac(bytes: &mut Vec<u8>) {
    let tail_at = bytes.len() - TAIL;
    let rows_at = u64::from_le_bytes(bytes[tail_at..tail_at + 8].try_into().unwrap()) as usize;
    let auth = &bytes[tail_at + TAIL_AUTH..tail_at + TAIL_CHECK];
    let kept: (u8, [u8; 64]) = (auth[0], auth[8..].try_into().unwrap());
    let mut tail = bytes[tail_at..].to_vec();
    let head = bytes[..HEAD].to_vec();
    seal_tail(&head, &bytes[rows_at..tail_at], &mut tail, |_| Ok(kept)).unwrap();
    bytes.truncate(tail_at);
    bytes.extend_from_slice(&tail);
}
