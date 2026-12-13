#![expect(
    clippy::unwrap_used,
    reason = "unit-check rig: a failed step fails the check"
)]
use super::*;
use rustls::{
    pki_types::PrivateKeyDer,
    server::{ClientHello, ResolvesServerCert},
};
use std::collections::{HashMap, HashSet};
use zeroize::Zeroizing;

fn secret_bytes(tag: u8) -> Arc<SecretBytes> {
    Arc::new(SecretBytes::new(Zeroizing::new(vec![tag; 16])))
}

fn blob_hash(id: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..8].copy_from_slice(&id.to_le_bytes());
    out
}

#[derive(Debug)]
struct StaticResolver(Arc<CertifiedKey>);

impl ResolvesServerCert for StaticResolver {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

fn dummy_certified_key(tag: u8) -> (Arc<CertifiedKey>, [u8; 32], Vec<CertificateDer<'static>>) {
    let rng = ring::rand::SystemRandom::new();
    let pkcs8 = ring::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let key_der = PrivateKeyDer::try_from(pkcs8.as_ref().to_vec()).unwrap();
    let signing_key = rustls::crypto::aws_lc_rs::sign::any_supported_type(&key_der).unwrap();
    let cert = CertificateDer::from(vec![0x30, 0x82, 0x01, tag]);
    let chain = vec![cert];
    let leaf_sha256 = blob_hash(u64::from(tag));
    let certified = Arc::new(CertifiedKey::new(chain.clone(), signing_key));
    (certified, leaf_sha256, chain)
}

fn dummy_server_config(certified: Arc<CertifiedKey>, alpn: Vec<Vec<u8>>) -> Arc<ServerConfig> {
    let mut config = ServerConfig::builder_with_provider(TlsProfile::PublicWeb1.provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(StaticResolver(certified)));
    config.alpn_protocols = alpn;
    Arc::new(config)
}

fn assert_lru_structure(lru: &UnwrapLru) {
    assert!(
        lru.len() <= lru.cap,
        "len {} exceeded cap {}",
        lru.len(),
        lru.cap
    );
    assert_eq!(lru.len(), lru.by_key.len());

    let mut forward = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = lru.head;
    let mut expected_prev = None;
    while let Some(idx) = cur {
        assert!(seen.insert(idx), "cycle in forward list at {idx}");
        let node = lru.nodes[idx].as_ref().unwrap();
        assert_eq!(node.prev, expected_prev, "broken prev link at {idx}");
        assert_eq!(
            lru.by_key.get(&node.key),
            Some(&idx),
            "by_key mismatch at {idx}"
        );
        forward.push(idx);
        expected_prev = Some(idx);
        cur = node.next;
    }
    assert_eq!(expected_prev, lru.tail, "tail does not match forward end");
    assert_eq!(forward.len(), lru.len(), "forward walk len != by_key.len");

    let mut backward = Vec::new();
    let mut cur = lru.tail;
    let mut expected_next = None;
    while let Some(idx) = cur {
        let node = lru.nodes[idx].as_ref().unwrap();
        assert_eq!(node.next, expected_next, "broken next link at {idx}");
        backward.push(idx);
        expected_next = Some(idx);
        cur = node.prev;
    }
    assert_eq!(expected_next, lru.head, "head does not match backward end");
    backward.reverse();
    assert_eq!(forward, backward, "forward and backward walks differ");

    let mut free_seen = HashSet::new();
    for &idx in &lru.free {
        assert!(free_seen.insert(idx), "duplicate free index {idx}");
        assert!(!seen.contains(&idx), "index {idx} both live and free");
        assert!(lru.nodes[idx].is_none(), "free slot {idx} is occupied");
    }
    assert_eq!(
        lru.free.len() + lru.len(),
        lru.nodes.len(),
        "free + live != nodes.len"
    );

    let mut expected_counts: HashMap<u64, usize> = HashMap::new();
    for &idx in &forward {
        let id = lru.nodes[idx].as_ref().unwrap().identity_id;
        *expected_counts.entry(id).or_insert(0) += 1;
    }
    assert_eq!(lru.identity_counts, expected_counts);
    assert!(lru.identity_counts.values().all(|&count| count > 0));
}

pub fn check_unwrap_lru_cap_zero() {
    let mut lru = UnwrapLru::new(0);
    let b1 = secret_bytes(1);
    let ((out_b, out_id), evicted) = lru.insert(1, blob_hash(1), "tls_serve".into(), b1.clone(), 7);
    assert!(Arc::ptr_eq(&out_b, &b1));
    assert_eq!(out_id, 7);
    assert!(evicted.is_empty());
    assert_eq!(lru.len(), 0);
    assert!(!lru.has_identity(7));
    assert!(lru.get(1, blob_hash(1), "tls_serve").is_none());
    assert!(lru.evict_kek(1).is_empty());
    assert_lru_structure(&lru);
}

pub fn check_unwrap_lru_shared_identity_refcount() {
    let mut lru = UnwrapLru::new(2);
    let _ = lru.insert(1, blob_hash(1), "tls_serve".into(), secret_bytes(1), 42);
    let _ = lru.insert(2, blob_hash(1), "tls_serve".into(), secret_bytes(2), 42);
    assert_eq!(lru.len(), 2);
    assert!(lru.has_identity(42));
    assert_lru_structure(&lru);

    let (_, evicted) = lru.insert(3, blob_hash(3), "tls_serve".into(), secret_bytes(3), 99);
    assert_eq!(evicted.len(), 1);
    assert_eq!(evicted[0].identity_id, 42);
    assert!(lru.has_identity(42));
    assert!(lru.has_identity(99));
    assert_lru_structure(&lru);

    let remaining_kek = if lru.get(1, blob_hash(1), "tls_serve").is_some() {
        1
    } else {
        2
    };
    let evicted = lru.evict_kek(remaining_kek);
    assert_eq!(evicted.len(), 1);
    assert!(!lru.has_identity(42));
    assert!(lru.has_identity(99));
    assert_lru_structure(&lru);

    let cache = Cache::for_test(hirsel_rt_reactor::TlsSettings::DEFAULT);
    let _ = cache.insert_unwrap(1, blob_hash(1), "tls_serve".into(), secret_bytes(1), 42);
    let _ = cache.insert_unwrap(2, blob_hash(1), "tls_serve".into(), secret_bytes(2), 42);
    let (certified, leaf_sha256, chain) = dummy_certified_key(42);
    let _ = cache.intern_server_cert(42, leaf_sha256, certified);
    assert_eq!(cache.server_stats().cached_identities, 1);

    cache.on_secret_released(1, 999, false);
    assert_eq!(cache.server_stats().cached_identities, 1);
    assert!(
        cache
            .lookup_server_identity(TlsProfile::PublicWeb1, 42, leaf_sha256, &chain, &[], false)
            .is_some()
    );

    cache.on_secret_released(2, 999, false);
    assert_eq!(cache.server_stats().cached_identities, 0);
    assert!(
        cache
            .lookup_server_identity(TlsProfile::PublicWeb1, 42, leaf_sha256, &chain, &[], false)
            .is_none()
    );
}

pub fn check_server_alpn_config_cap() {
    let cache = Cache::for_test(hirsel_rt_reactor::TlsSettings::DEFAULT);
    let (certified, leaf_sha256, chain) = dummy_certified_key(7);
    let interned = cache.intern_server_cert(100, leaf_sha256, certified);

    for i in 0..MAX_SERVER_ALPN_CONFIGS - 1 {
        let alpn = vec![format!("proto-{i}").into_bytes()];
        let cfg = dummy_server_config(interned.clone(), alpn.clone());
        cache.remember_server_config(
            TlsProfile::PublicWeb1,
            100,
            leaf_sha256,
            &interned,
            alpn,
            cfg,
        );
    }

    let dup_alpn = vec![b"proto-0".to_vec()];
    let dup_cfg = dummy_server_config(interned.clone(), dup_alpn.clone());
    cache.remember_server_config(
        TlsProfile::PublicWeb1,
        100,
        leaf_sha256,
        &interned,
        dup_alpn,
        dup_cfg,
    );

    let alpn_16 = vec![format!("proto-{}", MAX_SERVER_ALPN_CONFIGS - 1).into_bytes()];
    let cfg_16 = dummy_server_config(interned.clone(), alpn_16.clone());
    cache.remember_server_config(
        TlsProfile::PublicWeb1,
        100,
        leaf_sha256,
        &interned,
        alpn_16.clone(),
        cfg_16,
    );
    let (_, hit_16) = cache
        .lookup_server_identity(
            TlsProfile::PublicWeb1,
            100,
            leaf_sha256,
            &chain,
            &alpn_16,
            true,
        )
        .unwrap();
    assert!(hit_16.is_some(), "16th ALPN config must be cached");

    let alpn_17 = vec![format!("proto-{MAX_SERVER_ALPN_CONFIGS}").into_bytes()];
    let cfg_17 = dummy_server_config(interned.clone(), alpn_17.clone());
    cache.remember_server_config(
        TlsProfile::PublicWeb1,
        100,
        leaf_sha256,
        &interned,
        alpn_17.clone(),
        cfg_17,
    );
    let (_, hit_17) = cache
        .lookup_server_identity(
            TlsProfile::PublicWeb1,
            100,
            leaf_sha256,
            &chain,
            &alpn_17,
            true,
        )
        .unwrap();
    assert!(hit_17.is_none(), "17th ALPN config must exceed cap");

    for i in 0..MAX_SERVER_ALPN_CONFIGS {
        let alpn = vec![format!("proto-{i}").into_bytes()];
        let (_, hit) = cache
            .lookup_server_identity(
                TlsProfile::PublicWeb1,
                100,
                leaf_sha256,
                &chain,
                &alpn,
                true,
            )
            .unwrap();
        assert!(hit.is_some(), "cached ALPN config {i} must remain present");
    }
}

pub fn check_budget_boundaries() {
    let mut b = Budget {
        limit: 100,
        used: 0,
        refused: 0,
    };
    assert!(b.insert(99));
    assert_eq!(b.used, 99);
    assert_eq!(b.refused, 0);
    assert!(b.insert(1));
    assert_eq!(b.used, 100);
    assert_eq!(b.refused, 0);
    assert!(!b.insert(1));
    assert_eq!(b.used, 100);
    assert_eq!(b.refused, 1);
    assert!(b.insert(0));
    assert_eq!(b.used, 100);
    let mut over = Budget {
        limit: 10,
        used: 20,
        refused: 0,
    };
    assert!(!over.insert(1));
    assert_eq!(over.refused, 1);
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound
    }
}

