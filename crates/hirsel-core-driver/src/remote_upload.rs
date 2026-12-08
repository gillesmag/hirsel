//! A remote session's uploads. Offers are queued, each name once; when the
//! session ends one background thread writes them: the builder's own catalog
//! is read, what it already lists is skipped, the rest is written as new
//! packs of at most `host.remote.blob_bytes` of entries (or one entry), and
//! the catalog is extended by a conditional write, read again and retried
//! when another writer moved it first. A 401 or 403 stops the writes.
use super::depot::{self, Catalog, CatalogBase, Condition, Depot, Listing, Wrote};
use super::{Kind, Remote, Signer, blob_names};
use crate::store::hpack::{self, Put};
use crate::store::packs::Entry;
use crate::store::{Bare, Store, kind};
use hirsel_core_ids::ContentHash;
use hirsel_core_net::key_wrap::{self, SignAlg, SigningRandom};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{self, Write};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The most times a catalog write is retried after another writer moved it.
const CATALOG_TRIES: usize = 8;

/// What an upload carries: a record of `kind` under `key` in `store`, the
/// std side under `key` whole, or a package image.
pub(super) enum Offer {
    Record(Kind, Store, ContentHash),
    Side(Store, ContentHash),
    /// A package image this host's checker produced: its directory, its key
    /// and the builders of the received images its check rested on.
    Image(PathBuf, ContentHash, Vec<ContentHash>),
}

impl Offer {
    /// The name an offer is written under once per session.
    fn name(&self) -> (u8, ContentHash) {
        match self {
            Self::Record(Kind::Object, _, key) => (0, *key),
            Self::Record(Kind::Instance, _, key) => (1, *key),
            Self::Record(Kind::Image, _, key) | Self::Image(_, key, _) => (2, *key),
            Self::Side(_, key) => (3, *key),
            Self::Record(Kind::TestVerdict, _, key) => (4, *key),
        }
    }
}

/// One offer's entries to write: a std side's go in one pack (`whole`), any
/// other's in order, each blob before the record naming it.
pub(super) struct Unit {
    pub(super) whole: bool,
    pub(super) puts: Vec<Put<Entry>>,
}

/// An entry of `bytes`.
pub(super) fn put(kind: u8, name: ContentHash, origin: [u8; 32], bytes: Entry) -> Put<Entry> {
    Put {
        kind,
        name: name.0,
        origin,
        revision: None,
        bytes,
    }
}

pub(super) fn owned(bytes: Vec<u8>) -> Entry {
    Entry::Pending(bytes.into())
}

/// A session's uploads: its offers, written by one background thread once
/// the session ends.
pub(super) struct Uploads {
    /// The session as an uploader sees it: no listed builders.
    remote: Remote,
    queue: Mutex<Queue>,
    /// Signalled when the writer stops.
    idle: Condvar,
}

#[derive(Default)]
struct Queue {
    offers: Vec<Offer>,
    offered: HashSet<(u8, ContentHash)>,
    writer: WriterState,
}

#[derive(Default, PartialEq, Eq)]
enum WriterState {
    #[default]
    Idle,
    Running,
    Interrupted,
}

/// Owns the running state from claim through thread shutdown, including unwind.
struct Writer {
    uploads: Arc<Uploads>,
    active: bool,
}

impl Writer {
    fn batch(&mut self) -> Vec<Offer> {
        let mut queue = self.uploads.queue.lock().unwrap();
        let batch = std::mem::take(&mut queue.offers);
        if batch.is_empty() {
            // Retire while holding the same lock as send/release. An offer
            // arriving after this can start a new writer immediately.
            queue.writer = WriterState::Idle;
            self.active = false;
            self.uploads.idle.notify_all();
        }
        batch
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.active {
            let mut queue = self.uploads.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.writer = WriterState::Interrupted;
            self.uploads.idle.notify_all();
        }
    }
}

impl Uploads {
    pub(super) fn new(remote: Remote) -> Self {
        Self {
            remote,
            queue: Mutex::default(),
            idle: Condvar::new(),
        }
    }

    fn send(&self, offer: Offer) {
        let mut queue = self.queue.lock().unwrap();
        if queue.offered.insert(offer.name()) {
            queue.offers.push(offer);
        }
    }

    /// Start the writer for the queued offers, unless it runs.
    pub(super) fn release(self: &Arc<Self>, background: bool) {
        drop(self.release_with(background, Remote::publish));
    }

