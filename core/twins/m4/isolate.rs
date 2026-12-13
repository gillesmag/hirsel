use std::hint::black_box;
use std::panic::{self, AssertUnwindSafe};

fn main() {
    let n: u64 = std::env::args()
        .nth(1)
        .expect("usage: m4-isolate N")
        .parse()
        .unwrap();
    panic::set_hook(Box::new(|_| {}));
    let table: Vec<u64> = (0..1000).collect();
    let mut failed = 0u64;
    for i in 0..n {
        let at = black_box(1000 + (i % 7) as usize);
        let caught = panic::catch_unwind(AssertUnwindSafe(|| {
            let scratch = black_box(vec![i; 4]);
            table[at] + scratch[0]
        }));
        match caught {
            Err(_) => failed += 1,
            Ok(v) => panic!("index {at} of 1000 returned {v}"),
        }
    }
    assert_eq!(failed, n);
    println!("{failed} {}", table.iter().sum::<u64>());
}
