use crate::provider_tests::Fixture;
use hirsel_core_ids::dir_port::{ENTRY_NAME_MAX, ENTRY_RECORD_MAX};
use hirsel_rt_host::provider::*;
use hirsel_rt_kernel::provider::*;

/// The longest name the host accepts, of a three-byte character that no
/// normalization rewrites, is listed whole: no host bound below it.
#[test]
fn the_longest_host_name_lists_whole() {
    crate::openat2_required::require();
    let mut f = Fixture::new();
    let long = f.root.path().join("long");
    std::fs::create_dir(&long).unwrap();
    let longest = (1..=ENTRY_NAME_MAX / 3)
        .rev()
        .map(|chars| "€".repeat(chars))
        .find(|name| std::fs::File::create(long.join(name)).is_ok())
        .unwrap();
    let listing = f.simple(ENTRIES, f.dir, b"long", 0);
    assert_eq!(listing.error, IoError::OK);
    let mut record = [0; ENTRY_RECORD_MAX];
    let (batch, len) = f.call(NEXT_ENTRIES, listing.value, b"", 0, &mut record, 0);
    assert_eq!((batch.error, batch.value), (IoError::OK, 1));
    let size = (longest.len() as u16).to_le_bytes();
    assert_eq!(
        record[..len],
        [&[0, size[0], size[1]], longest.as_bytes()].concat()
    );
    assert_eq!(
        f.simple(CLOSE_ENTRIES, listing.value, b"", 0).error,
        IoError::OK
    );
}
