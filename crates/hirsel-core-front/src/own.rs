#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Avail {
    Uninit,
    Live,
    Moved,
    Maybe,
}

pub(crate) fn join(a: Avail, b: Avail) -> Avail {
    use Avail::*;
    match (a, b) {
        (x, y) if x == y => x,
        (Uninit, Moved) | (Moved, Uninit) => Moved,
        _ => Maybe,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Origin {
    ViewParam,
    PatternView,
    MutParam,
    TakeParam,
    Let,
    LetMut,
}
impl Origin {
    pub(crate) fn writable(self) -> bool {
        matches!(self, Origin::MutParam | Origin::TakeParam | Origin::LetMut)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PStep {
    Field(u32),
    Column(u32),
    Payload,
    Index {
        collection: crate::types::TyId,
        index: hirsel_core_syntax::NodeId,
        value: Option<hirsel_core_ir::ValueId>,
    },
    Case(u32, u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Place {
    pub slot: u32,
    pub start: u32,
    pub len: u32,
}
impl Place {
    pub(crate) fn whole(slot: u32) -> Self {
        Place {
            slot,
            start: 0,
            len: 0,
        }
    }
}

pub(crate) fn overlap(steps: &[PStep], a: Place, b: Place) -> bool {
    if a.slot != b.slot {
        return false;
    }
    let sa = &steps[a.start as usize..(a.start + a.len) as usize];
    let sb = &steps[b.start as usize..(b.start + b.len) as usize];
    for (x, y) in sa.iter().zip(sb) {
        match (x, y) {
            (PStep::Field(i), PStep::Field(j)) if i != j => return false,
            (PStep::Field(_), PStep::Field(_)) => {}
            (PStep::Column(i), PStep::Column(j)) if i != j => return false,
            (PStep::Column(_), PStep::Column(_)) => {}
            (PStep::Case(c, i), PStep::Case(d, j)) if c == d && i != j => return false,
            (PStep::Case(c, _), PStep::Case(d, _)) if c == d => {}
            _ => return true,
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Extent {
    Temp,
    Block(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Hold {
    View(Extent),
    CallView(u32, u32),
    CallMut(u32, u32),
    Assign,
    Lent(u32),
    Released,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Freeze {
    pub place: Place,
    pub hold: Hold,
    pub storage: bool,
    pub site: hirsel_core_syntax::NodeId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Act {
    Read,
    Write,
}

pub(crate) fn breaks(hold: Hold, act: Act) -> Option<&'static str> {
    match (hold, act) {
        (Hold::Released, _) => None,
        (Hold::CallMut(..) | Hold::Lent(_), _) => Some("OWN-9"),
        (_, Act::Read) => None,
        (Hold::CallView(..), Act::Write) => Some("OWN-9"),
        (Hold::View(_), Act::Write) => Some("OWN-10"),
        (Hold::Assign, Act::Write) => Some("OWN-12"),
    }
}
