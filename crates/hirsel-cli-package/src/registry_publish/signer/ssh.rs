//! The SSH wire pieces a signer needs: RFC 4251 strings, the Ed25519 and FIDO Ed25519
//! public key blobs (RFC 8709 §4, PROTOCOL.u2f), and SSHSIG (PROTOCOL.sshsig).

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};

/// The only namespace an intent signature is made under (registry.md §1).
pub(crate) const NAMESPACE: &str = "hirsel-intent";
pub(crate) const ED25519: &str = "ssh-ed25519";
pub(crate) const SK_ED25519: &str = "sk-ssh-ed25519@openssh.com";

pub(crate) fn put_string(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}

/// Reads RFC 4251 fields from a byte string, front to back.
pub(crate) struct Reader<'a>(pub(crate) &'a [u8]);

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Some(head)
    }

    pub(crate) fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    pub(crate) fn string(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    pub(crate) fn done(&self) -> bool {
        self.0.is_empty()
    }
}

/// `string "ssh-ed25519", string key`.
pub(crate) fn ed25519_blob(key: &[u8]) -> Vec<u8> {
    let mut blob = Vec::new();
    put_string(&mut blob, ED25519.as_bytes());
    put_string(&mut blob, key);
    blob
}

/// The subject a public key blob names: an Ed25519 or FIDO Ed25519 key, or `None` for any
/// other key type or a malformed blob.
pub(crate) fn blob_subject(blob: &[u8]) -> Option<Value> {
    let mut r = Reader(blob);
    let kind = r.string()?;
    let key = r.string().filter(|key| key.len() == 32)?;
    let subject = if kind == ED25519.as_bytes() {
        json!(["ed25519", BASE64.encode(key)])
    } else if kind == SK_ED25519.as_bytes() {
        let application = std::str::from_utf8(r.string()?).ok()?;
        if application.is_empty() {
            return None;
        }
        json!(["sk-ed25519", BASE64.encode(key), application])
    } else {
        return None;
    };
    r.done().then_some(subject)
}

/// The bytes an SSH signature signs: `SSHSIG`, the namespace, an empty reserved field, the
/// hash name and SHA-512 of `msg`, which is what `ssh-keygen -Y sign` writes by default.
pub(crate) fn signed_data(namespace: &str, msg: &[u8]) -> Vec<u8> {
    let mut data = b"SSHSIG".to_vec();
    put_string(&mut data, namespace.as_bytes());
    put_string(&mut data, b"");
    put_string(&mut data, b"sha512");
    put_string(&mut data, &Sha512::digest(msg));
    data
}

/// The binary SSHSIG blob over `signed_data(namespace, ..)` with `signature`, an SSH
/// signature blob made by the key `public`.
pub(crate) fn sshsig(public: &[u8], namespace: &str, signature: &[u8]) -> Vec<u8> {
    let mut blob = b"SSHSIG".to_vec();
    blob.extend(1u32.to_be_bytes());
    put_string(&mut blob, public);
    put_string(&mut blob, namespace.as_bytes());
    put_string(&mut blob, b"");
    put_string(&mut blob, b"sha512");
    put_string(&mut blob, signature);
    blob
}

/// `string "ssh-ed25519", string signature`.
pub(crate) fn ed25519_signature(sig: &[u8]) -> Vec<u8> {
    let mut blob = Vec::new();
    put_string(&mut blob, ED25519.as_bytes());
    put_string(&mut blob, sig);
    blob
}

/// A subject's fingerprint with its kind (registry.md §1): `SHA256:` and the unpadded
/// base64 SHA-256 of the OpenSSH public key blob, of the ML-DSA-65 key bytes, or of an
/// `oidc` subject's canonical wire bytes.
pub(crate) fn fingerprint(subject: &Value) -> String {
    let key = |at: usize| {
        subject[at]
            .as_str()
            .and_then(hirsel_pkg_registry::registry_verify::decode_base64)
            .unwrap_or_default()
    };
    let (kind, bytes) = match subject[0].as_str() {
        Some("ml-dsa-65") => ("MLDSA65", key(1)),
        Some("ed25519") => ("ED25519", ed25519_blob(&key(1))),
        Some("sk-ed25519") => {
            let mut blob = Vec::new();
            put_string(&mut blob, SK_ED25519.as_bytes());
            put_string(&mut blob, &key(1));
            put_string(&mut blob, subject[2].as_str().unwrap_or("").as_bytes());
            ("SK-ED25519", blob)
        }
        _ => ("OIDC", serde_json::to_vec(subject).unwrap_or_default()),
    };
    format!("{kind} {}", sha256_fingerprint(&bytes))
}

/// `SHA256:` and the unpadded base64 SHA-256 of `bytes`, as `ssh-keygen -l` prints it.
pub(crate) fn sha256_fingerprint(bytes: &[u8]) -> String {
    let encoded = BASE64.encode(Sha256::digest(bytes));
    format!("SHA256:{}", encoded.trim_end_matches('='))
}
