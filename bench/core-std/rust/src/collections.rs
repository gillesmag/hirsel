use crate::{FOLD_INIT, Gate, Outcome, fold, mix64};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const SORT_N: u64 = 100_000;
pub const MAP_N: u64 = 10_000;
pub const CODEC_N: u64 = 1_000;

pub fn sort_u64(iters: u64, g: &mut Gate) -> Outcome {
    let src: Vec<u64> = (0..SORT_N).map(mix64).collect();
    let mut work = Vec::with_capacity(src.len());
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        work.clear();
        work.extend_from_slice(&src);
        work.sort_unstable();
        fold(&mut h, work[0]);
        fold(&mut h, work[(i * 7919 % SORT_N) as usize]);
    }
    g.stop(t);
    Outcome {
        bytes: iters * SORT_N,
        checksum: h,
        ..Default::default()
    }
}

pub fn sort_stable(iters: u64, g: &mut Gate) -> Outcome {
    let src: Vec<(u64, u64)> = (0..SORT_N).map(|i| (mix64(i) >> 60, i)).collect();
    let mut work = Vec::with_capacity(src.len());
    let mut h = FOLD_INIT;
    let t = g.start();
    for i in 0..iters {
        work.clear();
        work.extend_from_slice(&src);
        work.sort_by(|a, b| a.0.cmp(&b.0));
        fold(&mut h, work[0].1);
        fold(&mut h, work[(i * 7919 % SORT_N) as usize].1);
    }
    g.stop(t);
    Outcome {
        bytes: iters * SORT_N,
        checksum: h,
        ..Default::default()
    }
}

pub fn map(iters: u64, g: &mut Gate) -> Outcome {
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut m = HashMap::new();
        for i in 0..MAP_N {
            m.insert(mix64(i), i);
        }
        let mut sum = 0u64;
        for j in 0..2 * MAP_N {
            if let Some(v) = m.get(&mix64(j)) {
                sum = sum.wrapping_add(*v + 1);
            }
        }
        fold(&mut h, sum);
    }
    g.stop(t);
    Outcome {
        bytes: iters * 3 * MAP_N,
        checksum: h,
        ..Default::default()
    }
}

pub fn set(iters: u64, g: &mut Gate) -> Outcome {
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut s = HashSet::new();
        for i in 0..MAP_N {
            s.insert(mix64(i));
        }
        let mut hits = 0u64;
        for j in 0..2 * MAP_N {
            hits += s.contains(&mix64(j)) as u64;
        }
        fold(&mut h, hits);
    }
    g.stop(t);
    Outcome {
        bytes: iters * 3 * MAP_N,
        checksum: h,
        ..Default::default()
    }
}

pub fn omap(iters: u64, g: &mut Gate) -> Outcome {
    let mut h = FOLD_INIT;
    let t = g.start();
    for _ in 0..iters {
        let mut m = BTreeMap::new();
        for i in 0..MAP_N {
            m.insert(mix64(i), i);
        }
        let mut sum = 0u64;
        for j in 0..2 * MAP_N {
            if let Some(v) = m.get(&mix64(j)) {
                sum = sum.wrapping_add(*v + 1);
            }
        }
        fold(&mut h, sum);
    }
    g.stop(t);
    Outcome {
        bytes: iters * 3 * MAP_N,
        checksum: h,
        ..Default::default()
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
enum Kind {
    Plain,
    Marked,
    Archived,
}

#[derive(Serialize, Deserialize)]
struct Rec {
    id: u64,
    name: String,
    score: i64,
    kind: Kind,
    tags: Vec<u64>,
}

fn records() -> Vec<Rec> {
    (0..CODEC_N)
        .map(|i| {
            let r = mix64(i);
            Rec {
                id: r >> 24,
                name: "abcdefghijklmnopqrstuvwx"[..(8 + i % 17) as usize].to_owned(),
                score: (r as i64) >> 32,
                kind: [Kind::Plain, Kind::Marked, Kind::Archived][(i % 3) as usize],
                tags: (0..i % 5).map(|k| mix64(i + k) >> 50).collect(),
            }
        })
        .collect()
}

pub fn codec(iters: u64, g: &mut Gate) -> Outcome {
    let recs = records();
    let mut h = FOLD_INIT;
    let mut size = 0;
    let t = g.start();
    for _ in 0..iters {
        let out = postcard::to_allocvec(&recs).unwrap();
        size = out.len();
        let back: Vec<Rec> = postcard::from_bytes(&out).unwrap();
        let mut sum = 0u64;
        for r in &back {
            sum = sum
                .wrapping_add(r.id)
                .wrapping_add(r.name.len() as u64)
                .wrapping_add(r.score as u64)
                .wrapping_add(r.kind as u64)
                .wrapping_add(r.tags.iter().sum());
        }
        fold(&mut h, back.len() as u64);
        fold(&mut h, sum);
    }
    g.stop(t);
    Outcome {
        bytes: iters * CODEC_N,
        checksum: h,
        extra: size as u64,
        ..Default::default()
    }
}
