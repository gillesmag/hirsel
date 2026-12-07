//! Atomic words at the scheduler checker's preemption points.
#![expect(
    clippy::unwrap_used,
    reason = "checker trace: installed before any traced access"
)]
use std::{
    panic::Location,
    sync::{OnceLock, atomic::Ordering},
};

type Point = fn(usize, &'static str, &'static Location<'static>);
type Note = fn(&dyn Fn() -> String);

struct Trace {
    point: Point,
    note: Note,
    shown: fn(u64) -> String,
    unit_name: fn(usize) -> String,
}
static TRACE: OnceLock<Trace> = OnceLock::new();

/// The schedule checker installs its trace operations before starting workers.
pub fn observe(point: Point, note: Note, shown: fn(u64) -> String, unit_name: fn(usize) -> String) {
    TRACE.get_or_init(|| Trace {
        point,
        note,
        shown,
        unit_name,
    });
}

pub(super) fn at_point(address: usize, op: &'static str, location: &'static Location<'static>) {
    if let Some(trace) = TRACE.get() {
        (trace.point)(address, op, location);
    }
}

pub(super) fn note(text: impl Fn() -> String) {
    if let Some(trace) = TRACE.get() {
        (trace.note)(&text);
    }
}

fn shown(value: u64) -> String {
    (TRACE.get().unwrap().shown)(value)
}

macro_rules! int_atomic {
    ($name:ident, $t:ty) => {
        #[repr(transparent)]
        pub struct $name(std::sync::atomic::$name);
        impl $name {
            pub const fn new(v: $t) -> Self {
                Self(std::sync::atomic::$name::new(v))
            }
            fn a(&self) -> usize {
                self as *const Self as usize
            }
            pub fn raw(&self) -> $t {
                self.0.load(Ordering::SeqCst)
            }
            #[track_caller]
            pub fn load(&self, o: Ordering) -> $t {
                at_point(self.a(), "load", Location::caller());
                let v = self.0.load(o);
                note(|| format!("{}", shown(v as u64)));
                v
            }
            #[track_caller]
            pub fn store(&self, v: $t, o: Ordering) {
                at_point(self.a(), "store", Location::caller());
                self.0.store(v, o);
                note(|| format!("{}", shown(v as u64)));
            }
            #[track_caller]
            pub fn swap(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "swap", Location::caller());
                let r = self.0.swap(v, o);
                note(|| format!("{} => {}", shown(r as u64), shown(v as u64)));
                r
            }
            #[track_caller]
            pub fn compare_exchange(
                &self,
                c: $t,
                n: $t,
                s: Ordering,
                f: Ordering,
            ) -> Result<$t, $t> {
                at_point(self.a(), "compare_exchange", Location::caller());
                let r = self.0.compare_exchange(c, n, s, f);
                note(|| format!("{c}=>{n}: {r:?}"));
                r
            }
            #[track_caller]
            pub fn fetch_update<F: FnMut($t) -> Option<$t>>(
                &self,
                s: Ordering,
                f: Ordering,
                g: F,
            ) -> Result<$t, $t> {
                at_point(self.a(), "fetch_update", Location::caller());
                let r = self.0.fetch_update(s, f, g);
                let now = self.0.load(Ordering::SeqCst);
                note(|| format!("{r:?} => {now}"));
                r
            }
            #[track_caller]
            pub fn try_update<F: FnMut($t) -> Option<$t>>(
                &self,
                s: Ordering,
                f: Ordering,
                g: F,
            ) -> Result<$t, $t> {
                at_point(self.a(), "try_update", Location::caller());
                let r = self.0.try_update(s, f, g);
                let now = self.0.load(Ordering::SeqCst);
                note(|| format!("{r:?} => {now}"));
                r
            }
            #[track_caller]
            pub fn fetch_add(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "fetch_add", Location::caller());
                let r = self.0.fetch_add(v, o);
                note(|| format!("{} +{}", shown(r as u64), shown(v as u64)));
                r
            }
            #[track_caller]
            pub fn fetch_sub(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "fetch_sub", Location::caller());
                let r = self.0.fetch_sub(v, o);
                note(|| format!("{} -{}", shown(r as u64), shown(v as u64)));
                r
            }
            #[track_caller]
            pub fn fetch_min(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "fetch_min", Location::caller());
                let r = self.0.fetch_min(v, o);
                note(|| format!("{} min {}", shown(r as u64), shown(v as u64)));
                r
            }
            #[track_caller]
            pub fn fetch_max(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "fetch_max", Location::caller());
                let r = self.0.fetch_max(v, o);
                note(|| format!("{} max {}", shown(r as u64), shown(v as u64)));
                r
            }
            #[track_caller]
            pub fn fetch_or(&self, v: $t, o: Ordering) -> $t {
                at_point(self.a(), "fetch_or", Location::caller());
                let r = self.0.fetch_or(v, o);
                note(|| format!("{} or {}", shown(r as u64), shown(v as u64)));
                r
            }
        }
    };
}
int_atomic!(AtomicU8, u8);
int_atomic!(AtomicU32, u32);
int_atomic!(AtomicU64, u64);
int_atomic!(AtomicUsize, usize);

