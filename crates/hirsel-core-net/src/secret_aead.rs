//! The TLS-5 AEAD sink over ring.

use crate::{
    SecretPolicy, SecretUse,
    key_wrap::KeyFailure,
    packet_cipher::{PacketCipher, TAG_LEN},
    secret_kdf::Wiped,
};
use ring::aead;
use std::{mem::MaybeUninit, ops::Deref, sync::OnceLock};
use zeroize::Zeroizing;

#[cfg(test)]
thread_local! {
    static EXPANSIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AeadAlg {
    ChaCha20Poly1305,
    Aes128Gcm,
    Aes256Gcm,
}

impl AeadAlg {
    pub fn from_case(case: u64) -> Option<Self> {
        match case {
            0 => Some(Self::ChaCha20Poly1305),
            1 => Some(Self::Aes128Gcm),
            2 => Some(Self::Aes256Gcm),
            _ => None,
        }
    }

    pub fn case(self) -> u8 {
        self as u8
    }

    /// The spelling in a policy's `aead(<alg>)`, `open(<alg>)` and `nonce(<alg>)`.
    pub fn name(self) -> &'static str {
        match self {
            Self::ChaCha20Poly1305 => "chacha20-poly1305",
            Self::Aes128Gcm => "aes128-gcm",
            Self::Aes256Gcm => "aes256-gcm",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::ChaCha20Poly1305, Self::Aes128Gcm, Self::Aes256Gcm]
            .into_iter()
            .find(|alg| alg.name() == name)
    }

    pub(super) fn algorithm(self) -> &'static aead::Algorithm {
        match self {
            Self::ChaCha20Poly1305 => &aead::CHACHA20_POLY1305,
            Self::Aes128Gcm => &aead::AES_128_GCM,
            Self::Aes256Gcm => &aead::AES_256_GCM,
        }
    }

    pub(super) fn max_input(self) -> u64 {
        match self {
            Self::ChaCha20Poly1305 => (1 << 38) - 64,
            Self::Aes128Gcm | Self::Aes256Gcm => (1 << 36) - 32,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AeadMode {
    Seal,
    Open,
}

#[derive(Debug, Eq, PartialEq)]
pub enum AeadRefusal {
    Denied,
    Invalid,
    Capacity { requested: usize, available: usize },
}

/// The sink's nonce operand (TLS-5, sealed nonces): bytes the program holds, or a
/// sealed secret `S` whose bytes take `seq` XORed big-endian into bytes 4..11.
#[derive(Clone, Copy)]
pub enum AeadNonce<'a, S> {
    Public(&'a [u8]),
    Sealed(S, u64),
}

/// What preflight reads of a sealed nonce: its policy and whether it is opaque.
pub type NonceFacts<'a> = AeadNonce<'a, (&'a SecretPolicy, bool)>;

pub struct AeadInput<'a> {
    pub alg: AeadAlg,
    pub mode: AeadMode,
    /// A sealed nonce carries its secret's bytes, read only inside the provider.
    pub nonce: AeadNonce<'a, &'a [u8]>,
    pub aad: &'a [u8],
    pub bytes: &'a [u8],
}

/// Owned bytes shared by the designations of a Secret. Cache an expanded key
/// only when an authorized sink first uses that algorithm. The cache belongs
/// to the bytes, so narrowing and sharing a designation do not expand again.
/// The expanded key is zeroed with the bytes: ring wipes neither.
pub struct SecretBytes {
    bytes: Zeroizing<Vec<u8>>,
    aead: [OnceLock<Result<Box<Wiped<PacketCipher>>, KeyFailure>>; 3],
}

impl SecretBytes {
    pub fn new(bytes: Zeroizing<Vec<u8>>) -> Self {
        Self {
            bytes,
            aead: Default::default(),
        }
    }

    /// The bytes, for an import that takes custody of them (TLS-8, imports).
    pub fn into_bytes(self) -> Zeroizing<Vec<u8>> {
        self.bytes
    }

    fn key(&self, alg: AeadAlg) -> Result<&PacketCipher, KeyFailure> {
        self.aead[usize::from(alg.case())]
            .get_or_init(|| expand(alg, &self.bytes).map(|key| Box::new(Wiped::new(key))))
            .as_deref()
            .map(Wiped::get)
            .map_err(|&failure| failure)
    }
}

impl Deref for SecretBytes {
    type Target = Vec<u8>;

    fn deref(&self) -> &Self::Target {
        &self.bytes
    }
}

/// The size to reserve in the caller's spare capacity before issuing a sink.
/// `key_opaque` is whether the key is opaque. A sealed nonce's length is checked
/// at delivery, with the key's.
pub fn output_len(
    policy: SecretUse,
    key_opaque: bool,
    alg: AeadAlg,
    mode: AeadMode,
    nonce: NonceFacts<'_>,
    input_len: usize,
    spare: usize,
) -> Result<usize, AeadRefusal> {
    if !policy.permits(SecretUse::aead(alg, mode)) {
        return Err(AeadRefusal::Denied);
    }
    let public_len = match nonce {
        AeadNonce::Public(bytes) => bytes.len(),
        // Under a key the program knows, the output would give the nonce up.
        AeadNonce::Sealed((policy, opaque), _) => {
            if policy.nonce() != Some(alg) || (opaque && !key_opaque) {
                return Err(AeadRefusal::Denied);
            }
            aead::NONCE_LEN
        }
    };
    let (message_len, requested) = match mode {
        AeadMode::Seal => (input_len, input_len.saturating_add(TAG_LEN)),
        AeadMode::Open => {
            let len = input_len.saturating_sub(TAG_LEN);
            (len, len)
        }
    };
    if public_len != aead::NONCE_LEN || message_len as u64 > alg.max_input() {
        return Err(AeadRefusal::Invalid);
    }
    if requested > spare {
        return Err(AeadRefusal::Capacity {
            requested,
            available: spare,
        });
    }
    Ok(requested)
}

impl AeadInput<'_> {
    /// Run inside the provider. `out` is the spare selected by `output_len`.
    /// The caller publishes its bytes only on success.
    pub fn apply(&self, key: &SecretBytes, out: &mut [MaybeUninit<u8>]) -> Result<(), KeyFailure> {
        let key = key.key(self.alg)?;
        let nonce = Zeroizing::new(self.nonce()?);
        match self.mode {
            AeadMode::Seal => {
                key.seal_into(*nonce, self.aad, self.bytes, out)
                    .expect("AEAD message length checked before issue");
                Ok(())
            }
            AeadMode::Open => key
                .open_into(*nonce, self.aad, self.bytes, out)
                .map_err(|_| KeyFailure::Tampered),
        }
    }

    fn nonce(&self) -> Result<[u8; aead::NONCE_LEN], KeyFailure> {
        let (bytes, seq) = match self.nonce {
            AeadNonce::Public(bytes) => (bytes, 0),
            AeadNonce::Sealed(bytes, seq) => (bytes, seq),
        };
        let mut nonce: [u8; aead::NONCE_LEN] = bytes.try_into().map_err(|_| KeyFailure::Invalid)?;
        for (byte, s) in nonce[4..].iter_mut().zip(seq.to_be_bytes()) {
            *byte ^= s;
        }
        Ok(nonce)
    }
}

fn expand(alg: AeadAlg, key: &[u8]) -> Result<PacketCipher, KeyFailure> {
    #[cfg(test)]
    EXPANSIONS.update(|n| n + 1);

    PacketCipher::new(alg, key).map_err(|_| KeyFailure::Invalid)
}

#[cfg(test)]
#[test]
fn seal_and_open_expand_one_key() {
    // SP 800-38D AES-128-GCM with a zero key, IV and plaintext block.
    const CIPHERTEXT_AND_TAG: [u8; 32] = [
        0x03, 0x88, 0xda, 0xce, 0x60, 0xb6, 0xa3, 0x92, 0xf3, 0x28, 0xc2, 0xb9, 0x71, 0xb2, 0xfe,
        0x78, 0xab, 0x6e, 0x47, 0xd4, 0x2c, 0xec, 0x13, 0xbd, 0xf5, 0x3a, 0x67, 0xb2, 0x12, 0x57,
        0xbd, 0xdf,
    ];
    let key = SecretBytes::new(Zeroizing::new(vec![0; 16]));
    let plain = [0; 16];
    let nonce = [0; 12];
    let mut op = AeadInput {
        alg: AeadAlg::Aes128Gcm,
        mode: AeadMode::Seal,
        nonce: AeadNonce::Public(&nonce),
        aad: &[],
        bytes: &plain,
    };
    let mut sealed = [MaybeUninit::uninit(); 32];
    op.apply(&key, &mut sealed).unwrap();
    // SAFETY: apply initialized all 32 bytes of the output on success.
    let sealed = sealed.map(|byte| unsafe { byte.assume_init() });
    assert_eq!(sealed, CIPHERTEXT_AND_TAG);

    op.mode = AeadMode::Open;
    op.bytes = &sealed;
    let mut opened = [MaybeUninit::uninit(); 16];
    op.apply(&key, &mut opened).unwrap();
    // SAFETY: apply initialized all 16 bytes of the output on success.
    let opened = opened.map(|byte| unsafe { byte.assume_init() });
    assert_eq!(opened, plain);
    assert_eq!(EXPANSIONS.get(), 1);
}

/// The test binary's allocator under the guard: while a thread watches a key, every block
/// it frees is scanned for the key's bytes first.
#[cfg(test)]
pub(crate) struct FreedScan;

#[cfg(test)]
thread_local! {
    static WATCHED: std::cell::Cell<Option<[u8; 16]>> = const { std::cell::Cell::new(None) };
    static FREED_WITH_KEY: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn count_frees_with_key(key: [u8; 16], f: impl FnOnce()) -> usize {
    FREED_WITH_KEY.set(0);
    WATCHED.set(Some(key));
    f();
    WATCHED.set(None);
    FREED_WITH_KEY.get()
}

#[cfg(test)]
unsafe impl std::alloc::GlobalAlloc for FreedScan {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        unsafe { std::alloc::System.alloc_zeroed(layout) }
    }

    // `realloc` keeps the default, which frees a moved block through `dealloc`.
    unsafe fn dealloc(&self, block: *mut u8, layout: std::alloc::Layout) {
        if let Ok(Some(key)) = WATCHED.try_with(std::cell::Cell::get) {
            // SAFETY: the block is live until the call below and `layout.size()` long.
            let bytes = unsafe { std::slice::from_raw_parts(block, layout.size()) };
            if bytes.windows(key.len()).any(|window| window == key) {
                FREED_WITH_KEY.with(|count| count.set(count.get() + 1));
            }
        }
        unsafe { std::alloc::System.dealloc(block, layout) }
    }
}

#[cfg(test)]
#[test]
fn a_released_secret_frees_no_block_holding_its_aes_key() {
    // FIPS-197 A.1: round key 0 of the AES-128 schedule is the cipher key itself.
    const KEY: [u8; 16] = [
        0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f,
        0x3c,
    ];
    WATCHED.set(Some(KEY));
    let key = SecretBytes::new(Zeroizing::new(KEY.to_vec()));
    let plain = [0x6b; 16];
    let nonce = [7; 12];
    let mut op = AeadInput {
        alg: AeadAlg::Aes128Gcm,
        mode: AeadMode::Seal,
        nonce: AeadNonce::Public(&nonce),
        aad: b"aad",
        bytes: &plain,
    };
    let mut sealed = [MaybeUninit::uninit(); 32];
    op.apply(&key, &mut sealed).unwrap();
    // SAFETY: apply initialized all 32 bytes of the output on success.
    let sealed = sealed.map(|byte| unsafe { byte.assume_init() });
    op.mode = AeadMode::Open;
    op.bytes = &sealed;
    let mut opened = [MaybeUninit::uninit(); 16];
    op.apply(&key, &mut opened).unwrap();
    // SAFETY: apply initialized all 16 bytes of the output on success.
    assert_eq!(opened.map(|byte| unsafe { byte.assume_init() }), plain);
    drop(key);
    WATCHED.set(None);
    assert_eq!(FREED_WITH_KEY.get(), 0);
}
