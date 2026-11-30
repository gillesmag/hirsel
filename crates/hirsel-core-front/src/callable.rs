//! What a callable type is besides its parameters and result: its representation
//! (LANG-13) and the marks its header writes after the result (LANG-8).

/// Callable representation and the owning environment's send promise (LANG-13).
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Callable {
    Plain,
    Own,
    OwnSend,
    Scoped,
    /// Scoped captures are transitively views (LANG-13); representation is unchanged.
    ScopedView,
}

/// What a callable's header says after its result: `waits` and `noalloc` (LANG-8).
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct Marks {
    pub waits: bool,
    pub noalloc: bool,
}

impl Marks {
    pub const NONE: Marks = Marks {
        waits: false,
        noalloc: false,
    };
    pub const WAITS: Marks = Marks {
        waits: true,
        noalloc: false,
    };

    /// The words as a header writes them, each after a space: " waits noalloc".
    pub fn words(self) -> &'static str {
        match (self.waits, self.noalloc) {
            (true, true) => " waits noalloc",
            (true, false) => " waits",
            (false, true) => " noalloc",
            (false, false) => "",
        }
    }

    /// A callable with these marks stands where `to` is expected: `waits` must be expected,
    /// and an expected `noalloc` must be promised (LANG-8).
    pub fn fits(self, to: Marks) -> bool {
        (!self.waits || to.waits) && (!to.noalloc || self.noalloc)
    }
}
