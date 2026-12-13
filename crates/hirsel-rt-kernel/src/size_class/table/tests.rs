use super::super::{Class, DIRECT_MAX_BYTES, PAYER_BYTES};
use super::*;
use crate::block::own_prefix;
use hirsel_core_layout::abi_layout;

const VIEW: usize = HEADER + 3 * ROWS;

fn table() -> Vec<u8> {
    BYTES.to_vec()
}

fn set_row(b: &mut [u8], words: usize, stride: u16, bin: u8) {
    let at = HEADER + 3 * words;
    b[at..at + 2].copy_from_slice(&stride.to_le_bytes());
    b[at + 2] = bin;
    b[VIEW + words] = bin;
}

fn refused(b: &[u8]) -> Fault {
    let digest = sha256(b);
    match validate(b, &digest) {
        Ok(_) => panic!("table accepted"),
        Err(fault) => fault,
    }
}

#[test]
fn const_sha256_matches_published_vectors() {
    assert_eq!(
        sha256(b""),
        *b"\xe3\xb0\xc4\x42\x98\xfc\x1c\x14\x9a\xfb\xf4\xc8\x99\x6f\xb9\x24\x27\xae\x41\xe4\x64\x9b\x93\x4c\xa4\x95\x99\x1b\x78\x52\xb8\x55"
    );
    // FIPS 180-2 B.2: 56 bytes, so the length lands in a second padding block.
    assert_eq!(
        sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        *b"\x24\x8d\x6a\x61\xd2\x06\x38\xb8\xe5\xc0\x26\x93\x0c\x3e\x60\x39\xa3\x3c\xe4\x59\x64\xff\x21\x67\xf6\xec\xed\xd4\x19\xdb\x06\xc1"
    );
}

#[test]
fn malformed_tables_refuse_with_their_own_fault() {
    let mut b = table();
    b.pop();
    assert_eq!(refused(&b), Fault::Length);

    let mut b = table();
    b[7] = 135;
    assert_eq!(refused(&b), Fault::Header);
    let mut b = table();
    b[4] = 2;
    assert_eq!(refused(&b), Fault::Header);

    for (stride, bin) in [(8, 0), (0, 1)] {
        let mut b = table();
        set_row(&mut b, 0, stride, bin);
        assert_eq!(refused(&b), Fault::Sentinel, "sentinel ({stride}, {bin})");
    }

    let mut b = table();
    set_row(&mut b, 9, 84, 8);
    assert_eq!(refused(&b), Fault::Alignment);

    // 20 words need 160 bytes.
    let mut b = table();
    set_row(&mut b, 20, 152, 12);
    assert_eq!(refused(&b), Fault::Coverage);

    let mut b = table();
    set_row(&mut b, DIRECT_WORDS, (MIN_PAGE_BYTES + 8) as u16, 24);
    assert_eq!(refused(&b), Fault::Representable);

    let mut b = table();
    set_row(&mut b, DIRECT_WORDS, 1088, SLAB_BINS as u8);
    assert_eq!(refused(&b), Fault::BinBound);

    // Rows 11 (96-byte class) and 13 (112-byte class) swapped.
    let mut b = table();
    set_row(&mut b, 11, 112, 10);
    set_row(&mut b, 13, 96, 9);
    assert_eq!(refused(&b), Fault::Order);
    // A bin that skips one where the stride steps.
    let mut b = table();
    for words in 9..=10 {
        set_row(&mut b, words, 80, 9);
    }
    assert_eq!(refused(&b), Fault::Order);

    // 80 bytes fit the 80-byte class that row 9 already uses.
    let mut b = table();
    set_row(&mut b, 10, 96, 9);
    assert_eq!(refused(&b), Fault::Loose);

    // Every total past 1 KiB in a 1,280-byte class instead of the exceptional slot.
    let mut b = table();
    for words in 129..=DIRECT_WORDS {
        set_row(&mut b, words, 1280, 24);
    }
    assert_eq!(refused(&b), Fault::Slot);

    let mut b = table();
    b[VIEW + 50] ^= 1;
    assert_eq!(refused(&b), Fault::BinView);
}

