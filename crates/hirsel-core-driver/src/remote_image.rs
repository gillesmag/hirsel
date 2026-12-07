//! Package images on the remote (PKG L50): a record under the image key in
//! a checker's own namespace, whose payload is the root, the contributors
//! and each page's path and SHA-256, the pages travelling as blobs. Only
//! `trusted_checkers` admit one.
use super::upload::{Offer, Unit, owned, put};
use super::{Kind, Remote, depot::Depot};
use crate::store::{Bare, Store, hpack, kind};
use hirsel_core_ids::ContentHash;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// A package image record's payload.
#[derive(serde::Serialize, serde::Deserialize)]
struct ImageRecord {
    root: ContentHash,
    contributors: Vec<ContentHash>,
    /// Each page's path in the image and its blob.
    pages: Vec<(String, ContentHash)>,
}

impl ImageRecord {
    fn checked(remote: &Remote, payload: &[u8]) -> Option<Self> {
        let record = crate::decode::<Self>(payload)?;
        if !remote.trusts_checkers(&record.contributors)
            || !record.pages.iter().all(|(page, _)| page_name(page))
        {
            return None;
        }
        let paths: std::collections::BTreeSet<&Path> = record
            .pages
            .iter()
            .map(|(page, _)| Path::new(page))
            .collect();
        if paths.len() != record.pages.len()
            || paths
                .iter()
                .any(|page| page.ancestors().skip(1).any(|dir| paths.contains(dir)))
        {
            return None;
        }
        Some(record)
    }
}

/// Admit an image's signer and contributors before receiving its pages or caching its record.
pub(super) fn pages(remote: &Remote, payload: &[u8]) -> Option<Vec<(String, ContentHash)>> {
    Some(ImageRecord::checked(remote, payload)?.pages)
}

/// A package image record a trusted checker signed: its root and the
/// builders it rests on, the signer and every contributor, sorted.
pub(crate) struct ImageOffer {
    signer: ContentHash,
    pub root: ContentHash,
    pub builders: Vec<ContentHash>,
    pages: Vec<(String, ContentHash)>,
}

impl Remote {
    pub(crate) fn image_store(&self) -> io::Result<Store> {
        Store::cas(&self.cache)
    }

    /// The package image record under `key` of a key in `trusted_checkers`,
    /// every contributor of which is in it too, kept in `store` with its
    /// pages or received. A key in `trusted` alone grants nothing.
    pub(crate) fn package_image(
        &self,
        store: &Store,
        key: ContentHash,
    ) -> io::Result<Option<ImageOffer>> {
        let Some((checker, payload)) = self.record(store, Kind::Image, key)? else {
            return Ok(None);
        };
        let Some(record) = ImageRecord::checked(self, &payload) else {
            return Ok(None);
        };
        let mut builders = record.contributors;
        builders.push(checker.id);
        builders.sort();
        builders.dedup();
        Ok(Some(ImageOffer {
            signer: checker.id,
            root: record.root,
            builders,
            pages: record.pages,
        }))
    }

    /// Publish `offer`'s pages as a new image directory, if every page checks.
    /// An existing directory is left alone; the caller still has to open it.
    pub(crate) fn receive_image(
        &self,
        store: &Store,
        offer: &ImageOffer,
        image: &Path,
    ) -> io::Result<()> {
        let parent = image.parent().expect("an image directory has a parent");
        fs::create_dir_all(parent)?;
        let staging = tempfile::tempdir_in(parent)?;
        let store = store.clone().origin(offer.signer);
        for (page, address) in &offer.pages {
            let target = staging.path().join(page);
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)?;
            }
            let Some(bytes) = store.entry(kind::BLOB, *address)? else {
                return Ok(());
            };
            if Bare::of(&bytes).address != *address {
                return Ok(());
            }
            fs::write(&target, &*bytes)?;
        }
        match hirsel_durable_publish::durable_publish_new(staging.path(), image) {
            Ok(()) => {
                let _pin = crate::store::collect::pin(image)?;
                crate::store::collect::commit_entry(image)
            }
            // A receiver or local producer already occupies the key. Don't
            // swallow other errors, including a sync failure after rename.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Whether every one of `builders` is in `trusted_checkers`.
    pub(crate) fn trusts_checkers(&self, builders: &[ContentHash]) -> bool {
        builders
            .iter()
            .all(|builder| self.checkers.iter().any(|c| c.id == *builder))
    }

    /// Record that this session's results rest on `builders`' images, so a
    /// link over them is keyed apart (`bind`).
    pub(crate) fn rests_on(&self, builders: &[ContentHash]) {
        (self.used.lock().unwrap().checkers).extend(builders.iter().copied());
    }

    /// Upload the package image this host's checker produced at `image`,
    /// under `key`, naming `contributors`: the builders of the received
    /// images its check rested on.
    pub(crate) fn offer_image(
        &self,
        image: &Path,
        key: ContentHash,
        contributors: Vec<ContentHash>,
    ) {
        self.send(Offer::Image(image.to_owned(), key, contributors));
    }

    /// The image at `image` as entries to write: the pages the signer's
    /// packs in `depot` do not hold, then its record.
    pub(super) fn image_unit(
        &self,
        depot: &Depot,
        image: &Path,
        key: ContentHash,
        contributors: Vec<ContentHash>,
    ) -> Option<Unit> {
        let builder = &self.signer.as_ref()?.builder;
        let local = |origin: &[u8; 32]| *origin == hpack::LOCAL;
        if depot.holds(builder, kind::RECORD, key, local) {
            return None;
        }
        let root = Store::image(image).ok()?.selection("image-root").ok()??;
        let mut paths = Vec::new();
        image_pages(image, image, &mut paths).ok()?;
        paths.sort();
        let mut sizes = Vec::with_capacity(paths.len() + 1);
        let mut puts = Vec::new();
        let mut pages = Vec::with_capacity(paths.len());
        for path in paths {
            let len = fs::symlink_metadata(image.join(&path)).ok()?.len();
            if len > self.policy.blob_bytes {
                return None;
            }
            let bytes = fs::read(image.join(&path)).ok()?;
            let address = Bare::of(&bytes).address;
            sizes.push((kind::BLOB, bytes.len() as u64));
            pages.push((path.to_str()?.to_owned(), address));
            if !depot.holds(builder, kind::BLOB, address, |_| true) {
                puts.push(put(kind::BLOB, address, hpack::LOCAL, owned(bytes)));
            }
        }
        let record = ImageRecord {
            root,
            contributors,
            pages,
        };
        let payload = crate::encode(&record).ok()?;
        sizes.push((kind::RECORD, payload.len() as u64));
        if !self.policy.allows(sizes) {
            return None;
        }
        puts.push(put(kind::RECORD, key, hpack::LOCAL, owned(payload)));
        Some(Unit { whole: false, puts })
    }
}

/// Each file of the image at `root` below `dir`, by its path in the image;
/// a store's `tmp/` holds no page.
fn image_pages(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if dir == root && entry.file_name() == "tmp" {
                continue;
            }
            image_pages(root, &path, out)?;
        } else if kind.is_file() {
            out.push(path.strip_prefix(root).expect("below the image").to_owned());
        }
    }
    Ok(())
}

/// Whether `page` names a file inside an image: relative, with plain
/// components only.
fn page_name(page: &str) -> bool {
    !page.is_empty()
        && page.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        })
}
