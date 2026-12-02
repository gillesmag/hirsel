//! Package images on the remote (PKG L50): a `Kind::PackageImage` record
//! under the image key, whose payload is the root and the contributors and
//! whose blobs are the pages. Only `trusted_checkers` admit one.
use super::signed::{Kind, Signed};
use super::{BlobIo, Offer, Remote, digest_copy};
use crate::store::Store;
use hirsel_core_ids::ContentHash;
use std::fs::{self, File};
use std::io::{self, Seek};
use std::path::Path;

/// A package image record's payload: the image root, the contributors and,
/// for each blob in the record's order, the page's path in the image.
#[derive(serde::Serialize, serde::Deserialize)]
struct ImageRecord {
    root: ContentHash,
    contributors: Vec<ContentHash>,
    pages: Vec<String>,
}

/// A package image record a trusted checker signed: its root and the
/// builders it rests on, the signer and every contributor, sorted.
pub(crate) struct ImageOffer {
    pub root: ContentHash,
    pub builders: Vec<ContentHash>,
    signed: Signed,
    pages: Vec<String>,
}

impl Remote {
    /// The package image record under `key` that a key in
    /// `trusted_checkers` signed, every contributor of which is in it too,
    /// kept in `store` or received. A key in `trusted` alone grants nothing.
    pub(crate) fn package_image(
        &self,
        store: &Store,
        key: ContentHash,
    ) -> io::Result<Option<ImageOffer>> {
        self.first(
            &self.checkers,
            Kind::PackageImage,
            key,
            |_| store,
            |_, signed| {
                let Some(record) = crate::decode::<ImageRecord>(&signed.payload)
                    .filter(|record| record.pages.len() == signed.blobs.len())
                else {
                    return Ok(None);
                };
                if !self.trusts_checkers(&record.contributors) {
                    return Ok(None);
                }
                let mut builders = record.contributors;
                builders.push(signed.signer);
                builders.sort();
                builders.dedup();
                Ok(Some(ImageOffer {
                    root: record.root,
                    builders,
                    signed,
                    pages: record.pages,
                }))
            },
        )
    }

    /// Write `offer`'s pages into a new image directory at `image`, each
    /// checked against its digest; whether every page arrived and checked.
    pub(crate) fn receive_image(
        &self,
        store: &Store,
        offer: &ImageOffer,
        image: &Path,
    ) -> io::Result<bool> {
        if !self.blobs(store, &offer.signed)? {
            return Ok(false);
        }
        let parent = image.parent().expect("an image directory has a parent");
        fs::create_dir_all(parent)?;
        let staging = tempfile::tempdir_in(parent)?;
        for (page, &(address, len)) in offer.pages.iter().zip(&offer.signed.blobs) {
            if !page_name(page) {
                return Ok(false);
            }
            let target = staging.path().join(page);
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)?;
            }
            let mut input = File::open(store.blob_path(address))?;
            let mut output = File::create(&target)?;
            if input.metadata()?.len() != len
                || digest_copy(&mut input, &mut output, len).map_err(BlobIo::into_io)?
                    != Some(address)
            {
                return Ok(false);
            }
        }
        match fs::rename(staging.keep(), image) {
            Ok(()) => Ok(true),
            // Another request received the same image first.
            Err(_) if image.is_dir() => Ok(true),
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
    /// link over them is keyed apart ([`bind`]).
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

    pub(super) fn upload_image(
        &self,
        image: &Path,
        key: ContentHash,
        contributors: Vec<ContentHash>,
    ) {
        if !self.writable() {
            return;
        }
        let Ok(Some(root)) = Store::image(image).and_then(|store| store.selection("image-root"))
        else {
            return;
        };
        let mut pages = Vec::new();
        if image_pages(image, image, &mut pages).is_err() {
            return;
        }
        pages.sort();
        let mut blobs = Vec::with_capacity(pages.len());
        let mut remaining = self.policy.work_bytes;
        for page in &pages {
            let Ok(mut file) = File::open(image.join(page)) else {
                return;
            };
            let Ok(len) = file.metadata().map(|m| m.len()) else {
                return;
            };
            if len > self.policy.blob_bytes.min(remaining) {
                return;
            }
            let Ok(Some(address)) = digest_copy(&mut file, &mut io::sink(), len) else {
                return;
            };
            if file.rewind().is_err() || !self.put_blob(address, &mut file, len) {
                return;
            }
            blobs.push((address, len));
            remaining -= len;
        }
        let record = ImageRecord {
            root,
            contributors,
            pages: pages
                .iter()
                .filter_map(|page| page.to_str().map(str::to_owned))
                .collect(),
        };
        if record.pages.len() != blobs.len() {
            return;
        }
        if let Ok(payload) = crate::encode(&record) {
            self.put_record(Kind::PackageImage, key, &blobs, &payload);
        }
    }
}

/// Each file of the image at `root` below `dir`, by its path in the image;
/// a store's `tmp/` holds no page.
fn image_pages(root: &Path, dir: &Path, out: &mut Vec<std::path::PathBuf>) -> io::Result<()> {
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
