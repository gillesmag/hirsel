#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct TypeRef(pub u32);
impl TypeRef {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct FuncRef(pub u32);

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct SigRef(pub u32);
impl SigRef {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub struct PtRef(pub u32);
impl PtRef {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

pub trait RefVisit {
    fn ty(&mut self, ty: TypeRef);
    fn sig(&mut self, sig: SigRef);
    fn pointee(&mut self, pt: PtRef);
}

pub trait RefMap {
    fn ty(&mut self, ty: TypeRef) -> TypeRef;
    fn sig(&mut self, sig: SigRef) -> SigRef;
    fn pointee(&mut self, pt: PtRef) -> PtRef;
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash,
)]
pub enum Scalar {
    Bool,
    Char,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
}
impl Scalar {
    pub const ALL: [Scalar; 12] = [
        Scalar::Bool,
        Scalar::Char,
        Scalar::I8,
        Scalar::I16,
        Scalar::I32,
        Scalar::I64,
        Scalar::U8,
        Scalar::U16,
        Scalar::U32,
        Scalar::U64,
        Scalar::F32,
        Scalar::F64,
    ];
    pub const fn size(self) -> u64 {
        match self {
            Scalar::Bool | Scalar::I8 | Scalar::U8 => 1,
            Scalar::I16 | Scalar::U16 => 2,
            Scalar::Char | Scalar::I32 | Scalar::U32 | Scalar::F32 => 4,
            Scalar::I64 | Scalar::U64 | Scalar::F64 => 8,
        }
    }
    pub fn valid_bits(self, bits: u64) -> bool {
        match self {
            Self::Bool => bits <= 1,
            Self::Char => u32::try_from(bits).ok().and_then(char::from_u32).is_some(),
            _ => self.size() == 8 || bits < (1 << (8 * self.size())),
        }
    }
    pub const fn name(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::Char => "char",
            Scalar::I8 => "i8",
            Scalar::I16 => "i16",
            Scalar::I32 => "i32",
            Scalar::I64 => "i64",
            Scalar::U8 => "u8",
            Scalar::U16 => "u16",
            Scalar::U32 => "u32",
            Scalar::U64 => "u64",
            Scalar::F32 => "f32",
            Scalar::F64 => "f64",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd,
)]
pub enum Vector {
    I8x16,
    I16x8,
    I32x4,
    I64x2,
    U8x16,
    U16x8,
    U32x4,
    U64x2,
    I8x32,
    I16x16,
    I32x8,
    I64x4,
    U8x32,
    U16x16,
    U32x8,
    U64x4,
    F32x4,
    F32x8,
    F64x2,
    F64x4,
}
impl Vector {
    pub const ALL: [Self; 20] = [
        Self::I8x16,
        Self::I16x8,
        Self::I32x4,
        Self::I64x2,
        Self::U8x16,
        Self::U16x8,
        Self::U32x4,
        Self::U64x2,
        Self::I8x32,
        Self::I16x16,
        Self::I32x8,
        Self::I64x4,
        Self::U8x32,
        Self::U16x16,
        Self::U32x8,
        Self::U64x4,
        Self::F32x4,
        Self::F32x8,
        Self::F64x2,
        Self::F64x4,
    ];
    pub fn new(lane: Scalar, lanes: u64) -> Option<Self> {
        use Scalar::*;
        Some(match (lane, lanes) {
            (I8, 16) => Self::I8x16,
            (I16, 8) => Self::I16x8,
            (I32, 4) => Self::I32x4,
            (I64, 2) => Self::I64x2,
            (U8, 16) => Self::U8x16,
            (U16, 8) => Self::U16x8,
            (U32, 4) => Self::U32x4,
            (U64, 2) => Self::U64x2,
            (I8, 32) => Self::I8x32,
            (I16, 16) => Self::I16x16,
            (I32, 8) => Self::I32x8,
            (I64, 4) => Self::I64x4,
            (U8, 32) => Self::U8x32,
            (U16, 16) => Self::U16x16,
            (U32, 8) => Self::U32x8,
            (U64, 4) => Self::U64x4,
            (F32, 4) => Self::F32x4,
            (F32, 8) => Self::F32x8,
            (F64, 2) => Self::F64x2,
            (F64, 4) => Self::F64x4,
            _ => return None,
        })
    }

