//! Single instruction accelerators. A CPU without the required public feature
//! leaves the caller's packet untouched and selects the Hirsel implementation.
#[cfg(target_arch = "x86_64")]
mod instructions {
    use core::arch::x86_64::*;

    pub(super) fn aes_available() -> bool {
        std::is_x86_feature_detected!("aes")
    }
    pub(super) fn clmul_available() -> bool {
        std::is_x86_feature_detected!("pclmulqdq")
    }

    #[target_feature(enable = "aes")]
    pub(super) unsafe fn aes(state: *mut u8, key: *const u8, last: bool) {
        // SAFETY: both buffers hold sixteen bytes; unaligned accesses are allowed.
        unsafe {
            let block = _mm_loadu_si128(state.cast());
            let key = _mm_loadu_si128(key.cast());
            let value = if last {
                _mm_aesenclast_si128(block, key)
            } else {
                _mm_aesenc_si128(block, key)
            };
            _mm_storeu_si128(state.cast(), value);
        }
    }

    #[target_feature(enable = "pclmulqdq")]
    pub(super) unsafe fn clmul(out: *mut u8, x: u64, y: u64) {
        let product =
            _mm_clmulepi64_si128::<0>(_mm_cvtsi64_si128(x as i64), _mm_cvtsi64_si128(y as i64));
        // SAFETY: out denotes a sixteen-byte writable packet.
        unsafe { _mm_storeu_si128(out.cast(), product) }
    }
}

#[cfg(target_arch = "aarch64")]
mod instructions {
    use core::arch::aarch64::*;

    pub(super) fn aes_available() -> bool {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    pub(super) fn clmul_available() -> bool {
        std::arch::is_aarch64_feature_detected!("pmull")
    }

    #[target_feature(enable = "aes")]
    pub(super) unsafe fn aes(state: *mut u8, key: *const u8, last: bool) {
        // AESE XORs its key before substitution. Supply zero and add the
        // actual round key after the optional MixColumns, as FIPS 197 requires.
        unsafe {
            let row = vaeseq_u8(vld1q_u8(state), vdupq_n_u8(0));
            let mixed = if last { row } else { vaesmcq_u8(row) };
            vst1q_u8(state, veorq_u8(mixed, vld1q_u8(key)));
        }
    }

    #[target_feature(enable = "aes")]
    pub(super) unsafe fn clmul(out: *mut u8, x: u64, y: u64) {
        let product = vmull_p64(x, y);
        // SAFETY: out denotes a sixteen-byte writable packet.
        unsafe { out.cast::<[u8; 16]>().write(product.to_le_bytes()) }
    }
}

/// # Safety
/// Both pointers cover sixteen bytes; state is exclusive and key is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_try_aes_round(
    state: *mut u8,
    key: *const u8,
    last: bool,
) -> bool {
    if instructions::aes_available() {
        // SAFETY: the CPU has AES and the caller lends both packets.
        unsafe { instructions::aes(state, key, last) };
        return true;
    }
    false
}

/// # Safety
/// out is exclusively writable for sixteen bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_try_clmul(out: *mut u8, x: u64, y: u64) -> bool {
    if instructions::clmul_available() {
        // SAFETY: the CPU has polynomial multiplication and the caller lends out.
        unsafe { instructions::clmul(out, x, y) };
        return true;
    }
    false
}