    fn release_with(
        self: &Arc<Self>,
        background: bool,
        publish: impl FnMut(&Remote, Vec<Offer>) + Send + 'static,
    ) -> Option<std::thread::JoinHandle<()>> {
        let writer = {
            let mut queue = self.queue.lock().unwrap();
            if queue.writer == WriterState::Running || queue.offers.is_empty() {
                return None;
            }
            queue.writer = WriterState::Running;
            Writer {
                uploads: Arc::clone(self),
                active: true,
            }
        };
        let trace = (background && crate::store::commit_work_enabled())
            .then(|| io::stderr().as_fd().try_clone_to_owned().ok())
            .flatten()
            .map(std::fs::File::from);
        // On a failed spawn the closure is dropped, returning the writer token.
        std::thread::Builder::new()
            .spawn(move || Self::work(writer, trace, publish))
            .ok()
    }

    fn work(
        mut writer: Writer,
        mut trace: Option<std::fs::File>,
        mut publish: impl FnMut(&Remote, Vec<Offer>),
    ) {
        let start = trace.as_ref().map(|_| std::time::Instant::now());
        let mut attempted = 0;
        loop {
            let offers = writer.batch();
            if offers.is_empty() {
                if let Some((trace, start)) = trace.as_mut().zip(start) {
                    let _ = writeln!(
                        trace,
                        "hirsel-remote-background {}",
                        serde_json::json!({"drain_ns": start.elapsed().as_nanos(), "offers": attempted}),
                    );
                }
                return;
            }
            attempted += offers.len();
            publish(&writer.uploads.remote, offers);
        }
    }

    /// Start the writer and report whether it drained within `bound`.
    pub(super) fn drain(self: &Arc<Self>, bound: Duration) -> bool {
        self.release(false);
        let queue = self.queue.lock().unwrap();
        let (queue, _) = self
            .idle
            .wait_timeout_while(queue, bound, |queue| queue.writer == WriterState::Running)
            .unwrap();
        queue.writer == WriterState::Idle && queue.offers.is_empty()
    }
}

impl Signer {
    fn sign(&self, message: &[u8]) -> io::Result<Vec<u8>> {
        key_wrap::sign(
            SignAlg::Ed25519,
            &self.pkcs8,
            message,
            SigningRandom::Host,
            None,
        )
        .map_err(|_| io::Error::other("the signing key did not sign"))
    }

    /// `puts` as one pack this key signs: its bytes and its listing.
    pub(super) fn pack(&self, puts: Vec<Put<Entry>>) -> io::Result<(Vec<u8>, Listing)> {
        let mut bytes = Vec::new();
        let cosign = hpack::Cosign {
            key: hpack::Verifier::Ed25519(&self.builder.public),
            sign: &|message| self.sign(message),
        };
        let len = hpack::write_sealed(&mut bytes, hpack::Seal::Signed(&[cosign]), puts)?;
        let index_at = hpack::index_start(&bytes).expect("a written pack has an index");
        let name = Sha256::digest(&bytes).into();
        Ok((bytes, (name, len, index_at)))
    }
}

impl Remote {
    /// Upload the record under `key` in `store`, of `kind`, with its blobs.
    pub(crate) fn offer(&self, kind: Kind, store: &Store, key: ContentHash) {
        self.send(Offer::Record(kind, store.clone(), key));
    }
    /// Publish this host supervisor's verified verdicts synchronously. Its single
    /// publication thread retains the attempt store until the transfer finishes.
    pub fn publish_test_verdicts(&self, store: &Store, keys: impl Iterator<Item = ContentHash>) {
        if self
            .signer
            .as_ref()
            .is_some_and(|s| self.tester(&s.builder))
        {
            self.publish(
                keys.map(|key| Offer::Record(Kind::TestVerdict, store.clone(), key))
                    .collect(),
            );
        }
    }

    /// Upload the std side under `key`, this host's, when the request ends:
    /// its parts are generated as the program's link reads them.
    pub(crate) fn offer_side(&self, side: &Store, key: ContentHash) {
        self.send(Offer::Side(side.clone(), key));
    }

    /// Drain this session's queue within `host.remote.drain_s`. False means
    /// the writer timed out or stopped before reaching an empty queue.
    pub fn finish_uploads(&self) -> bool {
        self.uploads
            .as_ref()
            .is_none_or(|uploads| uploads.drain(self.policy.drain))
    }

    pub(super) fn send(&self, offer: Offer) {
        if let Some(uploads) = &self.uploads
            && let Some(signer) = &self.signer
            && self.tester(&signer.builder)
                == matches!(offer, Offer::Record(Kind::TestVerdict, _, _))
        {
            uploads.send(offer);
        }
    }

