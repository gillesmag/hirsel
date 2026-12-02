//! A remote session's uploads: each offered name once, on a pool of up to
//! half of `host.remote.requests` background threads, a blob hashed only
//! when the remote lacks it, and writes stopped by a 401 or 403.
use super::signed::{self, Kind};
use super::{
    Answer, Remote, STD_MANIFEST_SCHEMA, Store, blob_path, digest_copy, portable, public_key,
    record_path,
};
use crate::native_object;
use hirsel_core_ids::ContentHash;
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// What an upload carries: a record of `kind` under `key` in `store`, or
/// the std side under `key` whole.
pub(super) enum Offer {
    Record(Kind, Store, ContentHash),
    Side(Store, ContentHash),
    /// A package image this host's checker produced: its directory, its key
    /// and the builders of the received images its check rested on.
    Image(std::path::PathBuf, ContentHash, Vec<ContentHash>),
}

impl Offer {
    /// The name an offer is uploaded under once per session.
    pub(super) fn name(&self) -> (u8, ContentHash) {
        match self {
            Self::Record(kind, _, key) => (*kind as u8, *key),
            Self::Side(_, key) => (Kind::Std as u8, *key),
            Self::Image(_, key, _) => (Kind::PackageImage as u8, *key),
        }
    }
}

/// A session's uploads: a queue that up to `workers` background threads
/// drain, each exiting when it finds the queue empty.
pub(super) struct Uploads {
    /// The session as an uploader sees it: no listed builders.
    pub(super) remote: Remote,
    pub(super) workers: usize,
    pub(super) queue: Mutex<Queue>,
    /// Signalled when the queue is empty and no worker runs.
    pub(super) idle: Condvar,
}

#[derive(Default)]
pub(super) struct Queue {
    offers: VecDeque<Offer>,
    /// The std sides, released when the request ends: their parts are
    /// generated as the program's link reads them.
    sides: Vec<Offer>,
    offered: HashSet<(u8, ContentHash)>,
    running: usize,
}

impl Uploads {
    pub(super) fn send(self: &Arc<Self>, offer: Offer) {
        let mut queue = self.queue.lock().unwrap();
        if !queue.offered.insert(offer.name()) {
            return;
        }
        match offer {
            Offer::Side(..) => queue.sides.push(offer),
            offer => {
                queue.offers.push_back(offer);
                self.spawn(&mut queue);
            }
        }
    }

    /// Start workers for the queued offers, up to the bound.
    pub(super) fn spawn(self: &Arc<Self>, queue: &mut Queue) {
        while queue.running < self.workers.min(queue.offers.len()) {
            queue.running += 1;
            let uploads = Arc::clone(self);
            std::thread::spawn(move || uploads.work());
        }
    }

    pub(super) fn work(&self) {
        loop {
            let offer = {
                let mut queue = self.queue.lock().unwrap();
                match queue.offers.pop_front() {
                    Some(offer) => offer,
                    None => {
                        queue.running -= 1;
                        if queue.running == 0 {
                            self.idle.notify_all();
                        }
                        return;
                    }
                }
            };
            match offer {
                Offer::Record(kind, store, key) => self.remote.upload(kind, &store, key),
                Offer::Side(side, key) => self.remote.upload_side(&side, key),
                Offer::Image(image, key, contributors) => {
                    self.remote.upload_image(&image, key, contributors)
                }
            }
        }
    }

    /// Queue the std sides held back until the request ends.
    pub(super) fn release(self: &Arc<Self>) {
        let mut queue = self.queue.lock().unwrap();
        let sides = std::mem::take(&mut queue.sides);
        queue.offers.extend(sides);
        self.spawn(&mut queue);
    }

    /// Release the sides and wait for the queue to drain, up to `bound`.
    pub(super) fn drain(self: &Arc<Self>, bound: Duration) {
        self.release();
        let queue = self.queue.lock().unwrap();
        let _ = self.idle.wait_timeout_while(queue, bound, |queue| {
            !(queue.offers.is_empty() && queue.running == 0)
        });
    }
}

impl Remote {
    /// Upload the record under `key` in `store`, of `kind`, with its blobs.
    pub(crate) fn offer(&self, kind: Kind, store: &Store, key: ContentHash) {
        self.send(Offer::Record(kind, store.clone(), key));
    }
    /// Upload the std side under `key`, this host's, when the request ends:
    /// its parts are generated as the program's link reads them.
    pub(crate) fn offer_side(&self, side: &Store, key: ContentHash) {
        self.send(Offer::Side(side.clone(), key));
    }

