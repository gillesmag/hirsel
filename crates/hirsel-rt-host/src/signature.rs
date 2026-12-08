/// Verify an ML-DSA-65 signature over the message.
///
/// # Safety
/// Each nonempty range contains its length in initialized immutable bytes for the call.
/// Empty ranges may have null pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_mldsa65_verify(
    key: *const u8,
    key_len: u64,
    msg: *const u8,
    msg_len: u64,
    sig: *const u8,
    sig_len: u64,
) -> u64 {
    let range = |data: *const u8, len: u64| {
        if len == 0 {
            &[]
        } else {
            // SAFETY: the caller lends readable nonempty ranges for the call.
            unsafe { std::slice::from_raw_parts(data, len as usize) }
        }
    };
    u64::from(hirsel_core_net::verify_mldsa65(
        range(key, key_len),
        range(msg, msg_len),
        range(sig, sig_len),
    ))
}