#[test]
fn stale_digest_refuses_a_well_formed_table() {
    let mut stale = DIGEST;
    stale[31] ^= 1;
    assert_eq!(validate(BYTES, &stale).err(), Some(Fault::Digest));

    // A changed formula: the 80-byte class folded into 96 and the 1,024-byte class split
    // at 1,008, so the bin count and the exceptional slot stay as they were.
    let mut b = table();
    let mut prev = 0u16;
    let mut bin = 0u8;
    for words in 1..ROWS {
        let at = HEADER + 3 * words;
        let mut stride = u16::from_le_bytes([b[at], b[at + 1]]);
        if stride == 80 {
            stride = 96;
        }
        if stride == 1024 && words * 8 <= 1008 {
            stride = 1008;
        }
        if words > 1 && stride != prev {
            bin += 1;
        }
        set_row(&mut b, words, stride, bin);
        prev = stride;
    }
    assert_ne!(b, BYTES);
    assert!(validate(&b, &sha256(&b)).is_ok());
    assert_eq!(validate(&b, &DIGEST).err(), Some(Fault::Digest));
}

// Totals (prefix, payer word and payload) one below, at and one above each class
// threshold, worked by hand: the 64-byte word classes, 1 KiB, the exceptional 1,088-byte
// slot and the first computed class past it.
#[test]
fn direct_classes_at_thresholds() {
    let cases: [(usize, usize, u8); 12] = [
        (63, 64, 7),
        (64, 64, 7),
        (65, 80, 8),
        (1023, 1024, 23),
        (1024, 1024, 23),
        (1025, 1088, 24),
        (1087, 1088, 24),
        (1088, 1088, 24),
        (1089, 1280, 25),
        (16383, 16384, 40),
        (16384, 16384, 40),
        (16385, 20480, 41),
    ];
    let kinds = [
        abi_layout::NATIVE_PLAIN,
        abi_layout::NATIVE_PRIVATE_BYTES,
        abi_layout::NATIVE_GRAPH,
        abi_layout::NATIVE_RESOURCE,
        abi_layout::NATIVE_SPLIT_BYTES,
    ];
    for kind in kinds {
        let prefix = own_prefix(kind) + PAYER_BYTES;
        for (total, stride, bin) in cases {
            let Some(bytes) = total.checked_sub(prefix) else {
                continue;
            };
            if bytes == 0 || bytes > DIRECT_MAX_BYTES {
                continue;
            }
            for align in [1, 8] {
                let class = Class::direct(bytes, align, kind, false).expect("direct");
                assert_eq!(
                    (class.stride, class.bin),
                    (stride, bin),
                    "total {total} kind {kind} align {align}"
                );
                assert_eq!(
                    Class::direct_bin_offset(bytes, align, kind),
                    Some((bin, -(prefix as i8)))
                );
            }
        }
        // A zero-byte payload is charged as one byte.
        let zero = Class::direct(0, 8, kind, false).expect("direct");
        let one = Class::direct(1, 8, kind, false).expect("direct");
        assert_eq!((zero.stride, zero.bin), (one.stride, one.bin));
        assert!(Class::direct(DIRECT_MAX_BYTES + 1, 8, kind, false).is_none());
        assert!(Class::direct(DIRECT_MAX_BYTES, 16, kind, false).is_none());
    }
    // The slab limit: a plain block whose 8-byte payer word brings it to 32 KiB is the
    // last slab class (bin 44); one byte more rounds to 40 KiB and goes dedicated.
    let last = Class::for_block(32760, 8, abi_layout::NATIVE_PLAIN, true).expect("slab");
    assert_eq!((last.stride, last.bin, last.slab), (32768, 44, true));
    assert_eq!(usize::from(last.bin) + 1, crate::size_class::SLAB_BINS);
    let past = Class::for_block(32761, 8, abi_layout::NATIVE_PLAIN, true).expect("dedicated");
    assert_eq!(
        (past.stride, past.slab, past.payer_offset),
        (32768, false, 0)
    );
}
