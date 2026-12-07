use hirsel_core_ids::hex;
use ring::digest::{SHA256, digest};

pub fn fingerprint(key: &[u8]) -> String {
    hex::encode(digest(&SHA256, key).as_ref())
}