    pub const fn lane(self) -> Scalar {
        match self {
            Self::I8x16 | Self::I8x32 => Scalar::I8,
            Self::I16x8 | Self::I16x16 => Scalar::I16,
            Self::I32x4 | Self::I32x8 => Scalar::I32,
            Self::I64x2 | Self::I64x4 => Scalar::I64,
            Self::U8x16 | Self::U8x32 => Scalar::U8,
            Self::U16x8 | Self::U16x16 => Scalar::U16,
            Self::U32x4 | Self::U32x8 => Scalar::U32,
            Self::U64x2 | Self::U64x4 => Scalar::U64,
            Self::F32x4 | Self::F32x8 => Scalar::F32,
            Self::F64x2 | Self::F64x4 => Scalar::F64,
        }
    }

    pub const fn size(self) -> u64 {
        match self {
            Self::I8x16
            | Self::I16x8
            | Self::I32x4
            | Self::I64x2
            | Self::U8x16
            | Self::U16x8
            | Self::U32x4
            | Self::U64x2
            | Self::F32x4
            | Self::F64x2 => 16,
            _ => 32,
        }
    }

    pub fn float_mask(self) -> Option<Self> {
        let unsigned = match self.lane() {
            Scalar::F32 => Scalar::U32,
            Scalar::F64 => Scalar::U64,
            _ => return None,
        };
        Self::new(unsigned, self.lanes())
    }

    pub fn is_integer(self) -> bool {
        Ty::Scalar(self.lane()).int().is_some()
    }

