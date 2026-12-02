use super::*;
use hirsel_rt_host::{
    host_file,
    os_tls::{Cache, UNWRAP_CACHE_CAP},
    secret::key::{hirsel_core_secret_unwrap, hirsel_core_secret_wrap},
};
use hirsel_rt_kernel::{
    context,
    provider::{Buffer, IoError},
};
use std::sync::Arc;

fn input(bytes: &[u8]) -> Buffer {
    Buffer {
        data: bytes.as_ptr().cast_mut(),
        len: bytes.len(),
        capacity: 0,
    }
}

struct Env {
    files: Box<host_file::Files>,
    context: Box<hirsel_rt_kernel::Context>,
}

impl Env {
    fn new() -> Self {
        let mut files = Box::new(host_file::Files::default());
        let mut context = Box::new(context::new(u64::MAX));
        context.host_files = files.handle().into();
        Self { files, context }
    }

    fn stats(&self) -> hirsel_rt_host::os_tls::ServerStats {
        Cache::run(self.files.registry.run_grants()).server_stats()
    }

    fn seal(&mut self, bytes: &[u8], policy: &[u8]) -> u64 {
        let out = unsafe {
            hirsel_core_secret_seal(&raw mut *self.context, &input(bytes), &input(policy), 1)
        };
        assert_eq!(out.error, IoError::OK);
        out.value
    }

    fn wrap(&mut self, kek: u64, secret: u64) -> Vec<u8> {
        let mut blob = vec![0u8; 512];
        let mut buf = Buffer {
            data: blob.as_mut_ptr(),
            len: 0,
            capacity: blob.len(),
        };
        let out = unsafe {
            hirsel_core_secret_wrap(&raw mut *self.context, kek, secret, &raw mut buf, 2)
        };
        assert_eq!(out.error, IoError::OK);
        blob.truncate(buf.len);
        blob
    }

    fn unwrap(
        &mut self,
        kek: u64,
        blob: &[u8],
        uses: &[u8],
    ) -> hirsel_rt_kernel::provider::Outcome {
        unsafe {
            hirsel_core_secret_unwrap(&raw mut *self.context, kek, &input(blob), &input(uses), 3)
        }
    }

    fn drop_secret(&mut self, handle: u64) {
        unsafe { hirsel_core_secret_drop(&raw mut *self.context, handle) }
    }
}

/// Law: a tampered blob is still refused after a cached hit on the original.
/// Bug caught: the unwrap cache bypasses AEAD authentication.
#[test]
fn unwrap_cache_tampered_blob_refused_after_hit() {
    let mut env = Env::new();
    let kek = env.seal(&[0x42u8; 32], b"wrap");
    let raw = env.seal(b"server-key-material", b"tls_serve");
    let blob = env.wrap(kek, raw);
    env.drop_secret(raw);

    let first = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(first.error, IoError::OK);
    let second = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(second.error, IoError::OK);
    let s = env.stats();
    assert_eq!(s.kek_unwraps, 1);
    assert_eq!(s.unwrap_cache_hits, 1);

    // Flip a byte in the ciphertext/tag and in the salt: both must miss and refuse as Tampered (tag 3).
    for index in [blob.len() - 1, 2] {
        let mut tampered = blob.clone();
        tampered[index] ^= 0x01;
        let out = env.unwrap(kek, &tampered, b"tls_serve");
        assert_eq!(
            out.error.tag, 3,
            "tampered byte at {index} must fail Tampered"
        );
    }
    assert_eq!(env.stats().unwrap_cache_hits, 1);
    assert_eq!(env.stats().unwrap_cache_entries, 1);

    env.drop_secret(first.value);
    env.drop_secret(second.value);
    env.drop_secret(kek);
    assert_eq!(env.stats().unwrap_cache_entries, 0);
}

