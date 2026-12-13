/// One row of the work table: `units` cost `ceil(units / 2^shift) + weight`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Work {
    pub shift: u32,
    pub weight: u64,
}

impl Work {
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

    pub const fn quantum(self) -> u64 {
        1 << self.shift
    }

    /// `ceil(units / 2^shift) + weight`, saturating at `u64::MAX`.
    #[inline]
    pub const fn steps(self, units: u64) -> u64 {
        let mask = (1u64 << self.shift) - 1;
        let bulk = (units >> self.shift) + (units & mask != 0) as u64;
        bulk.saturating_add(self.weight)
    }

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

    /// Cached in one relaxed atomic byte: 0 unread, 1 off, 2 on.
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

pub mod table {
    use super::Work;

    pub const COPY: Work = Work::per(12);
    pub const WALK: Work = Work::per(5);
    pub const CLONE_ITEM: Work = Work::per(2);
    pub const COLUMNS_FILL: Work = Work::per(6);
    pub const PARSE: Work = Work::per(4);
    pub const UTF8: Work = Work::per(3);
    pub const UTF8_ASCII: Work = Work::per(8);
    pub const BASE64: Work = Work::per(3);
    pub const ASCII_CASE: Work = Work::per(6);
    pub const SHA1: Work = Work::per(8);
    pub const SHA256: Work = Work::per(8);
    pub const SHA512: Work = Work::per(5);
    pub const CRC32: Work = Work::per(12);
    pub const CRC32C: Work = Work::per(12);
    pub const CRC64: Work = Work::per(11);
    pub const XXH3: Work = Work::per(11);
    pub const AEAD: Work = Work::per(8).with(1);
    pub const HMAC_SHA1: Work = Work::per(6).with(2);
    pub const HMAC_SHA256: Work = Work::per(8).with(1);
    pub const HMAC_SHA512: Work = Work::per(6).with(4);
    pub const ED25519_VERIFY: Work = Work::per(6).with(256);
    pub const ED25519_SIGN: Work = Work::per(6).with(256);
    pub const P256_VERIFY: Work = Work::per(8).with(512);
    pub const P256_SIGN: Work = Work::per(8).with(128);
    pub const P384_VERIFY: Work = Work::per(6).with(8192);
    pub const MLDSA65_VERIFY: Work = Work::per(5).with(1024);
    pub const MLDSA65_SIGN: Work = Work::per(5).with(4096);
    pub const RSA_VERIFY: Work = Work::per(8).with(2048);
    pub const RS256_SIGN: Work = Work::per(8).with(32768);
    pub const X25519_AGREE: Work = Work::per(0).with(256);
    pub const P256_AGREE: Work = Work::per(0).with(512);
    pub const KECCAK_F: Work = Work::per(0).with(64);
    pub const MLKEM768_GENERATE_ROWS: Work = Work::per(0).with(2048);
    pub const MLKEM768_ENCAPSULATE: Work = Work::per(0).with(2048);
    pub const MLKEM768_DECAPSULATE: Work = Work::per(0).with(4096);
}

pub mod code {
    use super::{Work, table};

    pub const WALK: u64 = 0;
    pub const PARSE: u64 = 1;
    pub const UTF8: u64 = 2;
    pub const BASE64: u64 = 3;
    pub const ASCII_CASE: u64 = 4;
    pub const COPY: u64 = 5;
    pub const UTF8_ASCII: u64 = 6;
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
    pub const CRC32: u64 = 19;

    pub fn work(code: u64) -> Option<Work> {
        Some(match code {
            WALK => table::WALK,
            PARSE => table::PARSE,
            UTF8 => table::UTF8,
            BASE64 => table::BASE64,
            ASCII_CASE => table::ASCII_CASE,
            COPY => table::COPY,
            UTF8_ASCII => table::UTF8_ASCII,
            CRC32 => table::CRC32,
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
