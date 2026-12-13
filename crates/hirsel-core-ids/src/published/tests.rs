use super::*;

#[test]
fn lookup_key_encoding_visits_once_and_keeps_the_compact_bytes() {
    struct Counted<'a>(&'a std::cell::Cell<u32>);
    impl Serialize for Counted<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            self.0.set(self.0.get() + 1);
            42u32.serialize(s)
        }
    }
    let count = std::cell::Cell::new(0);
    assert_eq!(encode_lookup_key(&Counted(&count)), [42]);
    assert_eq!(count.get(), 1);
    let path = crate::DefPath::from_full("library@1/parent/child/answer").unwrap();
    let long = "long\0borrowed\u{00e9}".repeat(64);
    let key = (&path, long.as_str(), vec![0u32, 42, u32::MAX]);
    let mut expected = b"\x07library\x011\x02\x06parent\x05child\x06answer".to_vec();
    expected.push(251);
    expected.extend((long.len() as u16).to_le_bytes());
    expected.extend(long.as_bytes());
    expected.extend([3, 0, 42, 252]);
    expected.extend(u32::MAX.to_le_bytes());
    assert_eq!(encode_lookup_key(&key), expected);
    assert_eq!(encode_lookup_key("borrowed"), b"\x08borrowed");
}

#[test]
fn sparse_cells_cover_all_key_widths_and_keep_references() {
    let rows = Sparse::default();
    let first = rows
        .get_or_try_init(0, || Ok(String::from("zero")))
        .unwrap();
    let address = first.as_ptr();
    for bit in 0..64 {
        let key = 1u64 << bit;
        assert_eq!(
            rows.get_or_try_init(key, || Ok(key.to_string())).unwrap(),
            &key.to_string()
        );
    }
    assert_eq!(first, "zero");
    assert_eq!(
        rows.get_or_try_init(0, || panic!("cached"))
            .unwrap()
            .as_ptr(),
        address
    );
    assert_eq!(rows.len(), 65);
    assert!(
        rows.get_or_try_init(u64::MAX, || Err(io::Error::other("retry")))
            .is_err()
    );
    assert_eq!(rows.len(), 65);
    assert_eq!(
        rows.get_or_try_init(u64::MAX, || Ok(String::from("last")))
            .unwrap(),
        "last"
    );
}
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct Prefix;
impl Provider<u32> for Prefix {
    fn row(&self, index: u32) -> io::Result<u32> {
        assert!(index < 2, "row {index} is past the published prefix");
        Ok(10 + index)
    }
}
impl Provider<(u32, u32)> for Prefix {
    fn row(&self, index: u32) -> io::Result<(u32, u32)> {
        assert_eq!(index, 0);
        Ok((7, 42))
    }
    fn find(&self, key: &[u8]) -> io::Result<Option<u32>> {
        Ok((key == [7]).then_some(0))
    }
}
#[test]
fn ids_past_the_prefix_and_owned_entries_stay_local() {
    let descriptor = Descriptor {
        namespace: ContentHash::of_bytes(b"prefix-rows"),
        table: 0,
        len: 2,
    };
    let provider: Arc<dyn Provider<u32>> = Arc::new(Prefix);
    let mut rows = Table::published(bind(descriptor, provider));
    rows.push(20);
    rows.push(21);
    let got: Vec<_> = (0..5).map(|i| rows.get(i).copied()).collect();
    assert_eq!(got, [Some(10), Some(11), Some(20), Some(21), None]);
    let provider: Arc<dyn Provider<(u32, u32)>> = Arc::new(Prefix);
    let map = Map::published(bind(
        Descriptor {
            table: 1,
            len: 1,
            ..descriptor
        },
        provider,
    ));
    let mut other = map.clone();
    assert_eq!((other.get(&7), other.get(&8)), (Some(&42), None));
    assert_eq!(other.index_of(&8), None);
    other.insert(8, 1);
    assert_eq!((other.get(&8), other.index_of(&8)), (Some(&1), Some(1)));
    other.insert(7, 99);
    assert_eq!((other.get(&7), other.get(&8)), (Some(&99), Some(&1)));
    assert_eq!((map.get(&7), map.get(&8)), (Some(&42), None));
    assert_eq!((map.index_of(&7), map.index_of(&8)), (Some(0), None));
}
struct Missing;
impl Provider<u64> for Missing {
    fn row(&self, _: u32) -> io::Result<u64> {
        Err(io::Error::other("damaged external row"))
    }
}
#[test]
fn external_row_failure_returns_io_without_masking_compiler_panics() {
    let descriptor = Descriptor {
        namespace: ContentHash::of_bytes(b"missing"),
        table: 0,
        len: 1,
    };
    let rows = Table::published(bind(descriptor, Arc::new(Missing)));
    let error = catch_io(|| Ok(rows[0])).unwrap_err();
    assert_eq!(error.to_string(), "damaged external row");
    assert!(std::panic::catch_unwind(|| catch_io::<()>(|| panic!("compiler bug"))).is_err());
}