pub fn check_unwrap_lru_borrowed_lookup_key() {
    use std::collections::hash_map::DefaultHasher;

    let hash_value = |value: &dyn UnwrapKeyLike| {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    };

    let blob = blob_hash(42);
    let owned = UnwrapKey {
        kek_designation: 7,
        blob_sha256: blob,
        uses: "tls_serve,sign".into(),
    };
    let borrowed = UnwrapKeyRef {
        kek_designation: 7,
        blob_sha256: &blob,
        uses: "tls_serve,sign",
    };
    let owned_dyn: &dyn UnwrapKeyLike = owned.borrow();
    let borrowed_dyn: &dyn UnwrapKeyLike = &borrowed;
    assert!(owned_dyn == borrowed_dyn);
    assert_eq!(hash_value(owned_dyn), hash_value(borrowed_dyn));

    let mut owned_hasher = DefaultHasher::new();
    owned.hash(&mut owned_hasher);
    assert_eq!(owned_hasher.finish(), hash_value(borrowed_dyn));

    let mut lru = UnwrapLru::new(4);
    let b1 = secret_bytes(11);
    let b2 = secret_bytes(22);
    let _ = lru.insert(7, blob, "tls_serve".into(), b1.clone(), 101);
    let _ = lru.insert(7, blob, "sign".into(), b2.clone(), 102);

    let (hit1, id1) = lru.get(7, blob, "tls_serve").unwrap();
    assert!(Arc::ptr_eq(&hit1, &b1));
    assert_eq!(id1, 101);
    let (hit2, id2) = lru.get(7, blob, "sign").unwrap();
    assert!(Arc::ptr_eq(&hit2, &b2));
    assert_eq!(id2, 102);

    assert!(lru.get(8, blob, "tls_serve").is_none());
    assert!(lru.get(7, blob_hash(43), "tls_serve").is_none());
    assert!(lru.get(7, blob, "tls_serve,sign").is_none());
    assert_lru_structure(&lru);
}

