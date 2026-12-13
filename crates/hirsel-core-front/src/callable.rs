#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Callable {
    Plain,
    Own,
    OwnSend,
    Scoped,
    ScopedView,
}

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

    pub fn words(self) -> &'static str {
        match (self.waits, self.noalloc) {
            (true, true) => " waits noalloc",
            (true, false) => " waits",
            (false, true) => " noalloc",
            (false, false) => "",
        }
    }

    pub fn fits(self, to: Marks) -> bool {
        (!self.waits || to.waits) && (!to.noalloc || self.noalloc)
    }
}
