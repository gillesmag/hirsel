use crate::{FOLD_INIT, Gate, Outcome, fold, read};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use std::hint::black_box;

pub fn find_byte(iters: u64, g: &mut Gate) -> Outcome {
    let b = read("text.bin");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let n = memchr::memchr_iter(b'z', black_box(&b)).count();
        fold(&mut h, n as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * b.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn utf8_validate(iters: u64, g: &mut Gate) -> Outcome {
    let mut b = read("mixed.txt");
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        b[0] = b'a' + (i & 1) as u8;
        fold(&mut h, std::str::from_utf8(&b).is_ok() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * b.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn base64(iters: u64, g: &mut Gate) -> Outcome {
    let mut b = read("random.bin");
    let n = b.len() as u64;
    let mut s = String::with_capacity(b.len() * 4 / 3 + 4);
    let mut d = Vec::with_capacity(b.len());
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        s.clear();
        STANDARD.encode_string(&b, &mut s);
        d.clear();
        STANDARD.decode_vec(&s, &mut d).unwrap();
        fold(&mut h, s.len() as u64);
        fold(&mut h, d[(i % n) as usize] as u64);
        b[0] = i as u8;
    }
    g.stop(t);
    Outcome {
        bytes: iters * n,
        checksum: h,
        ..Default::default()
    }
}

pub fn hex(iters: u64, g: &mut Gate) -> Outcome {
    let mut b = read("random.bin");
    let n = b.len() as u64;
    let mut s = vec![0u8; b.len() * 2];
    let mut d = vec![0u8; b.len()];
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        let text = base16ct::lower::encode(&b, &mut s).unwrap();
        let back = base16ct::mixed::decode(text, &mut d).unwrap();
        fold(&mut h, 2 * back.len() as u64);
        fold(&mut h, back[(i % n) as usize] as u64);
        b[0] = i as u8;
    }
    g.stop(t);
    Outcome {
        bytes: iters * n,
        checksum: h,
        ..Default::default()
    }
}