    /// Write `offers` the signer's catalog does not list yet as new packs,
    /// then list them.
    fn publish(&self, offers: Vec<Offer>) {
        let signer = self.signer.as_ref().expect("an uploading session");
        if !self.endpoint.writable() {
            return;
        }
        let Ok(depot) = Depot::open_write_root(self, std::slice::from_ref(&signer.builder)) else {
            return;
        };
        let catalog = depot.catalog(&signer.builder);
        if matches!(catalog.base, CatalogBase::Unavailable) {
            return;
        }
        let mut packs = Vec::new();
        let mut current: Vec<Put<Entry>> = Vec::new();
        let mut filled = 0;
        let mut flush = |current: &mut Vec<Put<Entry>>, filled: &mut u64| {
            *filled = 0;
            if current.is_empty() {
                return true;
            }
            let Ok((bytes, listing)) = signer.pack(std::mem::take(current)) else {
                return false;
            };
            match self.endpoint.put(
                &depot::pack_path(self.root(), listing.0),
                &bytes,
                Condition::Absent,
            ) {
                Wrote::Stored | Wrote::Conflict => {
                    packs.push(listing);
                    true
                }
                Wrote::Refused => false,
            }
        };
        let bound = self.policy.blob_bytes;
        for offer in offers {
            let Some(unit) = self.unit(offer, &depot) else {
                continue;
            };
            let len = |put: &Put<Entry>| put.bytes.len() as u64;
            if unit.whole {
                let total = unit.puts.iter().map(len).sum::<u64>();
                if total > bound {
                    continue;
                }
                if filled + total > bound && !flush(&mut current, &mut filled) {
                    return;
                }
                filled += total;
                current.extend(unit.puts);
            } else {
                for put in unit.puts {
                    if filled + len(&put) > bound && !flush(&mut current, &mut filled) {
                        return;
                    }
                    filled += len(&put);
                    current.push(put);
                }
            }
        }
        if !flush(&mut current, &mut filled) || packs.is_empty() {
            return;
        }
        self.list(signer, catalog, &packs);
    }

    /// Extend the signer's `catalog` by `packs`: a write conditional on the
    /// catalog read, which, when another writer moved it first, is read again
    /// and retried.
    fn list(&self, signer: &Signer, mut catalog: Catalog, packs: &[Listing]) {
        let path = depot::catalog_path(self, self.root(), &signer.builder);
        for _ in 0..CATALOG_TRIES {
            let mut rows = catalog.packs.clone();
            rows.extend_from_slice(packs);
            rows.sort();
            rows.dedup_by_key(|row| row.0);
            let Ok(bytes) = signer.catalog_pack(&rows) else {
                return;
            };
            let condition = match &catalog.base {
                CatalogBase::Verified(etag) => Condition::Matches(etag),
                CatalogBase::Missing => Condition::Absent,
                CatalogBase::Unavailable => return,
            };
            match self.endpoint.put(&path, &bytes, condition) {
                Wrote::Stored | Wrote::Refused => return,
                Wrote::Conflict => {}
            }
            let Ok(keep) = Store::cas(&self.cache) else {
                return;
            };
            let Ok(current) = depot::catalog(self, Some(&keep), self.root(), &signer.builder)
            else {
                return;
            };
            catalog = current;
        }
    }

    /// The entries of `offer` the signer's packs in `depot` do not hold.
    fn unit(&self, offer: Offer, depot: &Depot) -> Option<Unit> {
        let builder = &self.signer.as_ref()?.builder;
        let local = |origin: &[u8; 32]| *origin == hpack::LOCAL;
        match offer {
            Offer::Record(kind, store, key) => {
                if depot.holds(builder, kind::RECORD, key, local) {
                    return None;
                }
                let mut payload = store.get(key).ok()??;
                // A verdict travels sealed by this tester at the tier of the
                // namespace it is written to.
                if kind == Kind::TestVerdict {
                    let record = super::verdict::Record::parse(&payload)?;
                    payload = crate::encode(&record.sealed_by(builder.id, self.tier)).ok()?;
                }
                let names = blob_names(self, kind, &payload)?;
                let mut sizes = vec![(kind::RECORD, payload.len() as u64)];
                let mut puts = Vec::new();
                for name in names {
                    let bytes = store.entry(kind::BLOB, name).ok()??;
                    sizes.push((kind::BLOB, bytes.len() as u64));
                    if depot.holds(builder, kind::BLOB, name, |_| true) {
                        continue;
                    }
                    if Bare::of(&bytes).address != name {
                        return None;
                    }
                    puts.push(put(kind::BLOB, name, hpack::LOCAL, bytes));
                }
                if !self.policy.allows(sizes) {
                    return None;
                }
                puts.push(put(kind::RECORD, key, hpack::LOCAL, owned(payload)));
                Some(Unit { whole: false, puts })
            }
            Offer::Side(side, key) => self.side_unit(depot, &side, key),
            Offer::Image(image, key, contributors) => {
                self.image_unit(depot, &image, key, contributors)
            }
        }
    }

