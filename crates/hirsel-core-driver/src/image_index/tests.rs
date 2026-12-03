use super::*;
use hirsel_core_ids::{DefPath, published::decode_row};

/// Two string keys whose hashes agree in the compact tag, so in a small map
/// they share a home slot and a tag and only the row bytes tell them apart.
fn colliding() -> (String, String) {
    let mut seen = std::collections::HashMap::new();
    for i in 0u64.. {
        let key = format!("k{i}");
        let hash = key_hash(&encode_row(&key).unwrap());
        if let Some(other) = seen.insert(hash >> 48, key.clone()) {
            return (other, key);
        }
    }
    unreachable!()
}

/// Law: a query encodes as the stored key it names, for every published
/// key type and the type it is queried by; a new pair belongs here.
#[test]
fn queries_encode_as_their_stored_keys() {
    use hirsel_core_front::{TyId, TyKind};
    use hirsel_core_ids::published::with_lookup_key;
    use hirsel_core_resolve::ModuleId;
    use hirsel_core_syntax::Symbol;
    fn same<K: Serialize, Q: Serialize + ?Sized>(stored: &K, query: &Q) {
        let bytes = encode_row(stored).unwrap();
        assert_eq!(with_lookup_key(stored, <[u8]>::to_vec), bytes);
        assert_eq!(with_lookup_key(query, <[u8]>::to_vec), bytes);
    }
    let text: Arc<str> = Arc::from("library\0é");
    same(&text, &*text);
    let path = DefPath::from_full("library@1/parent/child").unwrap();
    same(&path, &path);
    same(&ModuleId(3), &ModuleId(3));
    same(&Symbol(9), &Symbol(9));
    same(&(ModuleId(3), Symbol(9)), &(ModuleId(3), Symbol(9)));
    same(&(ModuleId(3), 4u32), &(ModuleId(3), 4u32));
    same(&(Symbol(1), Symbol(2)), &(Symbol(1), Symbol(2)));
    let kind = TyKind::Tuple(vec![TyId(1), TyId(2)]);
    same(&kind, &kind);
}

/// Law: every query against the published sections answers what a linear
/// scan of the published rows answers: the row with that key, or none.
#[test]
fn section_lookups_agree_with_a_linear_scan_of_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::image(dir.path()).unwrap();
    let namespace = ContentHash::of_bytes(b"section-lookup-law");
    let index = Arc::new(DiskIndex::new(dir.path()).unwrap());
    let reader = Reader::new(namespace, index.clone());
    let (a, b) = colliding();
    let big = vec![7u8; 3 * Class::Large.size() + 5];
    let strings: Vec<(String, Vec<u8>)> = ["a", "ab", "", "a\0"]
        .into_iter()
        .map(String::from)
        .chain([a.clone(), b.clone()])
        .enumerate()
        .map(|(i, k)| {
            (
                k,
                if i == 1 {
                    big.clone()
                } else {
                    vec![i as u8; 900]
                },
            )
        })
        .collect();
    let parent = DefPath::from_full("library@1/parent").unwrap();
    let child = DefPath::from_full("library@1/parent/child").unwrap();
    let paths = vec![(parent.clone(), 1u32), (child.clone(), 2)];
    let numbers: Vec<(u64, u64)> = (0..3000).map(|i| (i * 7919, i)).collect();
    let lone = vec![(a.clone(), vec![1u8])];
    let rows: Vec<Vec<u8>> = (0..40).map(|i| vec![i as u8; 1000 + i]).collect();

    let mut writer = Writer::new(reader.clone());
    writer.map::<String, Vec<u8>>(&Map::default()).unwrap();
    writer
        .map(&strings.iter().cloned().collect::<Map<_, _>>())
        .unwrap();
    writer
        .map(&paths.iter().cloned().collect::<Map<_, _>>())
        .unwrap();
    writer
        .map(&numbers.iter().cloned().collect::<Map<_, _>>())
        .unwrap();
    writer
        .map(&lone.iter().cloned().collect::<Map<_, _>>())
        .unwrap();
    writer.table(&Table::<Vec<u8>>::default()).unwrap();
    writer.table(&Table::from(rows.clone())).unwrap();
    writer.table(&Table::from(vec![big.clone()])).unwrap();
    let spellings = [b.as_str(), "aa", "", a.as_str(), "a"];
    let names = writer
        .indexed_table(&Table::from(spellings.map(Arc::<str>::from).to_vec()))
        .unwrap();
    // Outward rows move ahead of the others within and across words of 64
    // marks, and an entry is found by its key wherever its row is placed.
    let marks: Vec<bool> = (0..200)
        .map(|i| i % 3 == 0 || (64..70).contains(&i))
        .collect();
    let marked: Vec<Vec<u8>> = (0..200).map(|i| vec![i as u8; 1 + i % 40]).collect();
    let outward = writer
        .outward_table(&Table::from(marked.clone()), &marks)
        .unwrap();
    let outward_map = writer
        .outward_map(
            &numbers.iter().cloned().collect::<Map<_, _>>(),
            &|v: &u64| v % 5 == 0,
        )
        .unwrap();
    let (sections, _) = writer.finish(&store).unwrap();
    let hash = store.put(&sections.encode().unwrap()).unwrap();
    // Read back through the store, as an opened image is.
    index.open(hash, hash);
    let lens: Vec<u32> = [0, strings.len(), 2, numbers.len(), 1, 0, rows.len(), 1]
        .map(|n| n as u32)
        .into();
    let d = |table: usize| Descriptor {
        namespace,
        table: table as u32,
        len: lens[table],
    };

    fn check<K, V>(index: &DiskIndex, d: Descriptor, rows: &[(K, V)], queries: &[K])
    where
        K: Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
        V: serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        for query in rows.iter().map(|(k, _)| k).chain(queries) {
            let expected = rows.iter().find(|(k, _)| k == query).map(|(_, v)| v);
            let found = index
                .find(d, &encode_row(query).unwrap())
                .unwrap()
                .map(|i| {
                    decode_row::<(K, V)>(&index.row(d, i).unwrap())
                        .expect("a published row decodes")
                });
            match (&found, expected) {
                (Some((k, v)), Some(e)) => assert!(k == query && v == e, "{query:?}"),
                (None, None) => {}
                _ => panic!("{query:?}: found {found:?}, a scan finds {expected:?}"),
            }
        }
    }
    let absent: Vec<String> = ["b", "abc", "\0", "aa"].map(String::from).into();
    check::<String, Vec<u8>>(&index, d(0), &[], &absent);
    check(&index, d(1), &strings, &absent);
    let other = DefPath::from_full("library@1/parent/other").unwrap();
    check(&index, d(2), &paths, &[other]);
    check(&index, d(3), &numbers, &[1, 7918, u64::MAX]);
    check(&index, d(4), &lone, &[b.clone()]);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(index.row(d(6), i as u32).unwrap(), encode_row(row).unwrap());
    }
    assert_eq!(index.row(d(7), 0).unwrap(), encode_row(&big).unwrap());
    for (ordinal, spelling) in spellings.iter().enumerate() {
        assert_eq!(names.find_published(*spelling), Some(ordinal as u32));
        assert_eq!(&*names[ordinal], *spelling);
    }
    assert_eq!(names.find_published("ab"), None);
    for (i, row) in marked.iter().enumerate() {
        assert_eq!(&outward[i], row, "outward row {i}");
    }
    for &(key, value) in numbers.iter().step_by(7) {
        assert_eq!(outward_map.get(&key), Some(&value));
    }
    assert_eq!(outward_map.get(&1), None);
}

