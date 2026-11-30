//! Row ordinals are private to one image (PKG §10). A package image numbers
//! each kind of row as the toolchain's rows, then its own, then the rows of
//! its children that it names. A reader of the image maps that numbering to
//! its own while it decodes, and the image's writer maps the other way while
//! it encodes, so no table code sees another image's ordinals.
//!
//! The encodings call the active relocation for every ordinal they pass. An
//! ordinal is a serde newtype struct named for its [`Kind`]: the id types
//! derive that, and a bare `u32` field takes one of the `with` modules below.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{cell::RefCell, io, sync::Arc};

macro_rules! kinds {
    ($($kind:ident $name:literal $module:ident,)+) => {
        /// One ordinal space of an image.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
        #[repr(u8)]
        pub enum Kind {
            $($kind,)+
        }
        impl Kind {
            pub const ALL: &[Kind] = &[$(Kind::$kind,)+];
            /// The serde newtype name its ordinals are written under.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Kind::$kind => $name,)+
                }
            }
            fn named(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Kind::$kind),)+
                    _ => None,
                }
            }
        }
        $(
            /// `#[serde(with)]` for a bare `u32` ordinal of this kind.
            pub mod $module {
                use super::*;
                pub fn serialize<S: Serializer>(ordinal: &u32, s: S) -> Result<S::Ok, S::Error> {
                    s.serialize_newtype_struct($name, ordinal)
                }
                pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
                    d.deserialize_newtype_struct($name, Ordinal)
                }
                /// `#[serde(with)]` for an optional ordinal of this kind.
                pub mod option {
                    use super::*;
                    #[derive(Serialize, Deserialize)]
                    struct Row(#[serde(with = "super")] u32);
                    pub fn serialize<S: Serializer>(
                        ordinal: &Option<u32>,
                        s: S,
                    ) -> Result<S::Ok, S::Error> {
                        ordinal.map(Row).serialize(s)
                    }
                    pub fn deserialize<'de, D: Deserializer<'de>>(
                        d: D,
                    ) -> Result<Option<u32>, D::Error> {
                        Ok(Option::<Row>::deserialize(d)?.map(|row| row.0))
                    }
                }
            }
        )+
    };
}
kinds! {
    Symbol "Symbol" symbol,
    Type "TyId" ty,
    Decl "DeclId" decl,
    Module "ModuleId" module,
    Package "PackageKey" package,
    Definition "DefinitionId" definition,
    Source "SourceId" source,
    Function "FunctionRow" function,
    Constant "ConstantRow" constant,
    ConstantPart "ConstantPartRow" constant_part,
    ConstantString "ConstantStringRow" constant_string,
    MemberName "MemberNameRow" member_name,
    Dependency "DependencyRow" dependency,
    File "FileRow" file,
}

struct Ordinal;
impl<'de> serde::de::Visitor<'de> for Ordinal {
    type Value = u32;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a row ordinal")
    }
    fn visit_u32<E>(self, ordinal: u32) -> Result<u32, E> {
        Ok(ordinal)
    }
    fn visit_u64<E: serde::de::Error>(self, ordinal: u64) -> Result<u32, E> {
        u32::try_from(ordinal).map_err(E::custom)
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<u32, D::Error> {
        u32::deserialize(d)
    }
}

/// One direction of an image's numbering: into it or out of it.
pub trait Relocate: Send + Sync {
    fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32>;
}

thread_local! {
    static ACTIVE: RefCell<Option<Arc<dyn Relocate>>> = const { RefCell::new(None) };
}

/// Run `f` with every ordinal it encodes or decodes on this thread passed
/// through `relocation`; `None` passes them unchanged. A record that holds no
/// ordinal of its image (a body record) is read under `None`.
pub fn with<R>(relocation: Option<Arc<dyn Relocate>>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<dyn Relocate>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            ACTIVE.with_borrow_mut(|active| *active = previous);
        }
    }
    let _restore = Restore(ACTIVE.with_borrow_mut(|active| std::mem::replace(active, relocation)));
    f()
}

/// The active relocation's answer for a newtype struct named `name`, if a
/// relocation is active and the name is an ordinal kind's.
#[inline]
pub(crate) fn relocated(
    name: &'static str,
    ordinal: impl FnOnce() -> io::Result<u32>,
) -> Option<io::Result<u32>> {
    // The borrow ends before the relocation runs: it may encode rows itself.
    let relocation = ACTIVE.with_borrow(|active| active.clone())?;
    let kind = Kind::named(name)?;
    Some(ordinal().and_then(|ordinal| relocation.ordinal(kind, ordinal)))
}

/// Whether any relocation is active: the encodings' one check per newtype.
#[inline(always)]
pub(crate) fn is_active() -> bool {
    ACTIVE.with_borrow(Option::is_some)
}

/// A reader's side of one kind: the image's ordinal to the reader's own.
#[derive(Clone, Debug, Default)]
pub struct Span {
    /// Rows both numberings share: the toolchain image's.
    pub shared: u32,
    /// The image's own rows, in the reader's numbering from `start`.
    pub own: u32,
    pub start: u32,
    /// The reader's ordinal of each row the image names in another image.
    pub imports: Vec<u32>,
}
impl Span {
    pub fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32> {
        // The greatest ordinal is a marker that names no row.
        let Some(local) = ordinal
            .checked_sub(self.shared)
            .filter(|_| ordinal != u32::MAX)
        else {
            return Ok(ordinal);
        };
        if local < self.own {
            return Ok(self.start + local);
        }
        match self.imports.get((local - self.own) as usize) {
            Some(&import) => Ok(import),
            // A row range ends one past its last row.
            None if local == self.own && self.imports.is_empty() => Ok(self.start + local),
            None => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "a package image names {} row {ordinal} outside its rows",
                    kind.name()
                ),
            )),
        }
    }
}
/// A reader's side of an image: one [`Span`] for each kind.
#[derive(Clone, Debug, Default)]
pub struct Spans(pub [Span; Kind::ALL.len()]);
impl Spans {
    pub fn span(&mut self, kind: Kind) -> &mut Span {
        &mut self.0[kind as usize]
    }
}
impl Relocate for Spans {
    fn ordinal(&self, kind: Kind, ordinal: u32) -> io::Result<u32> {
        self.0[kind as usize].ordinal(kind, ordinal)
    }
}
