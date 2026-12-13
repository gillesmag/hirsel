//! The generated small-class table: decoded and validated at compile time.
//! `compiler/hirsel-size-class/FORMAT.md` defines the encoding.
use super::{DIRECT_WORDS, KIB_PAYLOAD_SLOT, SLAB_BINS};
use crate::heap::MIN_PAGE_BYTES;

pub const BYTES: &[u8] = include_bytes!("small_classes.bin");
pub const DIGEST: [u8; 32] = [
    0xa5, 0x09, 0x4e, 0x68, 0xd2, 0x0d, 0xc0, 0xbd, 0xa1, 0xa5, 0xbf, 0xae, 0x7e, 0x45, 0xfb, 0x62,
    0x87, 0xb0, 0xdb, 0xfa, 0x59, 0x18, 0xda, 0x3b, 0x4b, 0x95, 0x59, 0xb0, 0xb5, 0xfd, 0x5a, 0x81,
];

const MAGIC: [u8; 4] = *b"HSZC";
const SCHEMA: u8 = 1;
const WORD: usize = 8;
const HEADER: usize = 11;
const ROWS: usize = DIRECT_WORDS + 1;
pub const LEN: usize = HEADER + 3 * ROWS + ROWS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Length,
    Header,
    Sentinel,
    Alignment,
    /// A row's stride is smaller than its total.
    Coverage,
    Representable,
    BinBound,
    /// Strides or bins decrease, or a bin does not step exactly when its stride does.
    Order,
    /// A row skips a smaller class that would hold it.
    Loose,
    /// The last row is not the exceptional slot or its bin does not adjoin the computed classes.
    Slot,
    BinView,
    Digest,
}

impl Fault {
    pub const fn name(self) -> &'static str {
        match self {
            Fault::Length => "small-class table length",
            Fault::Header => "small-class table header",
            Fault::Sentinel => "small-class table sentinel row",
            Fault::Alignment => "small-class stride alignment",
            Fault::Coverage => "small-class stride below its total",
            Fault::Representable => "small-class stride past a page",
            Fault::BinBound => "small-class bin past the slab bins",
            Fault::Order => "small-class row order",
            Fault::Loose => "small-class row skips a smaller class",
            Fault::Slot => "small-class exceptional slot",
            Fault::BinView => "small-class bin view",
            Fault::Digest => "small-class table digest",
        }
    }
}

#[derive(Clone, Copy)]
pub struct Table {
    pub rows: [(u16, u8); ROWS],
    pub bins: [u8; ROWS],
}

const fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

pub const fn validate(bytes: &[u8], digest: &[u8; 32]) -> Result<Table, Fault> {
    if bytes.len() != LEN {
        return Err(Fault::Length);
    }
    if bytes[0] != MAGIC[0]
        || bytes[1] != MAGIC[1]
        || bytes[2] != MAGIC[2]
        || bytes[3] != MAGIC[3]
        || bytes[4] != SCHEMA
        || bytes[5] as usize != WORD
        || bytes[6] as usize != WORD
        || le16(bytes, 7) as usize != DIRECT_WORDS
        || le16(bytes, 9) as usize != KIB_PAYLOAD_SLOT
    {
        return Err(Fault::Header);
    }
    let mut table = Table {
        rows: [(0, 0); ROWS],
        bins: [0; ROWS],
    };
    if le16(bytes, HEADER) != 0 || bytes[HEADER + 2] != 0 {
        return Err(Fault::Sentinel);
    }
    let mut words = 1;
    while words < ROWS {
        let at = HEADER + 3 * words;
        let stride = le16(bytes, at);
        let bin = bytes[at + 2];
        let s = stride as usize;
        let (prev, prev_bin) = table.rows[words - 1];
        let total = words * WORD;
        if !s.is_multiple_of(WORD) {
            return Err(Fault::Alignment);
        }
        if s < total {
            return Err(Fault::Coverage);
        }
        if s > MIN_PAGE_BYTES {
            return Err(Fault::Representable);
        }
        if bin as usize >= SLAB_BINS {
            return Err(Fault::BinBound);
        }
        let stepped = stride != prev;
        let next_bin = if words == 1 { 0 } else { prev_bin as usize + 1 };
        if stride < prev || (stepped && bin as usize != next_bin) || (!stepped && bin != prev_bin) {
            return Err(Fault::Order);
        }
        if stepped && prev as usize >= total {
            return Err(Fault::Loose);
        }
        table.rows[words] = (stride, bin);
        words += 1;
    }
    let (last, last_bin) = table.rows[DIRECT_WORDS];
    let adjoins = last_bin as usize + 1 == super::computed(KIB_PAYLOAD_SLOT + 1).1 as usize;
    if last as usize != KIB_PAYLOAD_SLOT || !adjoins {
        return Err(Fault::Slot);
    }
    let view = HEADER + 3 * ROWS;
    let mut i = 0;
    while i < ROWS {
        if bytes[view + i] != table.rows[i].1 {
            return Err(Fault::BinView);
        }
        table.bins[i] = bytes[view + i];
        i += 1;
    }
    let found = sha256(bytes);
    let mut i = 0;
    while i < 32 {
        if found[i] != digest[i] {
            return Err(Fault::Digest);
        }
        i += 1;
    }
    Ok(table)
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const fn padded(bytes: &[u8], blocks: usize, i: usize) -> u8 {
    let len = bytes.len();
    if i < len {
        bytes[i]
    } else if i == len {
        0x80
    } else if i >= blocks * 64 - 8 {
        ((len as u64 * 8) >> (8 * (blocks * 64 - 1 - i))) as u8
    } else {
        0
    }
}

// FIPS 180-4 SHA-256, in const so the digest pin is checked at build time.
const fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let blocks = (bytes.len() + 9).div_ceil(64);
    let mut block = 0;
    while block < blocks {
        let mut w = [0u32; 64];
        let mut t = 0;
        while t < 16 {
            let at = block * 64 + t * 4;
            w[t] = u32::from_be_bytes([
                padded(bytes, blocks, at),
                padded(bytes, blocks, at + 1),
                padded(bytes, blocks, at + 2),
                padded(bytes, blocks, at + 3),
            ]);
            t += 1;
        }
        while t < 64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16]
                .wrapping_add(s0)
                .wrapping_add(w[t - 7])
                .wrapping_add(s1);
            t += 1;
        }
        let mut v = h;
        let mut t = 0;
        while t < 64 {
            let e = v[4];
            let a = v[0];
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & v[5]) ^ (!e & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[t])
                .wrapping_add(w[t]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & v[1]) ^ (a & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                a,
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                e,
                v[5],
                v[6],
            ];
            t += 1;
        }
        let mut i = 0;
        while i < 8 {
            h[i] = h[i].wrapping_add(v[i]);
            i += 1;
        }
        block += 1;
    }
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 8 {
        let b = h[i].to_be_bytes();
        out[4 * i] = b[0];
        out[4 * i + 1] = b[1];
        out[4 * i + 2] = b[2];
        out[4 * i + 3] = b[3];
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests;
