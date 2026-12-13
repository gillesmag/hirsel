//! Destructor-free thread guard word; zero takes the fast path in `GlobalAlloc`.
use std::cell::Cell;

pub(crate) const MODE: u32 = 0b11;
const FRESH: u32 = 1 << 2;
const ORACLE: u32 = 1 << 3;
#[cfg(debug_assertions)]
const SECTION: u32 = 1 << 8;

thread_local! {
    static WORD: Cell<u32> = const { Cell::new(FRESH) };
}

/// `try_with` inlines to one thread-pointer load where `with` stays out of line.
#[inline(always)]
pub(crate) fn word() -> u32 {
    WORD.try_with(Cell::get).unwrap_or(FRESH)
}

fn update(f: impl FnOnce(u32) -> u32) {
    let _ = WORD.try_with(|word| word.set(f(word.get())));
}

#[inline(always)]
pub(crate) fn ready() -> u32 {
    let word = word();
    if word & FRESH == 0 {
        return word;
    }
    set_up(word)
}

#[cold]
#[inline(never)]
fn set_up(word: u32) -> u32 {
    crate::limit_once();
    let oracle = if crate::admission::oracle_on() {
        ORACLE
    } else {
        0
    };
    let word = word & !FRESH | oracle;
    update(|_| word);
    word
}

pub(crate) fn set_mode(mode: u32) {
    update(|word| word & !MODE | mode);
}

#[cfg(debug_assertions)]
pub(crate) fn section(open: bool) {
    update(|word| if open { word + SECTION } else { word - SECTION });
}

#[cfg(debug_assertions)]
pub(crate) fn sections_open(word: u32) -> bool {
    word >= SECTION
}
