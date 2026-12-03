use hirsel_rt_host::sha512::hirsel_core_sha512_blocks;

const SHA512_IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

const SHA384_IV: [u64; 8] = [
    0xcbbb9d5dc1059ed8,
    0x629a292a367cd507,
    0x9159015a3070dd17,
    0x152fecd8f70e5939,
    0x67332667ffc00b31,
    0x8eb44a8768581511,
    0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];

fn digest_hex(iv: [u64; 8], msg: &[u8], out_words: usize) -> String {
    let mut padded = msg.to_vec();
    padded.push(0x80);
    while padded.len() % 128 != 112 {
        padded.push(0);
    }
    padded.extend_from_slice(&((msg.len() as u128) * 8).to_be_bytes());
    let mut state = iv;
    let blocks = (padded.len() / 128) as u64;
    // SAFETY: `state` holds 8 writable u64 words and `padded` holds `blocks * 128` disjoint bytes.
    unsafe { hirsel_core_sha512_blocks(state.as_mut_ptr(), padded.as_ptr(), blocks) };
    state[..out_words]
        .iter()
        .map(|word| format!("{word:016x}"))
        .collect()
}

fn assert_independent_vectors() {
    assert_eq!(
        digest_hex(SHA512_IV, b"", 8),
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
    );
    assert_eq!(
        digest_hex(SHA512_IV, b"abc", 8),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(
        digest_hex(
            SHA512_IV,
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
            8,
        ),
        "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909"
    );
    assert_eq!(
        digest_hex(SHA384_IV, b"abc", 6),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
    );

    let mut state = [
        0x0123456789abcdef,
        0xfedcba9876543210,
        0x1111222233334444,
        0x5555666677778888,
        0x9999aaaabbbbcccc,
        0xddddeeeeffff0000,
        0xdeadbeefcafebabe,
        0x0badf00d1337c0de,
    ];
    let mut blocks = [0u8; 256];
    for i in 0..128 {
        blocks[i] = ((i * 37 + 11) % 256) as u8;
        blocks[128 + i] = ((i * 73 + 29) % 256) as u8;
    }
    // SAFETY: `state` holds 8 writable u64 words and `blocks` holds 2 * 128 disjoint bytes.
    unsafe { hirsel_core_sha512_blocks(state.as_mut_ptr(), blocks.as_ptr(), 2) };
    assert_eq!(
        state,
        [
            0x911605caf2900ee8,
            0xb98981b3000983af,
            0x3c92ddcfdf7a1bfc,
            0xc5d1a43a2c9fbf77,
            0x5ab64108117057e8,
            0x4135246b96dd1276,
            0x432b8212311d16af,
            0x0fe253b167666955,
        ]
    );
}

#[test]
fn zero_blocks_fast_return_reads_nothing() {
    let initial = [1, 2, 3, 4, 5, 6, 7, 8];
    let mut state = initial;
    // SAFETY: zero blocks reads neither `state` nor `data`.
    unsafe { hirsel_core_sha512_blocks(state.as_mut_ptr(), std::ptr::null(), 0) };
    assert_eq!(state, initial);
}

#[test]
fn runtime_sha512_matches_independent_vectors_and_arbitrary_state() {
    assert_independent_vectors();
}

#[test]
fn forced_portable_env_matches_independent_vectors() {
    const CHILD: &str = "HIRSEL_TEST_SHA512_PORTABLE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        assert_independent_vectors();
        return;
    }
    let output = hirsel_test_platform::process::command()
        .args([
            "--exact",
            "host::sha512::tests::forced_portable_env_matches_independent_vectors",
        ])
        .env(CHILD, "1")
        .env("HIRSEL_SHA512", "portable")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "portable child failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
