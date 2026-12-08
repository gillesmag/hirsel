//! How a release std side is kept in its store: its record, its parts'
//! bitcode and objects by part index, and its lent bodies by content. A
//! prebuilt side's objects and every side's lent bodies are each one
//! Zstandard frame that records its content size.
use super::*;
use hirsel_core_ids::encoding::read_fixed_prefix;

/// The level a release std's frames are written at. Reads cost about the
/// same at every level; higher ones shrink a prebuilt std by a few percent
/// for minutes more to publish it.
const LEVEL: i32 = 9;

/// The most bytes one release std frame holds: a frame recording more is
/// refused before anything is reserved for it, and a side whose lent bodies
/// or object would be more is refused when it is published.
const FRAME_CONTENT_LIMIT: usize = 512 << 20;

/// One Zstandard frame of `bytes`.
fn compress(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.len() > FRAME_CONTENT_LIMIT {
        return Err(io::Error::other(format!(
            "a release std frame of {} bytes is over the limit of {FRAME_CONTENT_LIMIT}",
            bytes.len()
        )));
    }
    hirsel_zstd::encode(bytes, LEVEL)
}

/// The bytes one frame [`compress`] wrote holds, at the size it records.
fn decompress(frame: &[u8]) -> io::Result<Vec<u8>> {
    Ok(hirsel_zstd::decode_bounded(frame, FRAME_CONTENT_LIMIT)?)
}

/// A side's lent bodies, as the frame [`StdSide::lent_bytes`] reads.
pub(super) fn put_lent(store: &Store, lent: &[u8]) -> io::Result<Bare> {
    store.put_blob(&compress(lent)?)
}

pub(super) fn write_prebuilt_object(
    store: &Store,
    key: ContentHash,
    object: &NativeObject,
    adjacency: &Adjacency,
) -> io::Result<()> {
    let blob = store.put_blob(&compress(&encode(object)?)?)?;
    store.put_keyed_value(key, &(blob, adjacency))
}

#[cfg(test)]
pub(super) fn write_legacy_object(store: &Store, key: ContentHash, object: &NativeObject) {
    let frame = compress(&encode(object).unwrap()).unwrap();
    store.put_keyed_blob(key, &frame).unwrap();
}

/// A linker input only for a prebuilt part the program actually reaches,
/// named by its compressed blob and checked as the bytes it links.
pub(super) fn read_prebuilt_object(
    store: &Store,
    key: ContentHash,
) -> io::Result<Option<native_object::StdObject>> {
    let Some(record) = store.get(key)? else {
        return Ok(None);
    };
    let Ok((blob, suffix)) = read_fixed_prefix::<Bare>(&record) else {
        return Ok(None);
    };
    let Some(frame) = store.get_blob(blob)? else {
        return Ok(None);
    };
    let native: NativeObject = decode(&decompress(&frame)?)
        .ok_or_else(|| io::Error::other("invalid prebuilt release std object"))?;
    let check = crate::store::checksum(&native.bytes);
    Ok(Some((
        Bare { check, ..blob },
        native,
        Adjacency::read(suffix)?,
    )))
}

/// The record stored under `key` when it decodes, is of `kin` and its own
/// content derives `key`, with every part assigned to a module. Anything
/// else is a miss.
pub(super) fn load_record(
    store: &Store,
    key: ContentHash,
    kin: ContentHash,
) -> io::Result<Option<StdRecord>> {
    let Some(record) = store
        .get(key)?
        .and_then(|bytes| decode::<StdRecord>(&bytes))
    else {
        return Ok(None);
    };
    let sound = record.schema == STD_SCHEMA
        && !record.parts.is_empty()
        && record.lent.len() == record.exports.len()
        && record
            .parts
            .iter()
            .all(|part| part.module < record.exports.len())
        && side_key(
            kin,
            record.prebuilt,
            &record.requested,
            &record.units,
            &record_files(&record),
        )? == key;
    Ok(sound.then_some(record))
}

/// Whether the side under `key` still holds what a link of it may read:
/// its lent bodies and every part's bitcode, from which a part whose object
/// is missing is generated. A side missing any is a miss and is lowered
/// again, so a cache that lost a file never fails a build (2834). A prebuilt
/// side ships in its image, where nothing collects it, and is taken whole.
/// A blob present but damaged is still a stop when it is read.
pub(super) fn whole(store: &Store, key: ContentHash, record: &StdRecord) -> io::Result<bool> {
    if record.prebuilt {
        return Ok(true);
    }
    for blob in &record.lent {
        if !store.has_blob(blob.address)? {
            return Ok(false);
        }
    }
    for i in 0..record.parts.len() {
        if !store.has_keyed_blob(code_name(key, i)?)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn part_name(key: ContentHash, i: usize) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-part.v1", &(key, i as u64))
}

pub(super) fn code_name(key: ContentHash, i: usize) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-code.v1", &(key, i as u64))
}

/// Where `std-product` publishes its image's prebuilt release std, inside
/// the image's store.
pub const PREBUILT: &str = "release-std";

/// What a release std's lowering reads besides its units: the toolchain and
/// variant its key names. A side is lowered under `SIDE_INSTANCE_LIMIT`,
/// whatever a program's own limit.
pub(super) struct Generator<'a> {
    pub(super) codegen: hirsel_core_ids::CodegenProfile,
    pub(super) compiler: hirsel_core_ids::CompilerIdentity,
    pub(super) target: &'a str,
    pub(super) observe_charge: bool,
    pub(super) recording: bool,
    pub(super) track_pack_owners: bool,
    pub(super) pack_module: bool,
    /// A capture build's std (`docs/capture-build.md`): its bodies hold
    /// capture frames, so no other build's side serves it.
    pub(super) capture: bool,
}

