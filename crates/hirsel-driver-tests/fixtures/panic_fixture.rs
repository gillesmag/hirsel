#[inline(always)]
fn panic_inline() {
    if std::hint::black_box(true) {
        panic!("offline symbolization fixture");
    }
}

fn main() {
    panic_inline();
    std::hint::black_box(42);
}
