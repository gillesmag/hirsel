use super::{PlaceTy, PtId, Ty, TypeId};

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Param {
    Value(Ty),
    Address { place: PlaceTy, loan: Loan },
    Own(PtId),
    Borrow { pt: PtId, loan: Loan },
}

impl Param {
    pub const fn value(self) -> Option<Ty> {
        match self {
            Self::Value(t) => Some(t),
            Self::Own(pt) | Self::Borrow { pt, .. } => Some(Ty::Ptr(pt)),
            Self::Address { .. } => None,
        }
    }
    pub fn word(self, place: impl FnOnce(PlaceTy) -> Ty) -> Ty {
        match self {
            Self::Value(t) => t,
            Self::Own(pt) | Self::Borrow { pt, .. } => Ty::Ptr(pt),
            Self::Address { place: p, .. } => place(p),
        }
    }
    pub const fn carried(t: Ty) -> Self {
        match t {
            Ty::Ptr(pt) => Self::Own(pt),
            t => Self::Value(t),
        }
    }
    pub const fn pointee(self) -> Option<PtId> {
        match self {
            Self::Value(Ty::Ptr(pt))
            | Self::Own(pt)
            | Self::Borrow { pt, .. }
            | Self::Address {
                place: PlaceTy::Value(Ty::Ptr(pt)),
                ..
            } => Some(pt),
            _ => None,
        }
    }
    pub fn pointee_mut(&mut self) -> Option<&mut PtId> {
        match self {
            Self::Value(Ty::Ptr(pt))
            | Self::Own(pt)
            | Self::Borrow { pt, .. }
            | Self::Address {
                place: PlaceTy::Value(Ty::Ptr(pt)),
                ..
            } => Some(pt),
            _ => None,
        }
    }
    pub const fn row(self) -> Option<TypeId> {
        match self {
            Self::Address {
                place: PlaceTy::Declared(t),
                ..
            } => Some(t),
            _ => None,
        }
    }
    pub fn row_mut(&mut self) -> Option<&mut TypeId> {
        match self {
            Self::Address {
                place: PlaceTy::Declared(t),
                ..
            } => Some(t),
            _ => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Result_ {
    Value(Ty),
    Own(PtId),
    Borrow(PtId),
}

impl Result_ {
    pub const fn ty(self) -> Ty {
        match self {
            Self::Value(t) => t,
            Self::Own(pt) | Self::Borrow(pt) => Ty::Ptr(pt),
        }
    }
    pub const fn carried(t: Ty) -> Self {
        match t {
            Ty::Ptr(pt) => Self::Own(pt),
            t => Self::Value(t),
        }
    }
    pub const fn pt(self) -> Option<PtId> {
        match self {
            Self::Own(pt) | Self::Borrow(pt) => Some(pt),
            Self::Value(_) => None,
        }
    }
    pub fn pt_mut(&mut self) -> Option<&mut PtId> {
        match self {
            Self::Own(pt) | Self::Borrow(pt) => Some(pt),
            Self::Value(_) => None,
        }
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct Kept {
    pub into: Held,
    pub from: KeptFrom,
    pub fields: Vec<u32>,
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub enum KeptFrom {
    Place(u32),
    Region(u32),
    RegionOf(u32),
}

impl KeptFrom {
    pub fn parameter(self) -> u32 {
        match self {
            Self::Place(k) | Self::Region(k) | Self::RegionOf(k) => k,
        }
    }

    pub fn remap(self, map: impl FnOnce(u32) -> Option<u32>) -> Option<Self> {
        let parameter = map(self.parameter())?;
        Some(match self {
            Self::Place(_) => Self::Place(parameter),
            Self::Region(_) => Self::Region(parameter),
            Self::RegionOf(_) => Self::RegionOf(parameter),
        })
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub enum Held {
    Result,
    Param(u32),
    Input(u32),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Loan {
    Mut,
    View,
    Take,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Signature {
    pub params: Vec<Param>,
    pub results: Vec<Result_>,
    pub dest: Option<TypeId>,
    pub anchors: Vec<Kept>,
    pub never: bool,
}

impl Signature {
    pub fn new(params: Vec<Param>, results: Vec<Result_>, dest: Option<TypeId>) -> Self {
        let (anchors, never) = (vec![], false);
        Signature {
            params,
            results,
            dest,
            anchors,
            never,
        }
    }
    pub fn result_keeps(&self, j: usize) -> bool {
        u32::try_from(j).is_ok_and(|from| {
            self.anchors.contains(&Kept {
                fields: vec![],
                into: Held::Result,
                from: KeptFrom::Place(from),
            })
        })
    }
    pub fn result_anchors(&self) -> impl Iterator<Item = u32> + '_ {
        self.anchors.iter().filter_map(|k| match (k.into, k.from) {
            (Held::Result, KeptFrom::Place(j)) => Some(j),
            _ => None,
        })
    }
    pub fn returns_pointer(&self) -> bool {
        self.results.iter().any(|r| r.pt().is_some())
    }
    pub fn has_vectors(&self) -> bool {
        self.results
            .iter()
            .any(|r| matches!(r, Result_::Value(Ty::Vector(_))))
            || self.params.iter().any(|p| {
                matches!(
                    p,
                    Param::Value(Ty::Vector(_))
                        | Param::Address {
                            place: PlaceTy::Value(Ty::Vector(_)),
                            ..
                        },
                )
            })
    }
}
