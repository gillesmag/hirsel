pub(super) fn crc_zero_byte(mut remainder: u64, poly: u64) -> u64 {
    for _ in 0..8 {
        remainder = (remainder >> 1) ^ (poly & (remainder & 1).wrapping_neg());
    }
    remainder
}