    /// Wait for this session's uploads, up to `host.remote.drain_s`; the
    /// std sides held back go first to the pool.
    pub fn finish_uploads(&self) {
        if let Some(uploads) = &self.uploads {
            uploads.drain(self.policy.drain);
        }
    }

    pub(super) fn send(&self, offer: Offer) {
        if let Some(uploads) = &self.uploads {
            uploads.send(offer);
        }
    }

    /// Whether a write may still succeed: the remote refused none as
    /// unauthorized.
    pub(super) fn writable(&self) -> bool {
        self.writes.load(Ordering::Relaxed)
    }

    /// Upload the record and every blob it names the remote lacks; a blob is
    /// hashed only when it is sent.
    pub(super) fn upload(&self, kind: Kind, store: &Store, key: ContentHash) {
        if !self.writable() {
            return;
        }
        let Ok(Some(payload)) = store.get(key) else {
            return;
        };
        let Some(bares) = native_object::blobs(&payload, kind == Kind::Instance) else {
            return;
        };
        if !self.policy.allows_record(bares.len(), payload.len() as u64) {
            return;
        }
        let mut blobs = Vec::with_capacity(bares.len());
        let mut files = Vec::with_capacity(bares.len());
        let mut remaining = self.policy.work_bytes;
        for bare in bares {
            let held = self.sent.lock().unwrap().contains(&bare.address)
                || self.has(&blob_path(bare.address));
            let Some((file, len)) =
                store
                    .layers(store.blob_path(bare.address))
                    .find_map(|(path, own)| {
                        let mut file = File::open(path).ok()?;
                        let len = file.metadata().ok()?.len();
                        if len > self.policy.blob_bytes.min(remaining)
                            || !held
                                && digest_copy(&mut file, &mut io::sink(), len)
                                    .ok()
                                    .flatten()?
                                    != bare.address
                        {
                            return None;
                        }
                        file.rewind().ok()?;
                        if own && store.cas.is_some() {
                            super::super::collect::touch(&file);
                        }
                        Some((file, len))
                    })
            else {
                return;
            };
            blobs.push((bare.address, len));
            remaining -= len;
            match held {
                true => {
                    self.sent.lock().unwrap().insert(bare.address);
                }
                false => files.push((bare.address, file, len)),
            }
        }
        for (address, mut file, len) in files {
            if !self.send_blob(address, &mut file, len) {
                return;
            }
        }
        self.put_record(kind, key, &blobs, &payload);
    }

    /// Pack the side under `key` on disk, with the per-blob transfer limit
    /// bounding the temporary file and the HTTP body in both directions.
    pub(super) fn upload_side(&self, side: &Store, key: ContentHash) {
        let signer = self.signer.as_ref().expect("an uploading session");
        if !self.writable() || self.has(&record_path(signer.builder.id, key)) {
            return;
        }
        let (Ok(mut pack), mut index, mut records) = (side.temporary(), Vec::new(), Vec::new())
        else {
            return;
        };
        let mut len = 0;
        for address in names(side.root(), super::super::collect::BLOBS) {
            let Ok(mut source) = File::open(side.blob_path(address)) else {
                return;
            };
            let Ok(bytes) = source.metadata().map(|m| m.len()) else {
                return;
            };
            if bytes > self.policy.blob_bytes - len
                || !matches!(digest_copy(&mut source, &mut pack.file, bytes), Ok(Some(hash)) if hash == address)
            {
                return;
            }
            index.push((address, bytes));
            len += bytes;
        }
        let mut retained_bytes = 0;
        let Ok(keys) = side.record_keys() else {
            return;
        };
        for name in keys {
            if let Ok(Some(payload)) = side.get(name) {
                let bytes = payload.len() as u64;
                if bytes > self.policy.record_bytes - retained_bytes {
                    return;
                }
                retained_bytes += bytes;
                records.push((name, payload));
            }
        }
        let manifest = (STD_MANIFEST_SCHEMA, records, index);
        let Ok(payload_bytes) = hirsel_core_ids::encoding::fixed_size(&manifest) else {
            return;
        };
        if !self.policy.allows_record(1, payload_bytes) {
            return;
        }
        let Ok(payload) = crate::encode(&manifest) else {
            return;
        };
        if pack.file.rewind().is_err() {
            return;
        }
        let Ok(Some(address)) = digest_copy(&mut pack.file, &mut io::sink(), len) else {
            return;
        };
        if pack.file.rewind().is_ok() && self.put_blob(address, &mut pack.file, len) {
            self.put_record(Kind::Std, key, &[(address, len)], &payload);
        }
    }

