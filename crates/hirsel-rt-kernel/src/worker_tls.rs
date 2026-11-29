//! Worker-local bindings accessed by unit stacks that can migrate.
use std::cell::Cell;

/// mc-units-untied: a thread-local Cell whose every access computes the slot
/// address inside a call that is never inlined, so no per-thread address
/// computed before a unit moves to another worker is used after it. Each
/// static has its own key type, so each gets its own accessors with a direct
/// thread-local read (no shared accessor called through `LocalKey`).
pub trait MovedKey: 'static {
    type T: 'static;
    fn key() -> &'static std::thread::LocalKey<Cell<Self::T>>;
}
pub struct Moved<K>(pub std::marker::PhantomData<K>);
impl<K: MovedKey<T: Copy>> Moved<K> {
    #[inline(never)]
    pub fn get(&'static self) -> K::T {
        K::key().get()
    }
    /// A read on code that cannot cross a stack switch before using it.
    #[inline(always)]
    pub fn get_here(&'static self) -> K::T {
        K::key().get()
    }
}
impl<K: MovedKey> Moved<K> {
    #[inline(never)]
    pub fn set(&'static self, v: K::T) {
        K::key().set(v)
    }
    #[inline(never)]
    pub fn replace(&'static self, v: K::T) -> K::T {
        K::key().replace(v)
    }
    /// `set` and `replace` on code that cannot cross a stack switch
    /// between computing the slot and writing it.
    #[inline(always)]
    pub fn set_here(&'static self, v: K::T) {
        K::key().set(v)
    }
    #[inline(always)]
    pub fn replace_here(&'static self, v: K::T) -> K::T {
        K::key().replace(v)
    }
}
impl<K: MovedKey<T: Default>> Moved<K> {
    #[inline(never)]
    pub fn take(&'static self) -> K::T {
        K::key().take()
    }
}
#[macro_export]
macro_rules! moved_tls {
    (pub(crate) static $name:ident: $t:ty = $init:expr;) => {
        $crate::moved_tls!(@ (pub(crate)) (pub(crate)) $name: $t = $init);
    };
    (static $name:ident: $t:ty = $init:expr;) => {
        $crate::moved_tls!(@ () (pub(super)) $name: $t = $init);
    };
    (@ ($($vis:tt)*) ($($key:tt)*) $name:ident: $t:ty = $init:expr) => {
        #[allow(non_snake_case)]
        $($vis)* mod $name {
            #[allow(unused_imports)]
            use super::*;
            thread_local! { static INNER: std::cell::Cell<$t> = const { std::cell::Cell::new($init) }; }
            $($key)* struct Key;
            impl $crate::worker_tls::MovedKey for Key {
                type T = $t;
                #[inline(always)]
                fn key() -> &'static std::thread::LocalKey<std::cell::Cell<$t>> {
                    &INNER
                }
            }
        }
        $($vis)* static $name: $crate::worker_tls::Moved<$name::Key> = $crate::worker_tls::Moved(std::marker::PhantomData);
    };
}