#[test]
fn a_wide_slot_preserves_a_row_ordinal_above_the_compact_range() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::image(dir.path()).unwrap();
    let namespace = ContentHash::of_bytes(b"wide-slot-law");
    let index = Arc::new(DiskIndex::new(dir.path()).unwrap());
    let reader = Reader::new(namespace, index.clone());
    let mut writer = Writer::new(reader);
    let high_row = u32::from(u16::MAX);
    let map = writer
        .map(&(0..=high_row).map(|key| (key, key * 3)).collect())
        .unwrap();
    let (sections, _) = writer.finish(&store).unwrap();
    let hash = store.put(&sections.encode().unwrap()).unwrap();
    index.open(hash, hash);
    assert_eq!(map.get(&0), Some(&0));
    assert_eq!(map.get(&high_row), Some(&(high_row * 3)));
    assert_eq!(map.get(&(high_row + 1)), None);
}

/// Law: lookups racing from several threads on a cold image answer what
/// the published rows say, the first decode of a row winning for all,
/// whether they ask the image's map or race one request's clone of it.
#[test]
fn concurrent_lookups_on_a_cold_image_answer_as_the_rows() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::image(dir.path()).unwrap();
    let namespace = ContentHash::of_bytes(b"concurrent-lookup-law");
    let index = Arc::new(DiskIndex::new(dir.path()).unwrap());
    let reader = Reader::new(namespace, index.clone());
    let numbers: Vec<(u64, u64)> = (0..3000).map(|i| (i * 7919, i * i)).collect();
    let names: Vec<String> = (0..500).map(|i| format!("name {i}")).collect();
    let mut writer = Writer::new(reader.clone());
    let map = writer
        .map(&numbers.iter().cloned().collect::<Map<_, _>>())
        .unwrap();
    let table = writer.table(&Table::from(names.clone())).unwrap();
    let (sections, _) = writer.finish(&store).unwrap();
    let hash = store.put(&sections.encode().unwrap()).unwrap();
    index.open(hash, hash);
    let expected: Vec<Option<u64>> = (0..3000 * 7919)
        .step_by(7919 / 3)
        .map(|k| numbers.iter().find(|(n, _)| *n == k).map(|(_, v)| *v))
        .collect();
    let request = map.clone();
    std::thread::scope(|scope| {
        for t in 0..8 {
            let map = if t % 2 == 0 { &request } else { &map };
            let (table, expected, names) = (&table, &expected, &names);
            scope.spawn(move || {
                let keys: Vec<u64> = (0..3000 * 7919).step_by(7919 / 3).collect();
                for n in 0..keys.len() {
                    let i = (n + t * 997) % keys.len();
                    assert_eq!(map.get(&keys[i]).copied(), expected[i], "key {}", keys[i]);
                    let row = (n * 7 + t) % names.len();
                    assert_eq!(table[row], names[row]);
                }
            });
        }
    });
    assert!(expected.iter().any(Option::is_some) && expected.iter().any(Option::is_none));
}