    pub const fn lanes(self) -> u64 {
        self.size() / self.lane().size()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Ty {
    Scalar(Scalar),
    Ptr(PtRef),
    Vector(Vector),
}
impl Ty {
    pub fn int(self) -> Option<(bool, u32)> {
        match self {
            Ty::Scalar(s) => match s {
                Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64 => {
                    Some((true, s.size() as u32 * 8))
                }
                Scalar::U8 | Scalar::U16 | Scalar::U32 | Scalar::U64 => {
                    Some((false, s.size() as u32 * 8))
                }
                _ => None,
            },
            Ty::Ptr(_) | Ty::Vector(_) => None,
        }
    }
    pub fn is_float(self) -> bool {
        matches!(self, Ty::Scalar(Scalar::F32 | Scalar::F64))
    }
    pub const fn pointee(self) -> Option<PtRef> {
        match self {
            Ty::Ptr(pt) => Some(pt),
            _ => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Carried {
    Address,
    Value(Ty),
    Nothing,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Width {
    U16,
    U32,
    U64,
}
impl Width {
    pub const ALL: [Width; 3] = [Width::U16, Width::U32, Width::U64];
    pub const fn index(self) -> usize {
        match self {
            Width::U16 => 0,
            Width::U32 => 1,
            Width::U64 => 2,
        }
    }
    pub const fn bytes(self) -> u64 {
        match self {
            Width::U16 => 2,
            Width::U32 => 4,
            Width::U64 => 8,
        }
    }
    pub const fn max_blob(self) -> u64 {
        match self {
            Width::U16 => u16::MAX as u64,
            Width::U32 => u32::MAX as u64,
            Width::U64 => u64::MAX,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Handle {
    Task,
    Sender,
    Receiver,
    Latest,
    Client,
    Inbox,
    PostedPublisher,
    PostedReader,
    Capability,
    Causes,
    HostFile,
    Socket,
    Flow,
    Secret,
    Media,
    Held,
    Cores,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Repr {
    Own,
    Resource,
    Region,
    Compact(Width),
    Scoped,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum FieldTy {
    Scalar(Scalar),
    /// Aligned to its lane type, matching `Inline[T, n]`.
    Vector(Vector),
    Inline(TypeRef),
    Box(TypeRef),
    Seq(Box<FieldTy>),
    Columns(Box<FieldTy>),
    Rc(TypeRef),
    Arc(TypeRef),
    RegionRef(TypeRef),
    Array(Box<FieldTy>, u64),
    Fn(SigRef),
    OwnFn(SigRef),
    ScopedFn(SigRef),
    View(Box<FieldTy>),
    Handle(Handle),
    Map(Box<FieldTy>, Box<FieldTy>),
    Text,
    FixedSpan(Box<FieldTy>),
    SeqSpan(Box<FieldTy>),
    IndexedSpan(Box<FieldTy>),
    Link(TypeRef),
    Locator(Box<FieldTy>),
    /// Word 1 is doubled length or an odd payer token; word 2 is capacity.
    FrozenBytes,
    Shared(TypeRef),
    Dest,
    Writer,
    Code(SigRef),
    Ptr(PtRef),
    Descriptor(SigRef),
    CodeSlot(SigRef),
    Mut(Box<FieldTy>),
    BorrowMut(PtRef),
    SealedBuilder(Box<FieldTy>),
}

impl FieldTy {
    pub fn projection_type(&self, shapes: &[Row]) -> &Self {
        if let FieldTy::View(inner) | FieldTy::Mut(inner) = self
            && !matches!(&**inner, FieldTy::Inline(t) if shapes.get(t.index()).is_some_and(|s| matches!(s.repr, Repr::Compact(_))))
        {
            inner
        } else {
            self
        }
    }

    pub fn names_row(&self) -> bool {
        match self {
            FieldTy::Inline(_)
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Link(_) => true,
            FieldTy::Seq(ty)
            | FieldTy::Columns(ty)
            | FieldTy::Array(ty, _)
            | FieldTy::View(ty)
            | FieldTy::Mut(ty)
            | FieldTy::SealedBuilder(ty)
            | FieldTy::Locator(ty)
            | FieldTy::FixedSpan(ty)
            | FieldTy::SeqSpan(ty)
            | FieldTy::IndexedSpan(ty) => ty.names_row(),
            FieldTy::Map(k, v) => k.names_row() || v.names_row(),
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Fn(_)
            | FieldTy::OwnFn(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Code(_)
            | FieldTy::Ptr(_)
            | FieldTy::BorrowMut(_)
            | FieldTy::Descriptor(_)
            | FieldTy::CodeSlot(_)
            | FieldTy::Handle(_)
            | FieldTy::Text
            | FieldTy::FrozenBytes => false,
        }
    }
    pub fn names_sig(&self) -> bool {
        match self {
            FieldTy::Fn(_)
            | FieldTy::OwnFn(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Code(_)
            | FieldTy::Descriptor(_)
            | FieldTy::CodeSlot(_) => true,
            FieldTy::Seq(ty)
            | FieldTy::Columns(ty)
            | FieldTy::Array(ty, _)
            | FieldTy::View(ty)
            | FieldTy::Mut(ty)
            | FieldTy::SealedBuilder(ty)
            | FieldTy::Locator(ty)
            | FieldTy::FixedSpan(ty)
            | FieldTy::SeqSpan(ty)
            | FieldTy::IndexedSpan(ty) => ty.names_sig(),
            FieldTy::Map(k, v) => k.names_sig() || v.names_sig(),
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Inline(_)
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Link(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Ptr(_)
            | FieldTy::BorrowMut(_)
            | FieldTy::Handle(_)
            | FieldTy::Text
            | FieldTy::FrozenBytes => false,
        }
    }
    pub fn names_pointee(&self) -> bool {
        match self {
            FieldTy::Ptr(_) | FieldTy::BorrowMut(_) => true,
            FieldTy::Seq(ty)
            | FieldTy::Columns(ty)
            | FieldTy::Array(ty, _)
            | FieldTy::View(ty)
            | FieldTy::Mut(ty)
            | FieldTy::SealedBuilder(ty)
            | FieldTy::Locator(ty)
            | FieldTy::FixedSpan(ty)
            | FieldTy::SeqSpan(ty)
            | FieldTy::IndexedSpan(ty) => ty.names_pointee(),
            FieldTy::Map(k, v) => k.names_pointee() || v.names_pointee(),
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Inline(_)
            | FieldTy::Box(_)
            | FieldTy::Rc(_)
            | FieldTy::Arc(_)
            | FieldTy::Shared(_)
            | FieldTy::RegionRef(_)
            | FieldTy::Link(_)
            | FieldTy::Fn(_)
            | FieldTy::OwnFn(_)
            | FieldTy::ScopedFn(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Code(_)
            | FieldTy::Descriptor(_)
            | FieldTy::CodeSlot(_)
            | FieldTy::Handle(_)
            | FieldTy::Text
            | FieldTy::FrozenBytes => false,
        }
    }
    pub fn for_each_ref(&self, f: &mut impl RefVisit) {
        match self {
            FieldTy::Inline(id)
            | FieldTy::Box(id)
            | FieldTy::Rc(id)
            | FieldTy::Arc(id)
            | FieldTy::Shared(id)
            | FieldTy::RegionRef(id)
            | FieldTy::Link(id) => f.ty(*id),
            FieldTy::Fn(sig)
            | FieldTy::OwnFn(sig)
            | FieldTy::ScopedFn(sig)
            | FieldTy::Code(sig)
            | FieldTy::Descriptor(sig)
            | FieldTy::CodeSlot(sig) => f.sig(*sig),
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => f.pointee(*pt),
            FieldTy::Seq(ty)
            | FieldTy::Columns(ty)
            | FieldTy::Array(ty, _)
            | FieldTy::View(ty)
            | FieldTy::Mut(ty)
            | FieldTy::SealedBuilder(ty)
            | FieldTy::Locator(ty)
            | FieldTy::FixedSpan(ty)
            | FieldTy::SeqSpan(ty)
            | FieldTy::IndexedSpan(ty) => ty.for_each_ref(f),
            FieldTy::Map(k, v) => {
                k.for_each_ref(f);
                v.for_each_ref(f);
            }
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Handle(_)
            | FieldTy::Text
            | FieldTy::FrozenBytes => {}
        }
    }
    pub fn map_refs(&mut self, f: &mut impl RefMap) {
        match self {
            FieldTy::Inline(id)
            | FieldTy::Box(id)
            | FieldTy::Rc(id)
            | FieldTy::Arc(id)
            | FieldTy::Shared(id)
            | FieldTy::RegionRef(id)
            | FieldTy::Link(id) => *id = f.ty(*id),
            FieldTy::Fn(sig)
            | FieldTy::OwnFn(sig)
            | FieldTy::ScopedFn(sig)
            | FieldTy::Code(sig)
            | FieldTy::Descriptor(sig)
            | FieldTy::CodeSlot(sig) => *sig = f.sig(*sig),
            FieldTy::Ptr(pt) | FieldTy::BorrowMut(pt) => *pt = f.pointee(*pt),
            FieldTy::Seq(ty)
            | FieldTy::Columns(ty)
            | FieldTy::Array(ty, _)
            | FieldTy::View(ty)
            | FieldTy::Mut(ty)
            | FieldTy::SealedBuilder(ty)
            | FieldTy::Locator(ty)
            | FieldTy::FixedSpan(ty)
            | FieldTy::SeqSpan(ty)
            | FieldTy::IndexedSpan(ty) => ty.map_refs(f),
            FieldTy::Map(k, v) => {
                k.map_refs(f);
                v.map_refs(f);
            }
            FieldTy::Scalar(_)
            | FieldTy::Vector(_)
            | FieldTy::Dest
            | FieldTy::Writer
            | FieldTy::Handle(_)
            | FieldTy::Text
            | FieldTy::FrozenBytes => {}
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Field {
    pub name: String,
    pub ty: FieldTy,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Case {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Body {
    Record(Vec<Field>),
    Variant(Vec<Case>),
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Shape {
    pub name: String,
    pub presentation: crate::show::Presentation,
    pub repr: Repr,
    pub carried: Carried,
    pub body: Body,
    pub finalizer: Option<FuncRef>,
    /// `(ptr from, ptr to) -> (requested, available)`; returns `(0, 0)` on success or leaves `to` unchanged on refusal.
    pub clone: Option<FuncRef>,
    /// Reachable only via explicit codec calls, not merely by holding the row.
    pub codec: Option<FuncRef>,
    pub key_codec: Option<FuncRef>,
    pub grant: u64,
    pub send: bool,
    pub held: Option<FieldTy>,
}

pub type Row = std::sync::Arc<Shape>;

impl Shape {
    pub fn numbered(&self) -> bool {
        let names = |ty: &FieldTy| ty.names_row() || ty.names_sig() || ty.names_pointee();
        matches!(self.carried, Carried::Value(Ty::Ptr(_)))
            || self.finalizer.is_some()
            || self.clone.is_some()
            || self.codec.is_some()
            || self.key_codec.is_some()
            || self.held.as_ref().is_some_and(names)
            || match &self.body {
                Body::Record(fields) => fields.iter().any(|x| names(&x.ty)),
                Body::Variant(cases) => cases.iter().any(|c| c.fields.iter().any(|x| names(&x.ty))),
            }
    }
    pub fn names_sig(&self) -> bool {
        self.held.as_ref().is_some_and(FieldTy::names_sig)
            || match &self.body {
                Body::Record(fields) => fields.iter().any(|x| x.ty.names_sig()),
                Body::Variant(cases) => cases
                    .iter()
                    .any(|c| c.fields.iter().any(|x| x.ty.names_sig())),
            }
    }
    pub fn names_pointee(&self) -> bool {
        matches!(self.carried, Carried::Value(Ty::Ptr(_)))
            || self.held.as_ref().is_some_and(FieldTy::names_pointee)
            || match &self.body {
                Body::Record(fields) => fields.iter().any(|x| x.ty.names_pointee()),
                Body::Variant(cases) => cases
                    .iter()
                    .any(|c| c.fields.iter().any(|x| x.ty.names_pointee())),
            }
    }
    pub fn for_each_ref(&self, f: &mut impl RefVisit) {
        if let Carried::Value(Ty::Ptr(pt)) = self.carried {
            f.pointee(pt);
        }
        match &self.body {
            Body::Record(fields) => fields.iter().for_each(|x| x.ty.for_each_ref(f)),
            Body::Variant(cases) => cases
                .iter()
                .flat_map(|c| &c.fields)
                .for_each(|x| x.ty.for_each_ref(f)),
        }
        if let Some(held) = &self.held {
            held.for_each_ref(f);
        }
    }
    pub fn map_refs(&mut self, f: &mut impl RefMap) {
        if let Carried::Value(Ty::Ptr(pt)) = &mut self.carried {
            *pt = f.pointee(*pt);
        }
        match &mut self.body {
            Body::Record(fields) => fields.iter_mut().for_each(|x| x.ty.map_refs(f)),
            Body::Variant(cases) => cases
                .iter_mut()
                .flat_map(|c| &mut c.fields)
                .for_each(|x| x.ty.map_refs(f)),
        }
        if let Some(held) = &mut self.held {
            held.map_refs(f);
        }
    }
    pub fn fields(&self, case: Option<u32>) -> Option<&[Field]> {
        match (&self.body, case) {
            (Body::Record(fields), None) => Some(fields),
            (Body::Variant(cases), Some(c)) => cases.get(c as usize).map(|c| &c.fields[..]),
            _ => None,
        }
    }
}
