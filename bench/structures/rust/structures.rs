//! Safe-Rust twin of the Hirsel Structures drivers (bench/structures/hirsel).
//! Same structures, same workloads, same checksum and verify folds; no unsafe.
//!
//! usage: structures <structure> <case> <n> <gate-path|free>
//! Each timed region prints READY, waits for one gate byte, runs, prints
//! `DONE <ns>` and waits for one more byte. The last line is
//! `RESULT <ops> <checksum> <verify>`, or `LAYOUT <bytes> <entries>` for `layout`.
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::time::Instant;

// ---------------------------------------------------------------- support

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D049BB133111EB);
    x ^ (x >> 31)
}
fn key_at(i: u64) -> i64 {
    mix64(i) as i64
}
fn val_of(k: i64) -> i64 {
    (mix64(k as u64 ^ 0xA5A5A5A5A5A5A5A5) | 1) as i64
}
fn rnd(salt: u64, j: u64) -> u64 {
    mix64(mix64(salt).wrapping_add(j))
}
const FOLD_INIT: u64 = 0xCBF29CE484222325;
fn fold(h: &mut u64, x: u64) {
    *h = (*h ^ x).wrapping_mul(0x100000001B3);
}

struct Gate(Option<std::fs::File>);

impl Gate {
    fn wait(&mut self) {
        if let Some(f) = self.0.as_mut() {
            let mut b = [0u8];
            f.read_exact(&mut b).unwrap();
        }
    }
    /// One timed region: counters run only between the two gate bytes.
    fn timed<R>(&mut self, op: impl FnOnce() -> R) -> (R, u64) {
        if self.0.is_some() {
            println!("READY");
            std::io::stdout().flush().unwrap();
        }
        self.wait();
        let t0 = Instant::now();
        let r = op();
        let ns = t0.elapsed().as_nanos() as u64;
        if self.0.is_some() {
            println!("DONE {ns}");
            std::io::stdout().flush().unwrap();
        }
        self.wait();
        (r, ns)
    }
}

struct Outcome {
    ops: u64,
    checksum: u64,
    verify: u64,
}

mod btree;
mod hashmap;
mod heap;
mod radix;
mod unionfind;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (structure, case) = (args[0].as_str(), args[1].as_str());
    let n: u64 = args[2].parse().unwrap();
    assert!(n >= 1);
    let mut g = Gate(if args[3] == "free" { None } else { Some(std::fs::File::open(&args[3]).unwrap()) });
    if case == "layout" {
        let (bytes, entries) = match structure {
            "hashmap" => hashmap::layout(n),
            "heap" => heap::layout(n),
            "unionfind" => unionfind::layout(n),
            "btree" => btree::layout(n),
            "radix" => radix::layout(n),
            _ => panic!("unknown structure"),
        };
        println!("LAYOUT {bytes} {entries}");
        return;
    }
    let o = match (structure, case) {
        ("hashmap", "get_hit") => hashmap::get(n, true, &mut g),
        ("hashmap", "get_miss") => hashmap::get(n, false, &mut g),
        ("hashmap", "insert") => hashmap::insert(n, &mut g),
        ("hashmap", "mixed") => hashmap::mixed(n, &mut g),
        ("hashmap", "churn") => hashmap::churn(n, &mut g),
        ("heap", "hold") => heap::hold(n, false, &mut g),
        ("heap", "replace") => heap::hold(n, true, &mut g),
        ("heap", "push_random") => heap::push_random(n, &mut g),
        ("heap", "pop_all") => heap::pop_all(n, &mut g),
        ("heap", "merge") => heap::merge(n, &mut g),
        ("unionfind", "find_deep") => unionfind::find_deep(n, &mut g),
        ("unionfind", "random_unions") => unionfind::random_unions(n, &mut g),
        ("unionfind", "percolation") => unionfind::percolation(n, &mut g),
        ("unionfind", "kruskal_small") => unionfind::kruskal_small(n, &mut g),
        ("unionfind", "mixed_small") => unionfind::mixed_small(n, &mut g),
        ("btree", "get_hit") => btree::get_hit(n, &mut g),
        ("btree", "insert_random") => btree::insert_random(n, &mut g),
        ("btree", "range_short") => btree::range_short(n, &mut g),
        ("btree", "delete_random") => btree::delete_random(n, &mut g),
        ("btree", "mixed") => btree::mixed(n, &mut g),
        ("radix", case) => radix::run(case, n, &mut g),
        _ => panic!("unknown case"),
    };
    println!("RESULT {} {} {}", o.ops, o.checksum, o.verify);
}
