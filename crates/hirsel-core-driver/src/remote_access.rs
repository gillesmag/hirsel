//! What a check reaches of the remote cache: instance records and package
//! images, behind traits the remote implements.
use crate::Store;
use hirsel_core_ids::ContentHash;
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

/// The remote a build reads instance records from and offers them to.
pub trait InstanceRemote: Send + Sync {
    /// The payload of the instance record under `key` a trusted builder
    /// has, kept in `store` or received into it.
    fn instance_record(&self, store: &Store, key: ContentHash) -> io::Result<Option<Vec<u8>>>;
    /// Offer the instance published in `store` under `key`.
    fn offer_instance(&self, store: &Store, key: ContentHash);
}

/// The remote a build or test request receives package images from and
/// offers the images it checks to.
pub trait ImageRemote: Sync {
    /// The store received images and their pages are kept in.
    fn image_store(&self) -> io::Result<Store>;
    /// The package image record under `key` a trusted checker signed.
    fn package_image(&self, store: &Store, key: ContentHash) -> io::Result<Option<ImageOffer>>;
    /// Receive `offer`'s pages into the image directory `image`.
    fn receive_image(&self, store: &Store, offer: &ImageOffer, image: &Path) -> io::Result<()>;
    /// Record that this session's results rest on images from `builders`.
    fn rests_on(&self, builders: &[ContentHash]);
    /// Offer the image this host checked at `image`, under `key`, naming
    /// the builders of the received images its check rested on.
    fn offer_image(&self, image: &Path, key: ContentHash, contributors: Vec<ContentHash>);
}

/// A package image record a trusted checker signed: its root and the
/// builders it rests on, the signer and every contributor, sorted.
pub struct ImageOffer {
    pub(crate) signer: ContentHash,
    pub root: ContentHash,
    pub builders: Vec<ContentHash>,
    pub(crate) pages: Vec<(String, ContentHash)>,
}

/// The remote keys a result rests on: the `trusted` builders whose records
/// it used, the `trusted_checkers` whose package images it used and the
/// `trusted_testers` that sealed it. A result is served only while every one
/// is still listed in its own list, each tester at the result's tier or
/// above.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Basis {
    pub(crate) builders: BTreeSet<ContentHash>,
    pub(crate) checkers: BTreeSet<ContentHash>,
    pub(crate) testers: BTreeSet<ContentHash>,
}

impl Basis {
    pub fn is_empty(&self) -> bool {
        self.builders.is_empty() && self.checkers.is_empty() && self.testers.is_empty()
    }
    /// Every key, in order, as a link key is bound over them.
    pub(crate) fn ids(&self) -> BTreeSet<ContentHash> {
        self.builders.union(&self.checkers).copied().collect()
    }
}

/// The remote a request record's value rests on.
pub trait RecordRemote: Send + Sync {
    /// The remote keys this session's results rested on so far.
    fn basis(&self) -> Basis;
    /// Whether every key of `basis` is one this session still trusts.
    fn trusts_local(&self, basis: &Basis) -> bool;
}

/// A recorded build's executable, read back from its link slot.
pub trait RecordedImage: Send + Sync {
    /// Write the executable to `output`; its detached debug file, if any.
    fn deliver(&self, output: &Path) -> io::Result<Option<PathBuf>>;
}
