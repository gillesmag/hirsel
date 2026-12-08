//! MEM-30's work charge (docs/spec/budgets.md, "Work steps"): the further steps
//! an operation takes, before any of its work, for the units it processes and
//! the fixed weight of an asymmetric operation. This table is the one source of
//! every operation's quantum and weight. The evaluator and native runtime
//! compute the charge from the same row.

/// One row of the work table: `units` cost `ceil(units / 2^shift) + weight`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    /// The quantum, as a power of two: units per step.
    pub shift: u32,
    /// Further steps every charge of this operation takes.
    pub weight: u64,
}

impl Work {
    /// Decode the quantum exponent and fixed weight carried in Core IR.
    pub fn from_operands(shift: u64, weight: u64) -> Self {
        Self {
            shift: (shift & 63) as u32,
            weight,
        }
    }

    const fn per(shift: u32) -> Self {
        Self { shift, weight: 0 }
    }

    const fn with(self, weight: u64) -> Self {
        Self { weight, ..self }
    }

    /// Units per step.
    pub const fn quantum(self) -> u64 {
        1 << self.shift
    }

    /// Steps for `units`: one per quantum or part of one, plus the weight,
    /// saturating at `u64::MAX`. The quotient plus a part-quantum step fits in
    /// `u64`: a zero shift has no remainder, any other halves the range.
    #[inline]
    pub const fn steps(self, units: u64) -> u64 {
        let mask = (1u64 << self.shift) - 1;
        let bulk = (units >> self.shift) + (units & mask != 0) as u64;
        bulk.saturating_add(self.weight)
    }

    /// Steps for the exact sum of `units`, as [`Work::steps`].
    #[inline]
    pub fn steps_sum(self, units: &[u64]) -> u64 {
        if let [one] = units {
            return self.steps(*one);
        }
        let total: u128 = units.iter().map(|&u| u128::from(u)).sum();
        let mask = (1u128 << self.shift) - 1;
        let bulk = (total >> self.shift) + u128::from(total & mask != 0);
        u64::try_from(bulk)
            .ok()
            .and_then(|bulk| bulk.checked_add(self.weight))
            .unwrap_or(u64::MAX)
    }

    /// Check the completed charge against the work admitted by the operation.
    #[track_caller]
    pub fn assert_ceiling(self, units: &[u64], charged: u64) {
        let total: u128 = units.iter().map(|&n| u128::from(n)).sum();
        let covered = u128::from(charged) * u128::from(self.quantum());
        assert!(
            total <= covered,
            "MEM-30: {total} units exceed {charged} steps at quantum {}",
            self.quantum()
        );
    }