/// Law: a different `uses` string misses and is refused if outside the blob's bound.
/// Bug caught: a TLS key leaks into another Secret use via the unwrap cache.
#[test]
fn unwrap_cache_different_uses_refused() {
    let mut env = Env::new();
    let kek = env.seal(&[0x24u8; 32], b"wrap");
    let raw = env.seal(b"tls-serve-only-key", b"tls_serve");
    let blob = env.wrap(kek, raw);
    env.drop_secret(raw);

    let first = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(first.error, IoError::OK);
    let second = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(second.error, IoError::OK);
    assert_eq!(env.stats().unwrap_cache_hits, 1);

    for forbidden in [b"sign(p256)".as_slice(), b"mac", b"wrap"] {
        let out = env.unwrap(kek, &blob, forbidden);
        assert_eq!(
            out.error.tag,
            1,
            "use {:?} outside blob bound must fail Denied",
            std::str::from_utf8(forbidden)
        );
    }
    assert_eq!(env.stats().unwrap_cache_hits, 1);
    assert_eq!(env.stats().unwrap_cache_entries, 1);

    env.drop_secret(first.value);
    env.drop_secret(second.value);
    env.drop_secret(kek);
}

/// Law: two cached unwraps return independent Secret holders whose drops neither
/// double-release nor invalidate the other holder or the cache entry.
/// Bug caught: shared slot or double release across concurrent accepts.
#[test]
fn unwrap_cache_two_accepts_dropped_independently() {
    let mut env = Env::new();
    let kek = env.seal(&[0x11u8; 32], b"wrap");
    let raw = env.seal(b"accept-key-material", b"tls_serve");
    let blob = env.wrap(kek, raw);
    env.drop_secret(raw);

    let h1 = env.unwrap(kek, &blob, b"tls_serve");
    let h2 = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(h1.error, IoError::OK);
    assert_eq!(h2.error, IoError::OK);
    assert_ne!(h1.value, h2.value);
    assert_eq!(env.stats().kek_unwraps, 1);
    assert_eq!(env.stats().unwrap_cache_hits, 1);

    // Dropping the first accept's Secret keeps both h2 and the cache entry intact.
    env.drop_secret(h1.value);
    assert_eq!(env.stats().unwrap_cache_entries, 1);

    // h2 is still a live holder (share + drop both holders cleanly) and a 3rd unwrap still hits.
    let h2_alias = unsafe { hirsel_core_secret_share(&raw mut *env.context, h2.value) };
    assert_eq!(h2_alias, h2.value);
    env.drop_secret(h2_alias);
    env.drop_secret(h2.value);

    let h3 = env.unwrap(kek, &blob, b"tls_serve");
    assert_eq!(h3.error, IoError::OK);
    assert_eq!(env.stats().kek_unwraps, 1);
    assert_eq!(env.stats().unwrap_cache_hits, 2);

    env.drop_secret(h3.value);
    env.drop_secret(kek);
    assert_eq!(env.stats().unwrap_cache_entries, 0);
}

/// Law: dropping or rotating a KEK immediately invalidates its unwrap cache entries,
/// even if a new KEK reuses the freed Secrets slot with identical key bytes.
#[test]
fn unwrap_cache_kek_drop_invalidates() {
    let mut env = Env::new();
    let kek1 = env.seal(&[0x77u8; 32], b"wrap");
    let raw = env.seal(b"rotated-key", b"tls_serve");
    let blob = env.wrap(kek1, raw);
    env.drop_secret(raw);

    let h1 = env.unwrap(kek1, &blob, b"tls_serve");
    assert_eq!(h1.error, IoError::OK);
    env.drop_secret(h1.value);
    assert_eq!(env.stats().kek_unwraps, 1);
    assert_eq!(env.stats().unwrap_cache_entries, 1);

    env.drop_secret(kek1);
    assert_eq!(env.stats().unwrap_cache_entries, 0);

    // Re-seal the same KEK bytes into the recycled slot: fresh designation must miss.
    let kek2 = env.seal(&[0x77u8; 32], b"wrap");
    let h2 = env.unwrap(kek2, &blob, b"tls_serve");
    assert_eq!(h2.error, IoError::OK);
    assert_eq!(env.stats().kek_unwraps, 2);
    assert_eq!(env.stats().unwrap_cache_hits, 0);

    env.drop_secret(h2.value);
    env.drop_secret(kek2);
}

