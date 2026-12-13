use crate::{FOLD_INIT, Gate, Outcome, fold, lines, mix64, read, read_text};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::hint::black_box;

pub fn json_parse(iters: u64, g: &mut Gate) -> Outcome {
    let doc = read_text("doc.json");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let v: serde_json::Value = serde_json::from_str(&doc).unwrap();
        let items = v.as_array().unwrap();
        let ids = items
            .iter()
            .fold(0u64, |a, r| a.wrapping_add(r["id"].as_u64().unwrap()));
        fold(&mut h, items.len() as u64);
        fold(&mut h, ids);
    }
    g.stop(t);
    Outcome {
        bytes: iters * doc.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

#[derive(Deserialize)]
struct Nested {
    x: i64,
    y: Option<u64>,
}

#[derive(Deserialize)]
struct Record {
    id: u64,
    name: String,
    score: f64,
    tags: Vec<String>,
    active: bool,
    nested: Nested,
}

pub fn json_cursor(iters: u64, g: &mut Gate) -> Outcome {
    let doc = read_text("doc.json");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let records: Vec<Record> = serde_json::from_str(&doc).unwrap();
        for r in &records {
            fold(&mut h, r.id);
            fold(&mut h, r.name.len() as u64);
            fold(&mut h, r.score.to_bits());
            fold(&mut h, r.tags.iter().map(|s| s.len() as u64).sum());
            fold(&mut h, r.active as u64);
            fold(&mut h, r.nested.x as u64);
            fold(&mut h, r.nested.y.unwrap_or(u64::MAX));
        }
    }
    g.stop(t);
    Outcome {
        bytes: iters * doc.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

#[derive(Serialize)]
pub struct Row {
    id: u64,
    name: String,
    tags: Vec<String>,
    active: bool,
    x: i64,
}

pub const WRITER_ROWS: u64 = 400;

pub fn rows() -> Vec<Row> {
    (0..WRITER_ROWS)
        .map(|i| Row {
            id: mix64(i) >> 20,
            name: format!("user \"{i}\" \\ ok"),
            tags: (0..i % 4).map(|k| format!("tag{k}")).collect(),
            active: i % 3 == 0,
            x: (mix64(i ^ 0xFF) as i64) >> 40,
        })
        .collect()
}

pub fn json_writer(iters: u64, g: &mut Gate) -> Outcome {
    let rows = rows();
    let mut out = Vec::with_capacity(1 << 16);
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        serde_json::to_writer(&mut out, &rows).unwrap();
        fold(&mut h, out.len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * out.len() as u64,
        checksum: h,
        extra: out.len() as u64,
        dump: out,
    }
}

pub fn json_skip(iters: u64, g: &mut Gate) -> Outcome {
    let doc = read_text("doc.json");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let ok = serde_json::from_str::<serde::de::IgnoredAny>(black_box(&doc)).is_ok();
        fold(&mut h, ok as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * doc.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn http1_request(iters: u64, g: &mut Gate) -> Outcome {
    let b = read("request.http");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut req = httparse::Request::new(&mut headers);
        let done = req.parse(black_box(&b)).unwrap().is_complete();
        fold(&mut h, done as u64);
        fold(&mut h, req.headers.len() as u64);
        fold(&mut h, req.path.unwrap().len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * b.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn http1_response(iters: u64, g: &mut Gate) -> Outcome {
    let b = read("response.http");
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut res = httparse::Response::new(&mut headers);
        let done = res.parse(black_box(&b)).unwrap().is_complete();
        fold(&mut h, done as u64);
        fold(&mut h, res.headers.len() as u64);
        fold(&mut h, res.code.unwrap() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * b.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn equal_ascii(iters: u64, g: &mut Gate) -> Outcome {
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = lines("headers.txt")
        .iter()
        .map(|l| {
            let (a, b) = l.split_once('\t').unwrap();
            (a.as_bytes().to_vec(), b.as_bytes().to_vec())
        })
        .collect();
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut same = 0u64;
        for (a, b) in black_box(&pairs) {
            same += a.eq_ignore_ascii_case(b) as u64;
        }
        fold(&mut h, same);
    }
    g.stop(t);
    Outcome {
        bytes: iters * pairs.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

fn apply_mask(buf: &mut [u8], mask: [u8; 4]) {
    let word = u32::from_ne_bytes(mask);
    let wide = u64::from(word) | (u64::from(word) << 32);
    let (words, tail) = buf.as_chunks_mut::<8>();
    for w in words {
        *w = (u64::from_ne_bytes(*w) ^ wide).to_ne_bytes();
    }
    for (i, b) in tail.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
}

pub fn ws_mask(iters: u64, g: &mut Gate) -> Outcome {
    let mut payload = read("random.bin");
    payload.truncate(16384);
    let mut out = Vec::with_capacity(payload.len() + 14);
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        let mask = [i as u8, 0xfa, 0x21, 0x3d];
        out.clear();
        out.extend_from_slice(&[0x82, 0x80 | 126]);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        out.extend_from_slice(&mask);
        let start = out.len();
        out.extend_from_slice(&payload);
        apply_mask(&mut out[start..], mask);
        fold(&mut h, out.len() as u64);
        fold(&mut h, out[out.len() - 1] as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * payload.len() as u64,
        checksum: h,
        extra: 0,
        dump: out,
    }
}

pub fn uri_parse(iters: u64, g: &mut Gate) -> Outcome {
    let uris = lines("uris.txt");
    let total: usize = uris.iter().map(String::len).sum();
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        for line in &uris {
            match http::Uri::try_from(line.as_str()) {
                Ok(u) => {
                    fold(&mut h, u.host().map_or(0, str::len) as u64);
                    fold(&mut h, u.query().map_or(0, str::len) as u64);
                    fold(&mut h, u.port_u16().unwrap_or(0) as u64);
                }
                Err(_) => fold(&mut h, u64::MAX),
            }
        }
    }
    g.stop(t);
    Outcome {
        bytes: iters * total as u64,
        checksum: h,
        ..Default::default()
    }
}

pub const NEEDLE: &str = " quixotic zephyr";

pub fn string_find(iters: u64, g: &mut Gate) -> Outcome {
    let text = read_text("text.bin");
    let finder = memchr::memmem::Finder::new(NEEDLE);
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let n = finder.find_iter(black_box(text.as_bytes())).count();
        fold(&mut h, n as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * text.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn nfc(iters: u64, g: &mut Gate) -> Outcome {
    use unicode_normalization::UnicodeNormalization;
    let s = read_text("nfc.txt");
    let mut out = String::with_capacity(s.len());
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        out.extend(black_box(&s).nfc());
        fold(&mut h, out.len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * s.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn case_fold(iters: u64, g: &mut Gate) -> Outcome {
    let s = read_text("fold.txt");
    let mut out = String::with_capacity(s.len() * 2);
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        for c in black_box(&s).chars() {
            out.extend(c.to_lowercase());
        }
        fold(&mut h, out.len() as u64);
        fold(&mut h, out.as_bytes()[out.len() / 2] as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * s.len() as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn int(iters: u64, g: &mut Gate) -> Outcome {
    let values = lines("ints.txt");
    let total: usize = values.iter().map(String::len).sum();
    let mut buf = itoa::Buffer::new();
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut sum = 0u64;
        let mut width = 0u64;
        for s in &values {
            let v: i64 = s.parse().unwrap();
            sum = sum.wrapping_add(v as u64);
            width += buf.format(v).len() as u64;
        }
        fold(&mut h, sum);
        fold(&mut h, width);
    }
    g.stop(t);
    Outcome {
        bytes: iters * total as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn float_parse(iters: u64, g: &mut Gate) -> Outcome {
    let values = lines("floats.txt");
    let total: usize = values.iter().map(String::len).sum();
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        for s in &values {
            let v: f64 = s.parse().unwrap();
            fold(&mut h, v.to_bits());
        }
    }
    g.stop(t);
    Outcome {
        bytes: iters * total as u64,
        checksum: h,
        ..Default::default()
    }
}

pub fn float_format(iters: u64, g: &mut Gate) -> Outcome {
    let values: Vec<f64> = lines("floats.txt")
        .iter()
        .map(|s| s.parse().unwrap())
        .collect();
    let mut out = String::with_capacity(values.len() * 26);
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        out.clear();
        for v in black_box(&values) {
            write!(out, "{v:?}").unwrap();
            out.push(' ');
        }
        fold(&mut h, values.len() as u64);
    }
    g.stop(t);
    Outcome {
        bytes: iters * values.len() as u64,
        checksum: h,
        extra: out.len() as u64,
        dump: out.into_bytes(),
    }
}