impl<'a> Generator<'a> {
    pub(super) fn of(options: &'a NativeOptions) -> Self {
        Self {
            codegen: options.codegen,
            compiler: options.compiler,
            target: &options.target,
            observe_charge: options.logical_charge_report.is_some(),
            recording: options.recording,
            track_pack_owners: options.output_kind != hirsel_core_layout::OutputKind::Executable,
            pack_module: options.output_kind == hirsel_core_layout::OutputKind::Module,
            capture: options.capture,
        }
    }

    /// The toolchain and variant a side's code is a function of besides its
    /// units: every side of one kin is lowered by the same generator. The
    /// runtime a program links is not one: the side's code reads none of it.
    pub(super) fn kin(&self, llvm: ContentHash) -> io::Result<ContentHash> {
        let compiler = self.compiler.0;
        let mut kin = crate::native::key(
            "hirsel.core-std-kin.v2",
            &(
                STD_SCHEMA,
                compiler,
                llvm,
                self.target,
                self.codegen,
                self.observe_charge,
                self.recording,
                self.track_pack_owners,
                !hirsel_llvm_lazy::core::facts_enabled(),
            ),
        )?;
        if self.pack_module {
            kin = crate::native::key("hirsel.core-std-kin.v2", &(kin, "hirsel.pack-module.v1"))?;
        }
        // A capture build appends its tag; any other kin is as it was.
        if self.capture {
            return crate::native::key(
                "hirsel.core-std-kin.v2",
                &(kin, hirsel_core_ir::capture::KEY_TAG),
            );
        }
        Ok(kin)
    }
}

/// The name the key of the side prebuilt for `kin` is stored under.
pub(super) fn prebuilt_name(kin: ContentHash) -> io::Result<ContentHash> {
    crate::native::key("hirsel.core-std-prebuilt.v1", &kin)
}

/// A side's key: its kin's, its roots', its own units' content, and the
/// digest of each file its units' sites name, which their annexes do not
/// hold.
pub(super) fn side_key(
    kin: ContentHash,
    prebuilt: bool,
    roots: &[Identity],
    units: &[(Identity, ContentHash)],
    files: &[(&str, ContentHash)],
) -> io::Result<ContentHash> {
    crate::native::key(
        "hirsel.core-std-side.v4",
        &(kin, prebuilt, roots, units, files),
    )
}

/// The files a side's record binds, with their digests, in path order.
pub(super) fn record_files(record: &StdRecord) -> Vec<(&str, ContentHash)> {
    (record.points.iter())
        .map(|(file, (digest, _))| (file.as_str(), *digest))
        .collect()
}

impl StdSide {
    pub(crate) fn lent_key(&self) -> Option<ContentHash> {
        match self.lent.as_slice() {
            [] => None,
            [one] => Some(one.address),
            frames => Some(ContentHash::of_parts(
                "hirsel.std-lending-modules.v1",
                frames.iter().map(|blob| blob.address.0.as_slice()),
            )),
        }
    }

    /// The inliner reads the original bitcode. The store verifies the frame
    /// against the same record that supplies its content address to cache keys.
    pub(crate) fn lent_bytes(&self) -> Result<Vec<u8>, NativeStop> {
        let mut modules = Vec::with_capacity(self.lent.len());
        for &blob in &self.lent {
            let frame = self
                .parts
                .store
                .as_ref()
                .expect("a std side with lent bodies has a store")
                .get_blob(blob)?
                .ok_or_else(|| {
                    NativeStop::Entry("the release std's lent bodies are missing".into())
                })?;
            modules.push(decompress(&frame)?);
        }
        if modules.len() <= 1 {
            return Ok(modules.pop().unwrap_or_default());
        }
        hirsel_llvm_lazy::join_lent(&modules).map_err(|message| NativeStop::Emit {
            definition: self
                .parts
                .instance
                .as_ref()
                .expect("a nonempty std side")
                .definition
                .clone(),
            message,
        })
    }
}

/// The rows of `rows` that name a file a site of `units` is in.
pub(super) fn named_rows<'a>(
    names: impl Iterator<Item = &'a std::sync::Arc<str>>,
    rows: &[SourceRow],
) -> Result<Vec<SourceRow>, NativeStop> {
    let mut files = BTreeSet::new();
    for name in names {
        if !files.contains(&**name) {
            files.insert(std::sync::Arc::clone(name));
        }
    }
    files
        .into_iter()
        .map(|path| {
            let digest = crate::source_delta::file_digest(rows, &path).ok_or_else(|| {
                NativeStop::Entry(format!("no source row for an annex site's file {path}"))
            })?;
            Ok(SourceRow { path, digest })
        })
        .collect()
}

#[cfg(test)]
mod frame_laws {
    use super::*;

    /// A stored prebuilt object whose frame header records more than a std
    /// frame holds is refused before anything is reserved for it.
    #[test]
    fn a_prebuilt_frame_recording_past_the_limit_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::cas(dir.path()).unwrap();
        let key = ContentHash([7; 32]);
        let blob = store.put_blob(&hirsel_zstd::forged_frame(1 << 40)).unwrap();
        let adjacency = Adjacency {
            defined: Vec::new(),
            referenced: Vec::new(),
        };
        store.put_keyed_value(key, &(blob, &adjacency)).unwrap();
        let refused = read_prebuilt_object(&store, key).err().unwrap();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidData);
        assert!(refused.to_string().contains("over the limit"), "{refused}");
    }
}

#[cfg(feature = "native-test-fixtures")]
pub fn without_lent(std: StdSide) -> StdSide {
    StdSide {
        lent: Default::default(),
        ..std
    }
}
