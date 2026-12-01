use super::*;

fn adopt(directory: &Directory, address: usize) -> u64 {
    let row = Row {
        adapters: Adapters::Compute(address),
        capture: 0,
        declarations: None,
    };
    directory.adopt(|rows| Ok(rows.push(row))).unwrap()
}

fn serves(directory: &Directory, handle: u64) -> Option<usize> {
    let table = directory.find(handle)?;
    // SAFETY: the test holds the handle.
    match unsafe { &(&(*table).0)[0].adapters } {
        Adapters::Compute(address) => Some(*address),
        _ => None,
    }
}

/// A Program runs many Places on one Execution. A handle reaches only its own
/// table, a released or never-issued handle reaches none even after its cell
/// is reused, and tables still adopted at the end are the directory's to free.
#[test]
fn adopted_handle_reaches_only_its_own_table() {
    let directory = Directory::default();
    let handles: Vec<u64> = (0..40).map(|i| adopt(&directory, 100 + i)).collect();
    for (i, &handle) in handles.iter().enumerate() {
        assert_ne!(handle & ADOPTED, 0);
        assert_eq!(serves(&directory, handle), Some(100 + i));
    }
    directory.release(handles[9]);
    assert_eq!(serves(&directory, handles[9]), None);
    let reused = adopt(&directory, 7);
    assert_eq!(reused & INDEX_MASK, handles[9] & INDEX_MASK);
    assert_eq!(serves(&directory, handles[9]), None, "stale handle served");
    assert_eq!(serves(&directory, reused), Some(7));
    directory.release(handles[9]);
    assert_eq!(serves(&directory, reused), Some(7), "stale release took it");
    assert_eq!(serves(&directory, ADOPTED | INDEX_MASK), None);
    assert_eq!(serves(&directory, handles[8]), Some(108));
    assert!(directory.adopt(|_| Err(3)).is_err());
    assert_eq!(
        adopt(&directory, 9) & INDEX_MASK,
        40,
        "a refused read kept its cell"
    );
}
