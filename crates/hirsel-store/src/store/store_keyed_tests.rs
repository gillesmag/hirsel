use super::*;

/// A value whose encoding fails part way puts nothing, so the previous
/// record stays readable; an encoded value matches the canonical vector
/// encoding; and a reader of another origin takes none of it.
#[test]
fn encoded_keyed_records_match_and_failed_writes_keep_the_previous_record() {
    use hirsel_core_ids::ContentHash;
    use serde::ser::{SerializeSeq, Serializer};

    struct Interrupted;
    impl serde::Serialize for Interrupted {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut seq = serializer.serialize_seq(Some(2))?;
            seq.serialize_element(&"partial".repeat(20_000))?;
            Err(serde::ser::Error::custom("interrupted record"))
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let origin = ContentHash([23; 32]);
    let store = Store::cas(dir.path()).unwrap().origin(origin);
    let key = ContentHash([41; 32]);
    let value = (vec!["small".to_owned(), "large".repeat(100_000)], 7u64);
    let mut payload = Vec::new();
    encoding::write_fixed_vec(&mut payload, &value).unwrap();
    store.put_keyed_value(key, &value).unwrap();
    assert_eq!(store.get(key).unwrap().unwrap(), payload);
    assert!(store.put_keyed_value(key, &Interrupted).is_err());
    store.commit().unwrap();
    assert_eq!(store.get(key).unwrap().unwrap(), payload);
    assert!(
        store
            .clone()
            .origin(ContentHash([1; 32]))
            .get(key)
            .unwrap()
            .is_none()
    );
}
