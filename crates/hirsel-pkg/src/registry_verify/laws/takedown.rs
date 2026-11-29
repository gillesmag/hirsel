use base64::{Engine as _, engine::general_purpose::STANDARD};
use hirsel_core_ids::hex::encode as hex;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};
pub(crate) fn signed_takedown(
    authority: &str,
    scope: &str,
    root: [u8; 32],
    previous: serde_json::Value,
    message: &str,
    seed: u8,
) -> (serde_json::Value, Vec<u8>) {
    let key = Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
    let intent = serde_json::to_vec(&json!([
        "hirsel-intent-v1",
        format!("https://{authority}"),
        "takedown",
        scope,
        "0",
        hex(&root),
        [previous, ["legal", message]]
    ]))
    .unwrap();
    let auth = json!([
        ["ed25519", STANDARD.encode(key.public_key().as_ref())],
        hex(&Sha256::digest(&intent)),
        null,
        STANDARD.encode(key.sign(&intent).as_ref())
    ]);
    (
        json!([
            "takedown",
            hex(&root),
            previous,
            "legal",
            message,
            "30",
            auth
        ]),
        intent,
    )
}
