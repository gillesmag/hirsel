use hirsel_core_ids::{ContentHash, sha256::Sha256Writer};
use sha2::{Digest, Sha256};
use std::io::{self, Write};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ObjectKind {
    Body,
    Annex,
    Group,
    Recipe,
    ForeignArchive,
    /// A computed constant's value (PROG-10).
    Value,
}

impl ObjectKind {
    /// The kind's code in a pack row.
    pub fn code(self) -> u8 {
        match self {
            Self::Body => 0,
            Self::Annex => 1,
            Self::Group => 2,
            Self::Recipe => 3,
            Self::ForeignArchive => 4,
            Self::Value => 5,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => Self::Body,
            1 => Self::Annex,
            2 => Self::Group,
            3 => Self::Recipe,
            4 => Self::ForeignArchive,
            5 => Self::Value,
            _ => return None,
        })
    }

    fn domain(self) -> Option<&'static str> {
        Some(match self {
            Self::Body => hirsel_core_ir::normal::BODY_HASH_DOMAIN,
            Self::Annex => hirsel_core_ir::normal::ANNEX_HASH_DOMAIN,
            Self::Group => hirsel_core_ir::address::GROUP_HASH_DOMAIN,
            Self::Recipe => hirsel_core_ir::release_recipe::HASH_DOMAIN,
            Self::Value => hirsel_core_ir::static_data::VALUE_OBJECT_DOMAIN,
            Self::ForeignArchive => return None,
        })
    }

    pub fn hash(self, bytes: &[u8]) -> ContentHash {
        match self.domain() {
            Some(domain) => ContentHash::of_parts(domain, [bytes]),
            None => ContentHash(Sha256::digest(bytes).into()),
        }
    }

    pub fn hash_stream(
        self,
        length: u64,
        emit: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<ContentHash> {
        match self.domain() {
            Some(domain) => ContentHash::of_stream(domain, length, emit),
            None => {
                let mut hash = Sha256Writer::default();
                emit(&mut hash)?;
                Ok(ContentHash(hash.finish()))
            }
        }
    }
}