    /// Enable the work ceiling in the corpus runners.
    /// Every charge asks, so the answer is cached in one relaxed byte:
    /// 0 unread, 1 off, 2 on.
    #[inline]
    pub fn check_ceiling() -> bool {
        use std::sync::atomic::{AtomicU8, Ordering};
        static CHECK: AtomicU8 = AtomicU8::new(0);
        #[cold]
        fn read() -> bool {
            let on = std::env::var_os("HIRSEL_TEST_WORK_CEILING").is_some();
            CHECK.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
        match CHECK.load(Ordering::Relaxed) {
            0 => read(),
            state => state == 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Work;

    /// The one-unit charge is computed in `u64` while the evaluator and the
    /// native runtime must take MEM-30's exact `ceil(units / 2^shift) + weight`,
    /// saturating. Catches a part-quantum step lost or doubled at a quantum
    /// edge, a zero or 63 shift, or a weight that wraps instead of saturating.
    #[test]
    fn one_unit_charge_is_the_exact_ceiling() {
        let units = [
            0,
            1,
            2,
            3,
            4095,
            4096,
            4097,
            1 << 32,
            u64::MAX >> 1,
            u64::MAX - 1,
            u64::MAX,
        ];
        let weights = [0, 1, 256, u64::MAX - 1, u64::MAX];
        for shift in 0..64u32 {
            for &weight in &weights {
                let work = Work { shift, weight };
                for &n in &units {
                    let quantum = 1u128 << shift;
                    let exact = (u128::from(n) + quantum - 1) / quantum + u128::from(weight);
                    let expected = u64::try_from(exact).unwrap_or(u64::MAX);
                    assert_eq!(
                        work.steps(n),
                        expected,
                        "{n} units at shift {shift}, weight {weight}"
                    );
                }
            }
        }
    }
}

/// The work table. Each quantum is a power of two chosen so that one step
/// stands for a bounded amount of work on every engine (the rule in MEM-30);
/// the measurements behind each row are in the change's report, not here.
pub mod table {
    use super::Work;

    /// Moving, filling or comparing bytes: `memmove`, `memset`, `memcmp`,
    /// appends, the bytes of a clone, `copy_within`, `fill`, `compare_bytes`
    /// and byte-sequence `==`. Units are bytes.
    pub const COPY: Work = Work::per(12);
    /// Visiting leaves one at a time: structural `==` and ordering over
    /// non-byte elements (a zero-sized element counts one), `list.sum`, the
    /// elements `deque.remove` shifts. Units are leaves.
    pub const WALK: Work = Work::per(5);
    /// Cloning an element that owns a block: units are such elements.
    pub const CLONE_ITEM: Work = Work::per(2);
    /// `columns.fill`: units are elements.
    pub const COLUMNS_FILL: Work = Work::per(6);
    /// `int.parse`: units are input bytes.
    pub const PARSE: Work = Work::per(4);
    /// UTF-8 validation (`string.from_utf8`) past its ASCII prefix: units are
    /// input bytes.
    pub const UTF8: Work = Work::per(3);
    /// The ASCII prefix UTF-8 validation scans in blocks: units are bytes.
    pub const UTF8_ASCII: Work = Work::per(8);
    /// Base64 encoding: units are input bytes.
    pub const BASE64: Work = Work::per(3);
    /// ASCII case mapping: units are bytes.
    pub const ASCII_CASE: Work = Work::per(6);
    /// `sha1.blocks`: units are bytes.
    pub const SHA1: Work = Work::per(8);
    /// `sha256.blocks`: units are bytes.
    pub const SHA256: Work = Work::per(8);
    /// `sha512.blocks`: units are bytes.
    pub const SHA512: Work = Work::per(5);
    /// `crc32c.update`: units are bytes.
    pub const CRC32C: Work = Work::per(12);
    /// `crc64nvme.update`: units are bytes.
    pub const CRC64: Work = Work::per(11);
    /// `check.xxh3_stripes`: units are bytes.
    pub const XXH3: Work = Work::per(11);
    /// Authenticated encryption and key wrapping: units are the bytes sealed
    /// or opened, associated data included.
    pub const AEAD: Work = Work::per(8).with(1);
    /// HMAC with SHA-1: units are message bytes.
    pub const HMAC_SHA1: Work = Work::per(6).with(2);
    /// HMAC with SHA-256: units are message bytes.
    pub const HMAC_SHA256: Work = Work::per(8).with(1);
    /// HMAC with SHA-384 or SHA-512: units are message bytes.
    pub const HMAC_SHA512: Work = Work::per(6).with(4);
    /// Ed25519 verification: units are message bytes (hashed with SHA-512).
    pub const ED25519_VERIFY: Work = Work::per(6).with(256);
    /// Ed25519 signing: units are message bytes.
    pub const ED25519_SIGN: Work = Work::per(6).with(256);
    /// ECDSA P-256 with SHA-256 verification: units are message bytes.
    pub const P256_VERIFY: Work = Work::per(8).with(512);
    /// ECDSA P-256 with SHA-256 signing: units are message bytes.
    pub const P256_SIGN: Work = Work::per(8).with(128);
    /// ECDSA P-384 with SHA-384 verification: units are message bytes.
    pub const P384_VERIFY: Work = Work::per(6).with(8192);
    /// ML-DSA-65 verification: units are message bytes (absorbed into μ with SHAKE256).
    pub const MLDSA65_VERIFY: Work = Work::per(5).with(1024);
    /// ML-DSA-65 hedged signing from the seed, the key expansion included:
    /// units are message bytes.
    pub const MLDSA65_SIGN: Work = Work::per(5).with(4096);
    /// RSA (PKCS#1 v1.5 or PSS) with SHA-256 verification, at the largest
    /// modulus admitted: units are message bytes.
    pub const RSA_VERIFY: Work = Work::per(8).with(2048);
    /// RS256 signing, at the largest modulus admitted: units are message bytes.
    pub const RS256_SIGN: Work = Work::per(8).with(32768);
    /// `secret.agree` over X25519: no units, the scalar multiplication only.
    pub const X25519_AGREE: Work = Work::per(0).with(256);
    /// `secret.agree` over P-256: no units, the scalar multiplication only.
    pub const P256_AGREE: Work = Work::per(0).with(512);
    /// One Keccak-f[1600] on a fixed state.
    pub const KECCAK_F: Work = Work::per(0).with(64);
    /// Fixed-size FIPS 203 kernels, including their private hash invocations.
    /// Public matrix expansion is charged as each public draw is consumed.
    pub const MLKEM768_GENERATE_ROWS: Work = Work::per(0).with(2048);
    pub const MLKEM768_ENCAPSULATE: Work = Work::per(0).with(2048);
    pub const MLKEM768_DECAPSULATE: Work = Work::per(0).with(4096);
    /// One key `hashbank.patch` removes or adds: no units, the bounded edit
    /// only (core.md, "Hash bank").
    pub const BANK_KEY: Work = Work::per(0).with(64);
}

/// Codes for the core-source work charge (`core.work_steps`): a body written
/// in core source names its table row by one of these constants.
pub mod code {
    use super::{Work, table};

    pub const WALK: u64 = 0;
    pub const PARSE: u64 = 1;
    pub const UTF8: u64 = 2;
    pub const BASE64: u64 = 3;
    pub const ASCII_CASE: u64 = 4;
    pub const COPY: u64 = 5;
    pub const UTF8_ASCII: u64 = 6;
    pub const BANK_KEY: u64 = 7;
    pub const CRC32C: u64 = 8;
    pub const CRC64: u64 = 9;
    pub const KECCAK_F: u64 = 10;
    pub const MLKEM768_GENERATE_ROWS: u64 = 11;
    pub const MLKEM768_ENCAPSULATE: u64 = 12;
    pub const MLKEM768_DECAPSULATE: u64 = 13;

    pub const RSA_VERIFY: u64 = 14;
    pub const ED25519_VERIFY: u64 = 15;
    pub const P256_VERIFY: u64 = 16;
    pub const P384_VERIFY: u64 = 17;
    pub const ARGON2_BLOCK: u64 = 18;

    /// The table row a core-source code names.
    pub fn work(code: u64) -> Option<Work> {
        Some(match code {
            WALK => table::WALK,
            PARSE => table::PARSE,
            UTF8 => table::UTF8,
            BASE64 => table::BASE64,
            ASCII_CASE => table::ASCII_CASE,
            COPY => table::COPY,
            UTF8_ASCII => table::UTF8_ASCII,
            BANK_KEY => table::BANK_KEY,
            CRC32C => table::CRC32C,
            CRC64 => table::CRC64,
            KECCAK_F => table::KECCAK_F,
            MLKEM768_GENERATE_ROWS => table::MLKEM768_GENERATE_ROWS,
            MLKEM768_ENCAPSULATE => table::MLKEM768_ENCAPSULATE,
            MLKEM768_DECAPSULATE => table::MLKEM768_DECAPSULATE,
            RSA_VERIFY => table::RSA_VERIFY,
            ED25519_VERIFY => table::ED25519_VERIFY,
            P256_VERIFY => table::P256_VERIFY,
            P384_VERIFY => table::P384_VERIFY,
            ARGON2_BLOCK => Work::per(0),
            _ => return None,
        })
    }
}