/// Law: the unwrap cache enforces its fixed LRU cap (`UNWRAP_CACHE_CAP`), evicts
/// the least-recently-used entry, and drops its `SecretBytes` (which zeroizes on drop).
#[test]
fn unwrap_cache_bounded_lru_evicts_and_zeroizes() {
    let mut env = Env::new();
    let kek = env.seal(&[0x99u8; 32], b"wrap");

    let mut blob0 = Vec::new();
    let mut blob1 = Vec::new();
    let mut weak0 = None;

    for i in 0..UNWRAP_CACHE_CAP {
        let mut payload = [0u8; 16];
        payload[..8].copy_from_slice(&(i as u64).to_le_bytes());
        let raw = env.seal(&payload, b"tls_serve");
        let blob = env.wrap(kek, raw);
        env.drop_secret(raw);
        let h = env.unwrap(kek, &blob, b"tls_serve");
        assert_eq!(h.error, IoError::OK);
        if i == 0 {
            let mut secrets = env.files.registry.run_grants().secrets().lock().unwrap();
            let arc = secrets
                .entry(h.value)
                .secret
                .bytes
                .as_ref()
                .unwrap()
                .clone();
            weak0 = Some(Arc::downgrade(&arc));
            drop(arc);
            blob0 = blob;
        } else if i == 1 {
            blob1 = blob;
        }
        env.drop_secret(h.value);
    }

    let weak0 = weak0.unwrap();
    let s_full = env.stats();
    assert_eq!(s_full.unwrap_cache_entries, UNWRAP_CACHE_CAP);
    assert_eq!(s_full.unwrap_cache_evictions, 0);
    assert!(
        weak0.upgrade().is_some(),
        "entry 0 must stay cached while within cap"
    );

    // Touch entry 1 so it becomes MRU while entry 0 stays LRU.
    let touch1 = env.unwrap(kek, &blob1, b"tls_serve");
    assert_eq!(touch1.error, IoError::OK);
    env.drop_secret(touch1.value);
    assert_eq!(env.stats().unwrap_cache_hits, 1);

    // Insert one entry past the cap: entry 0 (LRU) is evicted and its SecretBytes drops/zeroizes.
    let overflow_raw = env.seal(b"overflow-entry-secret", b"tls_serve");
    let overflow_blob = env.wrap(kek, overflow_raw);
    env.drop_secret(overflow_raw);
    let overflow = env.unwrap(kek, &overflow_blob, b"tls_serve");
    assert_eq!(overflow.error, IoError::OK);
    env.drop_secret(overflow.value);

    let s_evicted = env.stats();
    assert_eq!(s_evicted.unwrap_cache_entries, UNWRAP_CACHE_CAP);
    assert_eq!(s_evicted.unwrap_cache_evictions, 1);
    assert!(
        weak0.upgrade().is_none(),
        "evicted entry's SecretBytes must be dropped (zeroized)"
    );

    // Entry 1 (touched) is still a hit; entry 0 (evicted) is now a miss.
    let re1 = env.unwrap(kek, &blob1, b"tls_serve");
    assert_eq!(re1.error, IoError::OK);
    env.drop_secret(re1.value);
    assert_eq!(env.stats().kek_unwraps, s_evicted.kek_unwraps);
    assert_eq!(env.stats().unwrap_cache_hits, 2);

    let re0 = env.unwrap(kek, &blob0, b"tls_serve");
    assert_eq!(re0.error, IoError::OK);
    env.drop_secret(re0.value);
    assert_eq!(env.stats().kek_unwraps, s_evicted.kek_unwraps + 1);

    env.drop_secret(kek);
    assert_eq!(env.stats().unwrap_cache_entries, 0);
}