    pub(super) fn put_record(
        &self,
        kind: Kind,
        key: ContentHash,
        blobs: &[(ContentHash, u64)],
        payload: &[u8],
    ) {
        let signer = self.signer.as_ref().expect("an uploading session");
        if !self.policy.allows_record(blobs.len(), payload.len() as u64) {
            return;
        }
        let mut bytes = signed::unsigned(kind, key, signer.builder.id, blobs, payload);
        let Ok(signature) = hirsel_core_net::key_wrap::sign(
            hirsel_core_net::key_wrap::SignAlg::Ed25519,
            &signer.pkcs8,
            &signed::message(&bytes),
            hirsel_core_net::key_wrap::SigningRandom::Host,
            None,
        ) else {
            return;
        };
        bytes.extend(signature);
        let name = record_path(signer.builder.id, key);
        if let Some(dir) = portable::directory(&self.url) {
            let _ = portable::write_file(&dir.join(name), &mut &bytes[..], bytes.len() as u64);
        } else {
            self.put(&name, &bytes[..], bytes.len() as u64);
        }
    }

    /// Put the blob at `address` unless the remote holds it.
    pub(super) fn put_blob(&self, address: ContentHash, file: &mut File, len: u64) -> bool {
        self.sent.lock().unwrap().contains(&address)
            || self.has(&blob_path(address))
            || self.send_blob(address, file, len)
    }

    /// Put the blob at `address`, the remote not holding it.
    pub(super) fn send_blob(&self, address: ContentHash, file: &mut File, len: u64) -> bool {
        let path = blob_path(address);
        let sent = match portable::directory(&self.url) {
            Some(dir) => portable::write_file(&dir.join(path), file, len).is_ok(),
            None => self.put(&path, ureq::SendBody::from_reader(&mut file.take(len)), len),
        };
        if sent {
            self.sent.lock().unwrap().insert(address);
        }
        sent
    }

    /// Whether the remote holds `path`.
    pub(super) fn has(&self, path: &str) -> bool {
        if let Some(dir) = portable::directory(&self.url) {
            return dir.join(path).is_file();
        }
        if self.down() {
            return false;
        }
        let _slot = self.slots.take();
        let head = self
            .request(self.http().head(format!("{}/{path}", self.url)))
            .call();
        match Answer::of(head) {
            (Answer::Status(status), _) => status == 200,
            (Answer::Denied, _) => false,
            (Answer::Failed, _) => {
                self.trip();
                false
            }
        }
    }

    pub(super) fn put(&self, path: &str, body: impl ureq::AsSendBody, len: u64) -> bool {
        if !self.writable() || self.down() {
            return false;
        }
        let _slot = self.slots.take();
        let put = self
            .request(self.http().put(format!("{}/{path}", self.url)))
            .header("Content-Length", len.to_string())
            .send(body);
        match Answer::of(put) {
            (Answer::Status(status), _) if (200..300).contains(&status) => {
                self.health(|h| h.missing.remove(path));
                true
            }
            (Answer::Status(_), _) => false,
            (Answer::Denied, _) => {
                self.writes.store(false, Ordering::Relaxed);
                false
            }
            (Answer::Failed, _) => {
                self.trip();
                false
            }
        }
    }
}

/// The names of the files under `directory` of the content store at `root`.
fn names(root: &Path, directory: &str) -> Vec<ContentHash> {
    let mut found = Vec::new();
    for shard in fs::read_dir(root.join(directory))
        .into_iter()
        .flatten()
        .flatten()
    {
        for file in fs::read_dir(shard.path()).into_iter().flatten().flatten() {
            let hex = [shard.file_name(), file.file_name()]
                .map(|n| n.to_string_lossy().into_owned())
                .concat();
            if let Ok(name) = public_key(&hex) {
                found.push(ContentHash(name));
            }
        }
    }
    found
}