    /// The std side under `key` in `side`, whole, unless the signer's packs
    /// hold its record. A prebuilt std lives in the store's own origin,
    /// which is no side, and does not travel.
    fn side_unit(&self, depot: &Depot, side: &Store, key: ContentHash) -> Option<Unit> {
        let builder = &self.signer.as_ref()?.builder;
        if !side.has_nonlocal_origin() || depot.holds(builder, kind::RECORD, key, |o| *o == key.0) {
            return None;
        }
        let blobs = side.keys(kind::BLOB).ok()?;
        let mut puts = Vec::new();
        for address in blobs {
            let bytes = side.entry(kind::BLOB, address).ok()??;
            if Bare::of(&bytes).address != address {
                return None;
            }
            puts.push(put(kind::BLOB, address, key.0, bytes));
        }
        let mut record = None;
        for name in side.record_keys().ok()? {
            let bytes = side.entry(kind::RECORD, name).ok()??;
            match name == key {
                true => record = Some(bytes),
                false => puts.push(put(kind::RECORD, name, key.0, bytes)),
            }
        }
        puts.push(put(kind::RECORD, key, key.0, record?));
        let sizes = puts.iter().map(|p| (p.kind, p.bytes.len() as u64));
        self.policy
            .allows(sizes)
            .then_some(Unit { whole: true, puts })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_upload_resumes_after_publish_panics() {
        let dir = tempfile::tempdir().unwrap();
        let key = key_wrap::ed25519_generate();
        let key_path = dir.path().join("builder.pk8");
        std::fs::write(&key_path, &key).unwrap();
        let trusted = hirsel_core_ids::hex::encode(&key_wrap::ed25519_public(&key).unwrap());
        let endpoint = format!("file://{}", dir.path().join("depot").display());
        let session = |name: &str, signer: Option<&std::path::Path>| {
            let signer = signer.map_or_else(|| "None".into(), |path| format!("Some({path:?})"));
            let config = hirsel_config_schema::user_config::decode(format!(
                "user_v1.Config(routes: [], cache: Some(Remote(url: {endpoint:?}, trusted: [{trusted:?}], trusted_checkers: [], trusted_testers: [], verdict_epochs: [], signing_key: {signer}, settings: Some(RemoteSettings(record_bytes: Some(1048576), blob_bytes: Some(1048576), work_bytes: Some(1048576))))))"
            ).as_bytes()).unwrap().cache.unwrap();
            Remote::new(
                config,
                &hirsel_pkg::package_store::Transport::online(),
                Default::default(),
                hirsel_compiler_id::IDENTITY,
                &dir.path().join(name),
            )
            .unwrap()
            .unwrap()
        };
        let uploader = session("write", Some(&key_path));
        let uploads = uploader.uploads.as_ref().unwrap();
        let source = Store::cas(&dir.path().join("source")).unwrap();
        let first = ContentHash::of_bytes(b"first");
        uploader.offer_side(&source.side(first), first);

        let (entered, wait_for_publish) = std::sync::mpsc::channel();
        let (interrupt, wait_for_interrupt) = std::sync::mpsc::channel();
        let writer = uploads
            .release_with(false, move |_, _| {
                entered.send(()).unwrap();
                wait_for_interrupt.recv().unwrap();
                panic!("publish interrupted");
            })
            .unwrap();
        wait_for_publish.recv().unwrap();
        assert!(
            !uploads.drain(Duration::ZERO),
            "an active writer did not drain"
        );
        interrupt.send(()).unwrap();
        assert!(writer.join().is_err());
        assert!(!uploads.drain(Duration::ZERO), "unwinding is not a drain");

        let second = ContentHash::of_bytes(b"second");
        let side = source.side(second);
        side.put_keyed(second, b"the next upload").unwrap();
        uploader.offer_side(&side, second);
        assert!(uploader.finish_uploads());
        let reader = session("read", None);
        let cache = Store::cas(&dir.path().join("read")).unwrap();
        let received = reader.std_side(&cache, second).unwrap().unwrap();
        assert_eq!(received.get(second).unwrap().unwrap(), b"the next upload");
    }
}
