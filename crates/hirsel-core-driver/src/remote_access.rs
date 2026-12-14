//! What a check reaches of the remote cache: instance records and package
//! images, behind traits the remote implements.
use crate::Store;
use hirsel_core_ids::ContentHash;
use std::io;
use std::path::Path;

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
