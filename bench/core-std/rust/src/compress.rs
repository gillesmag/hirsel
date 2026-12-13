use crate::{FOLD_INIT, Gate, Outcome, fold, read};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use std::io::{Read, Write};

fn decoded(out: &[u8], i: u64, h: &mut u64) {
    let n = out.len() as u64;
    fold(h, n);
    fold(h, out[((i * 4099) % n) as usize] as u64);
}

pub fn zstd_decode(iters: u64, g: &mut Gate) -> Outcome {
    let src = read("text.zst");
    let mut out = Vec::with_capacity(1 << 17);
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        out.clear();
        zstd_safe::decompress(&mut out, &src).unwrap();
        decoded(&out, i, &mut h);
    }
    g.stop(t);
    Outcome {
        bytes: iters * out.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn zstd_encode(iters: u64, g: &mut Gate) -> Outcome {
    let src = read("text.bin");
    let mut out = Vec::with_capacity(zstd_safe::compress_bound(src.len()));
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        zstd_safe::compress(&mut out, &src, 3).unwrap();
        fold(&mut h, src.len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * src.len() as u64,
        checksum: h,
        extra: out.len() as u64,
        dump: out,
    }
}

pub fn gzip_inflate(iters: u64, g: &mut Gate) -> Outcome {
    let src = read("text.gz");
    let mut out = Vec::with_capacity(1 << 17);
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        out.clear();
        GzDecoder::new(&src[..]).read_to_end(&mut out).unwrap();
        decoded(&out, i, &mut h);
    }
    g.stop(t);
    Outcome {
        bytes: iters * out.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn gzip_deflate(iters: u64, g: &mut Gate) -> Outcome {
    let src = read("text.bin");
    let mut out = Vec::with_capacity(1 << 17);
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        let mut e = GzEncoder::new(std::mem::take(&mut out), Compression::new(6));
        e.write_all(&src).unwrap();
        out = e.finish().unwrap();
        fold(&mut h, src.len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * src.len() as u64,
        checksum: h,
        extra: out.len() as u64,
        dump: out,
    }
}
