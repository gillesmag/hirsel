use super::{
    AdmissionError, BodySource, Limit, LimitContext, ObjectKey, ObjectKind, PreparedObjects,
};
use crate::code_store::{CodeStore, Object};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::decode::Debit;
use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use tempfile::TempDir;

use hirsel_code_admission::listing::Listing;

/// The live reservations for a host-owned code store. The host must use this
/// owner for collection, and keep the contents of published objects immutable.
pub struct AdmissionStore {
    store: CodeStore,
    staging: PathBuf,
    max_staging: u64,
    collection: Mutex<Collection>,
    _owner: File,
}

#[derive(Default)]
struct Collection {
    pins: BTreeMap<ObjectKey, usize>,
    staged: u64,
    staging_error: Option<io::Error>,
}

impl AdmissionStore {
    /// Open the host's private code store and discard staging left by a dead
    /// host. The owner lock excludes a second live host across processes.
    pub fn open(root: &Path, max_staging: u64) -> io::Result<Self> {
        fs::create_dir_all(root)?;
        let owner = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(root.join(".admission.lock"))?;
        owner.try_lock()?;

        let staging = root.join("staging");
        match fs::remove_dir_all(&staging) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        DirBuilder::new().mode(0o700).create(&staging)?;
        Ok(Self {
            store: CodeStore::new(root),
            staging,
            max_staging,
            collection: Mutex::default(),
            _owner: owner,
        })
    }

    /// Remove an otherwise unrooted object if no admission leases it. The
    /// caller is responsible for computing the host's durable roots.
    pub fn remove_unreserved(&self, key: ObjectKey) -> io::Result<bool> {
        let collection = self.collection();
        if collection.pins.contains_key(&key) {
            return Ok(false);
        }
        match fs::remove_file(self.store.path(key.kind, key.hash)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn collection(&self) -> MutexGuard<'_, Collection> {
        self.collection.lock().expect("code collection lock")
    }

    pub fn under_collection<R>(&self, action: impl FnOnce(&dyn Fn(ObjectKey) -> bool) -> R) -> R {
        let collection = self.collection();
        action(&|key| collection.pins.contains_key(&key))
    }

    pub(super) fn reserve(
        &self,
        root: ContentHash,
        mut objects: Listing,
        prepared: Option<PreparedObjects>,
        max_outstanding: usize,
        budget: &Debit<'_>,
    ) -> Result<Reservation<'_>, AdmissionError> {
        let mut collection = self.collection();
        if let Some(error) = &collection.staging_error {
            return Err(AdmissionError::Io(io::Error::new(
                error.kind(),
                "admission staging cleanup failed",
            )));
        }

        // Pin under the same lock as collection. The presence snapshot and the
        // pins become visible together, before the caller can send Need.
        for (&key, row) in &mut objects {
            budget.check()?;
            match self.store.open(key.kind, key.hash) {
                Ok(_) => row.present = true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    row.installed = prepared
                        .as_ref()
                        .is_some_and(|library| library.contains(key.kind, key.hash));
                }
                Err(error) => return Err(AdmissionError::Io(error)),
            }
        }
        let pin_bytes = objects
            .len()
            .checked_add(1)
            .and_then(|n| n.checked_mul(size_of::<(ObjectKey, usize)>() * 4))
            .ok_or_else(|| {
                AdmissionError::limit_with(
                    Limit::DecodeBytes,
                    LimitContext {
                        recipe: Some(root),
                        used: Some(u64::MAX),
                        limit: Some(budget.limit_bytes() as u64),
                        ..LimitContext::default()
                    },
                )
            })?;
        budget
            .charge_bytes(pin_bytes)
            .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
        // Collection sees the same lease after the recipe and its staged
        // objects are published, until the host has published durable roots.
        let recipe = ObjectKey {
            kind: ObjectKind::Recipe,
            hash: root,
        };
        for &key in std::iter::once(&recipe).chain(objects.keys()) {
            *collection.pins.entry(key).or_default() += 1;
        }
        drop(collection);

        let mut reservation = Reservation {
            owner: self,
            recipe,
            objects,
            prepared,
            staging: None,
            bytes: 0,
        };
        let (count, bytes) = reservation
            .objects
            .values()
            .filter(|row| row.needed())
            .try_fold((0, 0_u64), |(count, bytes), row| {
                let next = bytes.checked_add(row.len).ok_or_else(|| {
                    AdmissionError::limit_with(
                        Limit::StagingBytes,
                        LimitContext {
                            recipe: Some(root),
                            used: Some(u64::MAX),
                            limit: Some(self.max_staging),
                            ..LimitContext::default()
                        },
                    )
                })?;
                Ok::<_, AdmissionError>((count + 1, next))
            })?;
        if count > max_outstanding {
            return Err(AdmissionError::limit_with(
                Limit::Outstanding,
                LimitContext {
                    recipe: Some(root),
                    used: Some(count as u64),
                    limit: Some(max_outstanding as u64),
                    ..LimitContext::default()
                },
            ));
        }
        if count != 0 {
            {
                let mut collection = self.collection();
                if let Some(error) = &collection.staging_error {
                    return Err(AdmissionError::Io(io::Error::new(
                        error.kind(),
                        "admission staging cleanup failed",
                    )));
                }
                let next = collection.staged.checked_add(bytes);
                collection.staged =
                    next.filter(|&total| total <= self.max_staging)
                        .ok_or_else(|| {
                            AdmissionError::limit_with(
                                Limit::StagingBytes,
                                LimitContext {
                                    recipe: Some(root),
                                    used: Some(next.unwrap_or(u64::MAX)),
                                    limit: Some(self.max_staging),
                                    ..LimitContext::default()
                                },
                            )
                        })?;
                reservation.bytes = bytes;
            }
            reservation.staging = Some(
                tempfile::Builder::new()
                    .permissions(Permissions::from_mode(0o700))
                    .tempdir_in(&self.staging)?,
            );
        }
        budget
            .check()
            .map_err(|e| AdmissionError::from(e).with_limit_context(Some(root), None, None))?;
        Ok(reservation)
    }
}

