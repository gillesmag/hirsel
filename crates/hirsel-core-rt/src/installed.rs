//! A resource whose constructor supplies its concrete destructor. A common
//! owner can release an optional resource without linking its implementation.
use std::{
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
};

pub(crate) struct Installed<T> {
    value: ManuallyDrop<T>,
    release: fn(&mut ManuallyDrop<T>),
}

impl<T> Installed<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value: ManuallyDrop::new(value),
            release: |value| {
                // SAFETY: Drop calls this once, with exclusive access to the live value.
                unsafe { ManuallyDrop::drop(value) }
            },
        }
    }
}

impl<T> Deref for Installed<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<T> DerefMut for Installed<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}
impl<T> Drop for Installed<T> {
    fn drop(&mut self) {
        (self.release)(&mut self.value);
    }
}
