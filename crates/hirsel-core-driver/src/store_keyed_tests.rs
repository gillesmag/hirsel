use super::*;

#[test]
fn encoded_keyed_frames_match_and_failed_writes_keep_the_previous_record() {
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
    let payload = crate::encode(&value).unwrap();
    store.put_keyed(key, &payload).unwrap();
    let frame = std::fs::read(store.path(key)).unwrap();
    store.put_keyed_value(key, &value).unwrap();
    assert_eq!(std::fs::read(store.path(key)).unwrap(), frame);
    assert!(store.put_keyed_value(key, &Interrupted).is_err());
    assert_eq!(store.get(key).unwrap().unwrap(), payload);
    assert!(
        store
            .clone()
            .origin(ContentHash([1; 32]))
            .get(key)
            .unwrap()
            .is_none()
    );
    let mut damaged = frame;
    damaged[super::HEADER + 1] ^= 1;
    std::fs::write(store.path(key), damaged).unwrap();
    assert!(store.get(key).unwrap().is_none());
}
