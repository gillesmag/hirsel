//! A `cross` value's descriptor.

/// The owner and padding rows of a `cross` type, as the emitter writes them.
/// Owner rows are `[offset, kind, element bytes, element logical size]`. `at` and `len` are
/// the span of the value a recorder writes: a task entry's `x` inside its
/// wrapped input, else the whole value.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Cross {
    pub bytes: u64,
    pub owners: *const [u64; 4],
    pub count: u64,
    pub at: u64,
    pub len: u64,
}

impl Cross {
    pub fn owners(&self) -> &[[u64; 4]] {
        if self.count == 0 {
            return &[];
        }
        // SAFETY: the emitter's descriptor holds `count` rows for this call.
        unsafe { std::slice::from_raw_parts(self.owners, self.count as usize) }
    }

    pub fn owned(&self) -> Vec<[u64; 4]> {
        self.owners().to_vec()
    }

    /// The same descriptor: equal words and equal owner rows.
    pub fn same(&self, other: &Cross) -> bool {
        (self.bytes, self.count, self.at, self.len)
            == (other.bytes, other.count, other.at, other.len)
            && self.owners() == other.owners()
    }
}
