use crate::store::hpack::{self, Key, Pack, Put};
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;

/// The mapping of a scanned pack can outlive its directory entry. Check the
/// mapping's own resident pages and the contents of a borrowed entry held
/// across the scan and unlink.
#[test]
fn scanning_an_unlinked_pack_releases_pages_and_keeps_borrowed_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan.hpack");
    let key = Key::of(&[9; 32]);
    let mut file = File::create_new(&path).unwrap();
    let entries = (0..32u8)
        .map(|n| Put {
            kind: 1,
            name: [n; 32],
            origin: hpack::LOCAL,
            revision: None,
            bytes: vec![n; 512 << 10],
        })
        .collect();
    hpack::write(&mut file, &key, entries).unwrap();
    let pack = Pack::open(&File::open(&path).unwrap(), &path, &key)
        .unwrap()
        .unwrap();
    fs::remove_file(&path).unwrap();
    let first = pack.entry(0).unwrap();
    let borrowed = first.as_ref();
    for n in 1..32 {
        assert!(
            pack.entry(n)
                .unwrap()
                .as_ref()
                .iter()
                .all(|&b| b == n as u8)
        );
    }
    let maps = fs::read_to_string("/proc/self/smaps").unwrap();
    let inode = file.metadata().unwrap().ino().to_string();
    let mut rows = maps.lines().skip_while(|line| {
        !line.ends_with("/scan.hpack (deleted)")
            || line.split_whitespace().nth(4) != Some(inode.as_str())
    });
    rows.next().expect("the unlinked pack is still mapped");
    let rss_kib: usize = rows
        .find_map(|line| line.strip_prefix("Rss:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(rss_kib < 4096, "16 MiB scan left {rss_kib} KiB resident");
    assert!(borrowed.iter().all(|&b| b == 0));
    assert!(pack.entry(31).unwrap().as_ref().iter().all(|&b| b == 31));
}