struct Image(u32);
impl Image {
    fn rows(&self, table: u32) -> Vec<Vec<u8>> {
        let tag = u8::try_from(self.0 * 100 + table * 10).unwrap();
        match table {
            0 => vec![vec![7, tag], vec![9, tag + 1]],
            1 => vec![vec![9, tag], vec![7, tag + 1]],
            _ => vec![vec![tag]],
        }
    }
}
impl Source for Image {
    fn row(&self, table: Descriptor, index: u32) -> io::Result<Vec<u8>> {
        Ok(self.rows(table.table)[index as usize].clone())
    }
    fn find(&self, table: Descriptor, key: &[u8]) -> io::Result<Option<u32>> {
        Ok(self
            .rows(table.table)
            .iter()
            .position(|row| row.starts_with(key))
            .map(|i| i as u32))
    }
}
#[test]
fn same_typed_tables_of_two_images_answer_apart() {
    let open = |tag: u32| {
        let namespace = ContentHash::of_bytes(&tag.to_le_bytes());
        (Reader::new(namespace, Arc::new(Image(tag))), namespace)
    };
    let ((one, ns1), (two, ns2)) = (open(1), open(2));
    let at = |namespace, table, len| Descriptor {
        namespace,
        table,
        len,
    };
    for (reader, namespace, tag) in [(&one, ns1, 100), (&two, ns2, 200)] {
        let first: Map<u32, u32> = reader.map(at(namespace, 0, 2)).unwrap();
        let second: Map<u32, u32> = reader.map(at(namespace, 1, 2)).unwrap();
        let (first, second) = (first.clone(), second.clone());
        assert_eq!((first.get(&7), first.index_of(&7)), (Some(&tag), Some(0)));
        assert_eq!(
            (second.get(&7), second.index_of(&7)),
            (Some(&(tag + 11)), Some(1))
        );
        let rows: Vec<Table<u32>> = [2, 3]
            .map(|t| reader.table(at(namespace, t, 1)).unwrap())
            .into();
        assert_eq!((rows[0][0], rows[1][0]), (tag + 20, tag + 30));
        let wire = encode_row(&second).unwrap();
        let decoded: Map<u32, u32> = reader.decode(|| decode_row(&wire)).unwrap();
        assert_eq!(decoded.get(&9), Some(&(tag + 10)));
    }
    let wire = encode_row(&one.map::<u32, u32>(at(ns1, 0, 2)).unwrap()).unwrap();
    assert!(two.decode(|| decode_row::<Map<u32, u32>>(&wire)).is_err());
    assert!(decode_row::<Map<u32, u32>>(&wire).is_err());
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
struct Asking(u32);
thread_local! {
    static ASKED: Map<u32, u32> = Map::published(bind(
        Descriptor { namespace: ContentHash::of_bytes(b"asked"), table: 1, len: 1 },
        Arc::new(Prefix) as Arc<dyn Provider<(u32, u32)>>,
    ))
    .clone();
}
impl Serialize for Asking {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        assert_eq!(ASKED.with(|asked| asked.get(&7).copied()), Some(42));
        assert_ne!(self.0, 13, "a key that cannot encode");
        self.0.serialize(s)
    }
}
struct Asker;
impl Provider<(Asking, u32)> for Asker {
    fn row(&self, index: u32) -> io::Result<(Asking, u32)> {
        Ok((Asking(7 + index), 70 + index))
    }
    fn find(&self, key: &[u8]) -> io::Result<Option<u32>> {
        assert_eq!(ASKED.with(|asked| asked.index_of(&7)), Some(0));
        Ok(match key {
            [7] => Some(0),
            [8] => Some(1),
            _ => None,
        })
    }
}
#[test]
fn lookups_inside_a_lookup_and_after_an_unwind_answer_exactly() {
    let map = Map::published(bind(
        Descriptor {
            namespace: ContentHash::of_bytes(b"asker"),
            table: 0,
            len: 2,
        },
        Arc::new(Asker) as Arc<dyn Provider<(Asking, u32)>>,
    ))
    .clone();
    assert_eq!(
        (map.get(&Asking(8)), map.get(&Asking(7))),
        (Some(&71), Some(&70))
    );
    assert_eq!(map.get(&Asking(9)), None);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| map.get(&Asking(13))));
    assert!(unwound.is_err());
    assert_eq!(
        (map.get(&Asking(8)), map.index_of(&Asking(9))),
        (Some(&71), None)
    );
    assert_eq!(
        (map.get(&Asking(10)), map.index_of(&Asking(7))),
        (None, Some(0))
    );
    assert_eq!(encode_lookup_key(&Asking(8)), [8]);
}

#[derive(Default)]
struct Flaky {
    finds: std::sync::atomic::AtomicU32,
    rows: std::sync::atomic::AtomicU32,
}
impl Provider<(u32, u32)> for Flaky {
    fn row(&self, index: u32) -> io::Result<(u32, u32)> {
        match self.rows.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
            0 => Err(io::Error::other("row failed")),
            _ => Ok((7, 42 + index)),
        }
    }
    fn find(&self, key: &[u8]) -> io::Result<Option<u32>> {
        match self
            .finds
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        {
            0 => Err(io::Error::other("find failed")),
            _ => Ok((key == [7]).then_some(0)),
        }
    }
}
#[test]
fn a_failed_lookup_leaves_no_answer() {
    let map = Map::published(bind(
        Descriptor {
            namespace: ContentHash::of_bytes(b"flaky"),
            table: 0,
            len: 1,
        },
        Arc::new(Flaky::default()) as Arc<dyn Provider<(u32, u32)>>,
    ))
    .clone();
    let ask = || catch_io(|| Ok(map.get(&7).copied())).map_err(|e| e.to_string());
    assert_eq!(ask(), Err("find failed".into()));
    assert_eq!(ask(), Err("row failed".into()));
    assert_eq!(ask(), Ok(Some(42)));
}