pub(super) struct Reservation<'a> {
    owner: &'a AdmissionStore,
    recipe: ObjectKey,
    pub(super) objects: Listing,
    pub(super) prepared: Option<PreparedObjects>,
    staging: Option<TempDir>,
    bytes: u64,
}

impl Reservation<'_> {
    pub(super) fn root(&self) -> ContentHash {
        self.recipe.hash
    }

    pub(super) fn staged_path(&self, key: ObjectKey) -> Option<PathBuf> {
        self.staging.as_ref().map(|staging| {
            let kind = match key.kind {
                ObjectKind::Group => "group",
                ObjectKind::Body => "body",
                ObjectKind::Annex => "annex",
                ObjectKind::ForeignArchive => "archive",
                ObjectKind::Value => "value",
                ObjectKind::Recipe => unreachable!("recipes are in the request header"),
            };
            staging
                .path()
                .join(format!("{kind}-{}", key.hash.to_string()))
        })
    }

    /// Make each imported object available to durable readers before exposing the root.
    /// The installation and the launcher's store can live on different filesystems.
    /// An installed object already durable in `store` is refreshed in place,
    /// as `put` of its bytes would, without reading it from the installation.
    pub(super) fn publish_installed(&self, store: &CodeStore) -> io::Result<()> {
        let mut installed: Vec<_> = self
            .objects
            .iter()
            .filter(|(_, row)| row.installed)
            .map(|(&key, row)| (key, row.len))
            .collect();
        installed.sort_unstable_by_key(|(key, _)| key.kind);
        let mut absent = Vec::with_capacity(installed.len());
        for group in installed.chunk_by(|(a, _), (b, _)| a.kind == b.kind) {
            let objects: Vec<_> = group
                .iter()
                .map(|&(key, len)| hirsel_core_ir::release_recipe::ObjectRef {
                    hash: key.hash,
                    len,
                })
                .collect();
            let present = store.republish_batch(group[0].0.kind, &objects)?;
            absent.extend(
                group
                    .iter()
                    .zip(present)
                    .filter_map(|(&object, present)| (!present).then_some(object)),
            );
        }
        let installed = absent;
        let Some(largest) = installed.iter().map(|(_, len)| *len).max() else {
            return Ok(());
        };
        // Overlap independent file and directory syncs. Each worker holds at
        // most one verified object. Keep half the remaining guard for the
        // launcher and wait for every publication before exposing the recipe.
        let stack = hirsel_guard::JOB_STACK;
        let width = hirsel_guard::limit()
            .zip(hirsel_guard::data_used())
            .map_or(1, |(limit, used)| {
                limit.saturating_sub(used) / 2 / largest.saturating_add(stack as u64)
            }) as usize;
        let threads = hirsel_guard::jobs().min(width.clamp(1, 16));
        hirsel_guard::in_order_on(
            hirsel_guard::Pool { threads, stack },
            installed.chunks(32).collect(),
            |chunk| -> io::Result<()> {
                for &(key, len) in chunk {
                    let object = hirsel_core_ir::release_recipe::ObjectRef {
                        hash: key.hash,
                        len,
                    };
                    let bytes = self
                        .read(key.kind, &object, &super::limits::local_budget().debit())
                        .map_err(io::Error::other)?;
                    store.put_addressed(key.kind, key.hash, &bytes)?;
                }
                Ok(())
            },
        )?;
        Ok(())
    }

    pub(super) fn open(&self, key: ObjectKey) -> io::Result<Object> {
        if self.objects[&key].received {
            Object::file(File::open(
                self.staged_path(key).expect("received in staging"),
            )?)
        } else if self.objects[&key].installed {
            self.prepared
                .as_ref()
                .expect("reserved install")
                .objects
                .open(key.kind, key.hash)
        } else {
            self.owner.store.open(key.kind, key.hash)
        }
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let cleanup = self.staging.take().map(TempDir::close).transpose();
        let mut collection = self.owner.collection();
        match cleanup {
            Ok(_) => collection.staged -= self.bytes,
            Err(error) => collection.staging_error = Some(error),
        }
        for key in std::iter::once(&self.recipe).chain(self.objects.keys()) {
            let count = collection.pins.get_mut(key).expect("object pin");
            *count -= 1;
            if *count == 0 {
                collection.pins.remove(key);
            }
        }
    }
}

impl Reservation<'_> {
    pub(super) fn body_source(
        &self,
        packs: &[hirsel_core_ir::release_recipe::ObjectRef],
    ) -> BodySource {
        let staged = self
            .objects
            .iter()
            .filter(|(_, row)| row.received)
            .map(|(&key, _)| (key, self.staged_path(key).expect("received in staging")))
            .collect();
        BodySource::reservation(
            self.owner.store.clone(),
            self.prepared.as_ref().map(|p| p.objects.clone()),
            staged,
            packs,
        )
    }

    pub(super) fn read(
        &self,
        kind: ObjectKind,
        object: &hirsel_core_ir::release_recipe::ObjectRef,
        budget: &hirsel_core_ir::decode::Debit<'_>,
    ) -> Result<Vec<u8>, AdmissionError> {
        let file = self
            .open(ObjectKey {
                kind,
                hash: object.hash,
            })
            .map_err(|error| super::object_error(object.hash, error))?;
        super::read_verified(file, kind, object, budget)
    }
}
