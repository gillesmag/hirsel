//! FIPS 180-4 SHA-512 compression over 128-byte blocks and eight state words.
//! Set HIRSEL_SHA512=portable to disable the CPU instructions.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use hirsel_core_net::sha512;
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use hirsel_core_net::sha512::{K, schedule};
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
use std::sync::OnceLock;

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn use_instructions() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        if std::env::var_os("HIRSEL_SHA512").is_some_and(|v| v == "portable") {
            return false;
        }
        #[cfg(target_arch = "x86_64")]
        return std::is_x86_feature_detected!("sha512") && std::is_x86_feature_detected!("avx2");
        #[cfg(target_arch = "aarch64")]
        return std::arch::is_aarch64_feature_detected!("sha3");
    })
}

/// Compress `blocks` 128-byte blocks at `data` into the eight state words.
/// Zero blocks read nothing.
///
/// # Safety
/// For nonzero `blocks`, `state` must point to eight aligned, initialized,
/// writable `u64` words, and `data` to `128 × blocks` readable bytes.
/// The regions must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_sha512_blocks(state: *mut u64, data: *const u8, blocks: u64) {
    if blocks == 0 {
        return;
    }
    // SAFETY: the caller provides both valid, disjoint regions.
    let (state, blocks) = unsafe {
        (
            &mut *state.cast::<[u64; 8]>(),
            std::slice::from_raw_parts(data.cast::<[u8; 128]>(), blocks as usize),
        )
    };
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    if use_instructions() {
        // SAFETY: dispatch requires the features of the target's instructions.
        unsafe { instructions::compress(state, blocks) };
        return;
    }
    sha512::compress(state, blocks);
}

#[cfg(target_arch = "x86_64")]
mod instructions {
    use super::{K, schedule};
    use std::arch::x86_64::*;

    #[target_feature(enable = "sha512,avx2")]
    pub(super) unsafe fn compress(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
        let [a, b, c, d, e, f, g, h] = state.map(|x| x as i64);
        let mut abef = _mm256_set_epi64x(a, b, e, f);
        let mut cdgh = _mm256_set_epi64x(c, d, g, h);
        for block in blocks {
            let saved = (abef, cdgh);
            let words = schedule(block);
            for i in (0..80).step_by(2) {
                let wk = _mm_set_epi64x(
                    words[i + 1].wrapping_add(K[i + 1]) as i64,
                    words[i].wrapping_add(K[i]) as i64,
                );
                // After two rounds the old ABEF holds the new CDGH.
                (abef, cdgh) = (_mm256_sha512rnds2_epi64(cdgh, abef, wk), abef);
            }
            abef = _mm256_add_epi64(abef, saved.0);
            cdgh = _mm256_add_epi64(cdgh, saved.1);
        }
        // SAFETY: these are the same 32 bytes, with all u64 patterns valid.
        let ([f, e, b, a], [h, g, d, c]) = unsafe {
            (
                std::mem::transmute::<__m256i, [u64; 4]>(abef),
                std::mem::transmute::<__m256i, [u64; 4]>(cdgh),
            )
        };
        *state = [a, b, c, d, e, f, g, h];
    }
}

#[cfg(target_arch = "aarch64")]
mod instructions {
    use super::{K, schedule};
    use std::arch::aarch64::*;

    #[target_feature(enable = "neon,sha3")]
    pub(super) unsafe fn compress(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
        let ptr = state.as_mut_ptr();
        // SAFETY: each load reads two words of the eight-word state.
        let (mut ab, mut cd, mut ef, mut gh) = unsafe {
            (
                vld1q_u64(ptr),
                vld1q_u64(ptr.add(2)),
                vld1q_u64(ptr.add(4)),
                vld1q_u64(ptr.add(6)),
            )
        };
        for block in blocks {
            let saved = (ab, cd, ef, gh);
            let words = schedule(block);
            for i in (0..80).step_by(2) {
                let wk = [
                    words[i + 1].wrapping_add(K[i + 1]),
                    words[i].wrapping_add(K[i]),
                ];
                // SAFETY: wk holds two initialized words.
                let wk = unsafe { vld1q_u64(wk.as_ptr()) };
                // SHA512H returns the two T1 terms in reverse round order,
                // matching the lane order of the new A/B and E/F pairs.
                let t = vsha512hq_u64(
                    vaddq_u64(gh, wk),
                    vextq_u64::<1>(ef, gh),
                    vextq_u64::<1>(cd, ef),
                );
                (ab, cd, ef, gh) = (vsha512h2q_u64(t, cd, ab), ab, vaddq_u64(cd, t), ef);
            }
            ab = vaddq_u64(ab, saved.0);
            cd = vaddq_u64(cd, saved.1);
            ef = vaddq_u64(ef, saved.2);
            gh = vaddq_u64(gh, saved.3);
        }
        // SAFETY: the four stores fill exactly the eight-word state.
        unsafe {
            vst1q_u64(ptr, ab);
            vst1q_u64(ptr.add(2), cd);
            vst1q_u64(ptr.add(4), ef);
            vst1q_u64(ptr.add(6), gh);
        }
    }
}