pub fn check_unwrap_lru_differential_oracle() {
    const USES: [&str; 2] = ["tls_serve", "sign"];
    const MAX_IDS: u64 = 5;

    for cap in [0usize, 1, 2, 3, 4, 8] {
        for seed in 0u64..120 {
            let mut rng = SplitMix64(0x9500_cafe_0000_0000 ^ ((cap as u64) << 16) ^ seed);
            let mut lru = UnwrapLru::new(cap);
            let mut live: HashMap<UnwrapKey, (u8, u64)> = HashMap::new();

            for _ in 0..80 {
                let op = rng.below(10);
                let kek = rng.below(3);
                let blob = rng.below(6);
                let uses = USES[rng.below(2) as usize];
                let key = UnwrapKey {
                    kek_designation: kek,
                    blob_sha256: blob_hash(blob),
                    uses: uses.into(),
                };

                if op < 5 {
                    let tag = (rng.below(250) + 1) as u8;
                    let id = rng.below(MAX_IDS);
                    let bytes = secret_bytes(tag);
                    let ((ret_bytes, ret_id), evicted) =
                        lru.insert(kek, blob_hash(blob), uses.into(), bytes, id);

                    if cap == 0 {
                        assert!(evicted.is_empty());
                        assert_eq!(ret_bytes.as_slice()[0], tag);
                        assert_eq!(ret_id, id);
                    } else if let Some(&(exp_tag, exp_id)) = live.get(&key) {
                        assert!(evicted.is_empty());
                        assert_eq!(ret_bytes.as_slice()[0], exp_tag);
                        assert_eq!(ret_id, exp_id);
                    } else {
                        if live.len() == cap {
                            assert_eq!(evicted.len(), 1);
                            let ev = &evicted[0];
                            assert_ne!(ev.key, key);
                            let (exp_tag, exp_id) = live.remove(&ev.key).unwrap();
                            assert_eq!(ev.bytes.as_slice()[0], exp_tag);
                            assert_eq!(ev.identity_id, exp_id);
                        } else {
                            assert!(evicted.is_empty());
                        }
                        assert_eq!(ret_bytes.as_slice()[0], tag);
                        assert_eq!(ret_id, id);
                        live.insert(key, (tag, id));
                    }
                } else if op < 8 {
                    let got = lru.get(kek, blob_hash(blob), uses);
                    match live.get(&key) {
                        Some(&(exp_tag, exp_id)) => {
                            let (got_bytes, got_id) = got.unwrap();
                            assert_eq!(got_bytes.as_slice()[0], exp_tag);
                            assert_eq!(got_id, exp_id);
                        }
                        None => assert!(got.is_none()),
                    }
                } else {
                    let evicted = lru.evict_kek(kek);
                    let mut expected: HashMap<UnwrapKey, (u8, u64)> = HashMap::new();
                    live.retain(|k, v| {
                        if k.kek_designation == kek {
                            expected.insert(k.clone(), *v);
                            false
                        } else {
                            true
                        }
                    });
                    assert_eq!(evicted.len(), expected.len());
                    for ev in evicted {
                        let (exp_tag, exp_id) = expected.remove(&ev.key).unwrap();
                        assert_eq!(ev.bytes.as_slice()[0], exp_tag);
                        assert_eq!(ev.identity_id, exp_id);
                    }
                    assert!(expected.is_empty());
                }

                assert_eq!(lru.len(), live.len());
                assert!(lru.len() <= cap);
                for id in 0..MAX_IDS {
                    let exp_has = live.values().any(|&(_, live_id)| live_id == id);
                    assert_eq!(lru.has_identity(id), exp_has);
                }
                assert_lru_structure(&lru);
            }
        }
    }
}