#[repr(transparent)]
pub struct AtomicBool(std::sync::atomic::AtomicBool);
impl AtomicBool {
    pub const fn new(v: bool) -> Self {
        Self(std::sync::atomic::AtomicBool::new(v))
    }
    fn a(&self) -> usize {
        self as *const Self as usize
    }
    pub fn raw(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    #[track_caller]
    pub fn load(&self, o: Ordering) -> bool {
        at_point(self.a(), "load", Location::caller());
        let v = self.0.load(o);
        note(|| format!("{v}"));
        v
    }
    #[track_caller]
    pub fn store(&self, v: bool, o: Ordering) {
        at_point(self.a(), "store", Location::caller());
        self.0.store(v, o);
        note(|| format!("{v}"));
    }
    #[track_caller]
    pub fn swap(&self, v: bool, o: Ordering) -> bool {
        at_point(self.a(), "swap", Location::caller());
        let r = self.0.swap(v, o);
        note(|| format!("{r} => {v}"));
        r
    }
}

#[repr(transparent)]
pub struct AtomicPtr<T>(std::sync::atomic::AtomicPtr<T>);
impl<T> AtomicPtr<T> {
    pub const fn new(v: *mut T) -> Self {
        Self(std::sync::atomic::AtomicPtr::new(v))
    }
    fn a(&self) -> usize {
        self as *const Self as usize
    }
    pub fn raw(&self) -> *mut T {
        self.0.load(Ordering::SeqCst)
    }
    #[track_caller]
    pub fn load(&self, o: Ordering) -> *mut T {
        at_point(self.a(), "load", Location::caller());
        let v = self.0.load(o);
        note(|| (TRACE.get().unwrap().unit_name)(v as usize));
        v
    }
    #[track_caller]
    pub fn store(&self, v: *mut T, o: Ordering) {
        at_point(self.a(), "store", Location::caller());
        self.0.store(v, o);
        note(|| (TRACE.get().unwrap().unit_name)(v.addr()));
    }
    #[track_caller]
    pub fn swap(&self, v: *mut T, o: Ordering) -> *mut T {
        at_point(self.a(), "swap", Location::caller());
        let r = self.0.swap(v, o);
        note(|| {
            format!(
                "{} => {}",
                (TRACE.get().unwrap().unit_name)(r as usize),
                (TRACE.get().unwrap().unit_name)(v as usize)
            )
        });
        r
    }
    #[track_caller]
    pub fn compare_exchange(
        &self,
        c: *mut T,
        n: *mut T,
        s: Ordering,
        f: Ordering,
    ) -> Result<*mut T, *mut T> {
        at_point(self.a(), "compare_exchange", Location::caller());
        self.0.compare_exchange(c, n, s, f)
    }
}
