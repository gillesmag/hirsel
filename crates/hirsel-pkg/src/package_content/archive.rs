mod library_frame;
use super::*;
use crate::package_docs::{DOCS, DOCS_LIMIT, DocsDigest, PackageDocs};
use crate::publication_closure::{BundleReader, Key, LIBRARY, LOCK, write_header};
#[cfg(test)]
use crate::publication_closure::{MAGIC, VERSION};
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use zstd_safe::{DCtx, DParameter, InBuffer, OutBuffer};

const WINDOW_LOG: u32 = 23;
const WINDOW_LIMIT: u64 = 1 << WINDOW_LOG;
const COMPRESSION_LEVEL: i32 = 19;
const FRAME_HEADER_MAX: usize = 18;
const NOT_ONE_FRAME: &str = "not one Zstandard frame";
const FRAME_LIMIT: usize = 65 << 20;

/// Maximum simultaneous frame payload, Zstd streaming workspace and I/O scratch.
pub fn frame_reader_bytes() -> u64 {
    // This query is provided by the statically linked libzstd. Its window is
    // exactly the decoder's WindowLogMax. No dictionary is installed.
    unsafe extern "C" {
        fn ZSTD_estimateDStreamSize(window_size: usize) -> usize;
    }
    // SAFETY: libzstd accepts a window size by value and borrows no pointers.
    let workspace = unsafe { ZSTD_estimateDStreamSize(WINDOW_LIMIT as usize) };
    (CONTENT_LIMIT + workspace + DCtx::out_size() + FRAME_READ_BUFFER + 2 * FRAME_HEADER_MAX) as u64
}

const FRAME_READ_BUFFER: usize = 8192;

pub fn frame_encoder() -> Result<hirsel_zstd::Encoder, String> {
    hirsel_zstd::Encoder::new(COMPRESSION_LEVEL, Some(WINDOW_LOG))
}

impl PackageArchive {
    pub fn expect_root(&self, expected: &Id, pin: Root, source: &str) -> Result<(), String> {
        if self.head != pin {
            return Err(format!(
                "{expected}: {source} holds {}, but the binding pins {pin}",
                self.head
            ));
        }
        check_identity(expected, pin, &self.entries[&self.head].content.id)
    }

    /// Opens the package archive at `path`; `toolchain` admits a toolchain package's own
    /// bare name, as [`Content::decode_as`] does.
    pub fn open(path: &Path, toolchain: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let read = || -> Result<Self, Box<dyn std::error::Error>> {
            let file = archive_file(path, ARCHIVE_LIMIT)?;
            let (archive, _) = Self::read(file, toolchain)?;
            Ok(archive)
        };
        read().map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// Verify an archive and atomically publish that exact byte image.
    pub fn prepare_closure(
        path: &Path,
        output: &Path,
        byte_limit: usize,
        package_limit: usize,
    ) -> io::Result<()> {
        crate::fs::atomic_write_with(
            output,
            |staged| {
                let limit = byte_limit.min(ARCHIVE_LIMIT);
                let mut source = archive_file(path, limit)
                    .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?
                    .take(limit as u64 + 1);
                if io::copy(&mut source, staged)? > limit as u64 {
                    return Err(io::Error::other(format!(
                        "{}: over the limit of {limit} bytes",
                        path.display()
                    )));
                }
                staged.rewind()?;
                Self::read_bounded(BufReader::new(staged), false, limit, package_limit)
                    .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
                Ok(())
            },
            #[cfg(hirsel_fault_laws)]
            None,
        )
    }

    /// The archive `pack` writes: the closure, then the head's docs entry when it has one.
    pub fn encode(
        head: Root,
        entries: &BTreeMap<Root, Library>,
        docs: Option<&PackageDocs>,
    ) -> Result<Vec<u8>, String> {
        let mut encoder = frame_encoder()?;
        Self::encode_frames(head, entries, docs, |bytes, frame| {
            encoder.encode_into(frame, bytes)
        })
    }

    /// Embedded archives enter their parent's source identity. RFC 8878 raw blocks
    /// have a fixed representation independent of compressor versions and settings.
    /// Publisher documents never enter a source identity, so the docs entry is left out.
    pub fn embedded_bytes(&self) -> Result<Vec<u8>, String> {
        Self::encode_frames(self.head, &self.entries, None, |bytes, frame| {
            const BLOCK: usize = 128 << 10;
            // Four-byte content size and a 128 KiB window, no checksum or dictionary.
            frame.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x80, 0x38]);
            frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            let mut blocks = bytes.chunks(BLOCK).peekable();
            while let Some(block) = blocks.next() {
                let last = u32::from(blocks.peek().is_none());
                let header = ((block.len() as u32) << 3) | last;
                frame.extend_from_slice(&header.to_le_bytes()[..3]);
                frame.extend_from_slice(block);
            }
            Ok(())
        })
    }

    fn encode_frames(
        head: Root,
        entries: &BTreeMap<Root, Library>,
        docs: Option<&PackageDocs>,
        mut encode: impl FnMut(&[u8], &mut Vec<u8>) -> Result<(), String>,
    ) -> Result<Vec<u8>, String> {
        if entries.len() > PACKAGE_LIMIT {
            return Err(format!("over the limit of {PACKAGE_LIMIT} packages"));
        }
        if let Some(docs) = docs
            && docs.root() != head
        {
            return Err(format!("docs entry documents {}, not {head}", docs.root()));
        }
        let mut out = Writer::new(ARCHIVE_LIMIT);
        check_library_closure(head, entries)?;
        let count = entries.len() + usize::from(docs.is_some());
        write_header(key(head), count, |bytes| out.raw(bytes));
        let mut compressed = Vec::new();
        let mut total = 0;
        for (root, library) in entries {
            let bytes = &library.encoded;
            total += bytes.len();
            if total > ARCHIVE_LIMIT {
                return Err("entries inflate past 512 MiB".into());
            }
            compressed.clear();
            encode(bytes, &mut compressed)?;
            key(*root).write(|bytes| out.raw(bytes));
            out.frame(&compressed);
            if out.exceeded {
                break;
            }
        }
        // Kind 12 sorts after every library key, so the docs entry is last.
        if let Some(docs) = docs {
            docs_key(docs.digest()).write(|bytes| out.raw(bytes));
            out.frame(docs.payload());
        }
        out.finish()
    }

    pub fn decode_as(bytes: Bytes, toolchain: bool) -> Result<Self, String> {
        if bytes.len() > ARCHIVE_LIMIT {
            return Err(format!("over the limit of {ARCHIVE_LIMIT} bytes"));
        }
        Self::read(io::Cursor::new(bytes), toolchain).map(|(archive, _)| archive)
    }

    /// Decodes a bounded archive from a file or an HTTP response. Each entry's root is
    /// hashed as bytes come out of its decompressor.
    pub fn read(reader: impl Read, toolchain: bool) -> Result<(Self, usize), String> {
        Self::read_bounded(
            BufReader::new(reader),
            toolchain,
            ARCHIVE_LIMIT,
            PACKAGE_LIMIT,
        )
    }

    pub fn read_bounded(
        reader: impl BufRead,
        toolchain: bool,
        canonical_limit: usize,
        package_limit: usize,
    ) -> Result<(Self, usize), String> {
        let mut input = BundleReader::open(reader, ARCHIVE_LIMIT)?;
        let head = Root(input.key(|kind| kind == LIBRARY)?.digest);
        let count = input.number()?;
        if count == 0 {
            return Err("no packages".into());
        }
        let package_limit = package_limit.min(PACKAGE_LIMIT);
        // One more entry than the package limit may be the head's docs entry.
        if count > package_limit + 1 {
            return Err(format!("over the limit of {package_limit} packages"));
        }
        let mut entries = BTreeMap::new();
        let mut docs = None;
        let mut total = 0;
        let mut decoder = DCtx::try_create().ok_or("could not allocate a Zstandard decoder")?;
        decoder
            .set_parameter(DParameter::WindowLogMax(WINDOW_LOG))
            .map_err(zstd_safe::get_error_name)?;
        for index in 0..count {
            let (claimed, len, payload) = input.entry(|kind| kind == LIBRARY || kind == DOCS)?;
            if claimed.kind == DOCS {
                // Keys are strictly increasing, so a second docs entry follows this one.
                if docs.is_some() {
                    return Err("more than one docs entry".into());
                }
                docs = Some(docs_entry(DocsDigest(claimed.digest), head, payload, len)?);
                continue;
            }
            if entries.len() == package_limit {
                return Err(format!("over the limit of {package_limit} packages"));
            }
            let root = Root(claimed.digest);
            let library = library_entry(
                root,
                payload,
                len,
                index,
                &mut total,
                canonical_limit.min(ARCHIVE_LIMIT),
                &mut decoder,
                toolchain && root == head,
            )?;
            entries.insert(root, library);
        }
        let offset = input.end()?;
        check_library_closure(head, &entries)?;
        Ok((
            Self {
                head,
                entries,
                docs,
            },
            offset,
        ))
    }
}

/// The docs entry of a closure bundle: bounded before allocation, then the authenticated
/// reader checks the key's digest and the head root.
fn docs_entry(
    digest: DocsDigest,
    head: Root,
    payload: impl Read,
    len: usize,
) -> Result<PackageDocs, String> {
    let refused = |refusal| format!("docs entry: {refusal}");
    if len > DOCS_LIMIT {
        return Err(refused(crate::package_docs::DocsRefusal::TooLarge));
    }
    let mut bytes = Vec::with_capacity(len);
    payload
        .take(len as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() != len {
        return Err(format!(
            "docs entry ends after {} of {len} bytes",
            bytes.len()
        ));
    }
    PackageDocs::verify(digest, head, &bytes).map_err(refused)
}

/// One library entry of a closure bundle: inflate within the limits, hash against its
/// key and decode under section 1.
#[allow(clippy::too_many_arguments)]
fn library_entry(
    claimed: Root,
    payload: impl Read,
    len: usize,
    index: usize,
    total: &mut usize,
    canonical_limit: usize,
    decoder: &mut DCtx<'_>,
    toolchain: bool,
) -> Result<Library, String> {
    let (root, encoded) = entry(
        payload,
        Some(len),
        total,
        canonical_limit,
        decoder,
        |_, _, _| {},
    )
    .map_err(|error| format!("bad compressed entry {index}: {error}"))?;
    if root != claimed {
        return Err(format!(
            "closure key {claimed} does not match computed {root}"
        ));
    }
    decode_verified(root, encoded, toolchain)
}

fn decode_verified(root: Root, encoded: Bytes, toolchain: bool) -> Result<Library, String> {
    let running = crate::installed::running_version().map_err(|error| error.to_string())?;
    if let Some(required) = Content::unsatisfied_minimum(&encoded, running) {
        let subject = Content::minimum_subject(&encoded).map_or_else(
            || root.to_string(),
            |(id, version)| format!("{id} {version}"),
        );
        return Err(format!(
            "{subject} requires Hirsel {required} or later; this is Hirsel {running}\n  {}",
            hirsel_core_ids::hirsel_version::minimum_remedy()
        ));
    }
    let content = Content::decode_for(&encoded, toolchain, running)?;
    Ok(Library { content, encoded })
}

/// A workspace lock with the content of every published root it pins, as one closure
/// bundle rooted at the lock (CAC-1 kind 11). Reading verifies the whole inventory.
pub struct LockArchive {
    pub lock: Vec<u8>,
    pub entries: BTreeMap<Root, Library>,
}

impl LockArchive {
    pub fn encode(lock: &[u8], entries: &BTreeMap<Root, Library>) -> Result<Vec<u8>, String> {
        if entries.len() > PACKAGE_LIMIT {
            return Err(format!("over the limit of {PACKAGE_LIMIT} packages"));
        }
        let lock_key = Key {
            kind: LOCK,
            digest: archive_digest(lock),
        };
        let mut encoder = frame_encoder()?;
        let mut out = Writer::new(ARCHIVE_LIMIT);
        write_header(lock_key, entries.len() + 1, |bytes| out.raw(bytes));
        let mut compressed = Vec::new();
        for (root, library) in entries {
            encoder.encode_into(&mut compressed, &library.encoded)?;
            key(*root).write(|bytes| out.raw(bytes));
            out.frame(&compressed);
        }
        lock_key.write(|bytes| out.raw(bytes));
        out.frame(lock);
        out.finish()
    }

    pub fn open(path: &Path) -> io::Result<Result<Self, String>> {
        match archive_file(path, ARCHIVE_LIMIT) {
            Ok(file) => Ok(Self::read(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Err(error),
            Err(error) if error.raw_os_error().is_none() => Ok(Err(error.to_string())),
            Err(error) => Err(error),
        }
    }

    pub fn read(reader: impl Read) -> Result<Self, String> {
        let mut input = BundleReader::open(BufReader::new(reader), ARCHIVE_LIMIT)?;
        let root = input.key(|kind| kind == LOCK)?;
        let count = input.number()?;
        if count == 0 {
            return Err("no entries".into());
        }
        if count - 1 > PACKAGE_LIMIT {
            return Err(format!("over the limit of {PACKAGE_LIMIT} packages"));
        }
        let mut entries = BTreeMap::new();
        let mut lock = None;
        let mut total = 0;
        let mut decoder = DCtx::try_create().ok_or("could not allocate a Zstandard decoder")?;
        decoder
            .set_parameter(DParameter::WindowLogMax(WINDOW_LOG))
            .map_err(zstd_safe::get_error_name)?;
        for index in 0..count {
            let (claimed, len, mut payload) =
                input.entry(|kind| kind == LIBRARY || kind == LOCK)?;
            if claimed.kind == LIBRARY {
                let root = Root(claimed.digest);
                let library = library_entry(
                    root,
                    payload,
                    len,
                    index,
                    &mut total,
                    ARCHIVE_LIMIT,
                    &mut decoder,
                    false,
                )?;
                entries.insert(root, library);
                continue;
            }
            let mut bytes = Vec::new();
            payload.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            if bytes.len() != len {
                return Err(format!(
                    "lock entry ends after {} of {len} bytes",
                    bytes.len()
                ));
            }
            if claimed != root || archive_digest(&bytes) != root.digest {
                return Err("lock entry does not match the archive's lock digest".into());
            }
            lock = Some(bytes);
        }
        input.end()?;
        let lock = lock.ok_or("no lock entry")?;
        let pinned = crate::package_lock::published_roots(&lock)
            .map_err(|error| format!("lock entry is invalid: {error}"))?;
        for (root, id) in &pinned {
            let library = entries
                .get(root)
                .ok_or_else(|| format!("archive lacks {root}, which the lock pins as {id}"))?;
            check_identity(id, *root, &library.content.id)?;
        }
        if let Some(extra) = entries.keys().find(|root| !pinned.contains_key(root)) {
            return Err(format!(
                "archive holds {extra}, which the lock does not pin"
            ));
        }
        Ok(Self { lock, entries })
    }
}

pub(crate) fn archive_file(path: &Path, limit: usize) -> io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    if meta.len() > limit as u64 {
        return Err(io::Error::other(format!("over the limit of {limit} bytes")));
    }
    Ok(file)
}

fn key(root: Root) -> Key {
    Key {
        kind: LIBRARY,
        digest: root.0,
    }
}

fn docs_key(digest: DocsDigest) -> Key {
    Key {
        kind: DOCS,
        digest: digest.0,
    }
}

fn entry(
    mut frame: impl Read,
    len: Option<usize>,
    total: &mut usize,
    canonical_limit: usize,
    decoder: &mut DCtx<'_>,
    mut observe: impl FnMut(&Vec<u8>, usize, &DCtx<'_>),
) -> Result<(Root, Bytes), String> {
    let mut header = [0; FRAME_HEADER_MAX];
    let header = if let Some(len) = len {
        let header = &mut header[..len.min(FRAME_HEADER_MAX)];
        frame.read_exact(header).map_err(frame_read_error)?;
        header
    } else {
        let mut length = 0;
        while length < header.len() {
            let read = frame
                .read(&mut header[length..])
                .map_err(frame_read_error)?;
            if read == 0 {
                break;
            }
            length += read;
        }
        &mut header[..length]
    };
    let (size, normalized) = frame_header(header)?;
    *total += size;
    if *total > canonical_limit {
        return Err(format!("entries inflate past {canonical_limit} bytes"));
    }

    let mut encoded = frame_buffer(size);
    let frame_len = len.map(|len| len - header.len() + normalized.len());
    let normalized_len = normalized.len();
    let mut compressed =
        BufReader::with_capacity(FRAME_READ_BUFFER, io::Cursor::new(normalized).chain(frame));
    let mut consumed = 0;
    let mut chunk = vec![0; DCtx::out_size()];
    observe(&encoded, chunk.capacity(), decoder);
    let mut hash = Root::hasher(size);
    loop {
        let data = compressed.fill_buf().map_err(frame_read_error)?;
        if data.is_empty() {
            return Err(NOT_ONE_FRAME.into());
        }
        let mut input = InBuffer { src: data, pos: 0 };
        let available = chunk.len().min(size - encoded.len() + 1);
        let mut output = OutBuffer::around(&mut chunk[..available]);
        let status = decoder.decompress_stream(&mut output, &mut input);
        let produced = output.pos();
        let inflated = encoded.len() + produced;
        if inflated > size {
            return Err(format!("inflates to {inflated} bytes, not {size}"));
        }
        match status {
            Err(code) => {
                let reason = match zstd_safe::get_error_name(code) {
                    "Restored data doesn't match checksum" => "checksum mismatch".to_owned(),
                    _ => NOT_ONE_FRAME.to_owned(),
                };
                return Err(reason);
            }
            Ok(remaining) => {
                let read = input.pos;
                consumed += read;
                compressed.consume(read);
                let bytes = &chunk[..produced];
                hash.update(bytes);
                if inflated > encoded.capacity() {
                    // Vec's automatic doubling can cross even the format limit.
                    let capacity = inflated.max(2 * encoded.capacity()).min(size);
                    encoded.reserve_exact(capacity - encoded.len());
                }
                encoded.extend_from_slice(bytes);
                observe(&encoded, chunk.capacity(), decoder);
                if remaining == 0 {
                    if let Some(len) = frame_len {
                        if consumed != len {
                            return Err(NOT_ONE_FRAME.into());
                        }
                    } else {
                        if consumed + header.len() > FRAME_LIMIT + normalized_len {
                            return Err("compressed frame exceeds 65 MiB".into());
                        }
                        if !compressed.fill_buf().map_err(frame_read_error)?.is_empty() {
                            return Err(NOT_ONE_FRAME.into());
                        }
                    }
                    if inflated != size {
                        return Err(format!("inflates to {inflated} bytes, not {size}"));
                    }
                    break;
                }
            }
        }
    }
    Ok((Root::finish(hash), encoded.into()))
}

fn frame_read_error(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        NOT_ONE_FRAME.into()
    } else {
        error.to_string()
    }
}

fn frame_header(header: &[u8]) -> Result<(usize, Vec<u8>), String> {
    if !header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Err(NOT_ONE_FRAME.into());
    }
    let size = zstd_safe::get_frame_content_size(header)
        .map_err(|_| NOT_ONE_FRAME)?
        .ok_or("no content size")?;
    if size > CONTENT_LIMIT as u64 {
        return Err(format!("content size {size} over 64 MiB"));
    }
    let descriptor = header[4];
    let single_segment = descriptor & 0x20 != 0;
    let window = if single_segment {
        size
    } else {
        let descriptor = header[5];
        let base = 1u64 << (10 + (descriptor >> 3));
        base + (base / 8) * u64::from(descriptor & 7)
    };
    if window > WINDOW_LIMIT {
        return Err(format!("window {window} over 8 MiB"));
    }
    if zstd_safe::get_dict_id_from_frame(header).is_some() {
        return Err("needs a dictionary".into());
    }
    // The decoder reports size mismatches as generic corruption before yielding the
    // last block. Validate the declared size ourselves while reading the same blocks.
    // A single-segment frame has no window descriptor. Round its window up to an
    // encodable value: the output cap still limits all available history to size.
    let window_descriptor = if single_segment {
        ((window.max(1024).next_power_of_two().ilog2() - 10) << 3) as u8
    } else {
        header[5]
    };
    let dict_start = if single_segment { 5 } else { 6 };
    let dict_end = dict_start + [0, 1, 2, 4][usize::from(descriptor & 3)];
    let size_len = match descriptor >> 6 {
        0 => 1,
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let mut normalized = header[..4].to_vec();
    normalized.extend([descriptor & 0x1f, window_descriptor]);
    normalized.extend_from_slice(&header[dict_start..dict_end]);
    normalized.extend_from_slice(&header[dict_end + size_len..]);
    Ok((size as usize, normalized))
}

fn frame_buffer(size: usize) -> Vec<u8> {
    Vec::with_capacity(size.min(64 << 10))
}

#[test]
fn frame_buffer_reserves_at_most_64_kib_before_decoding() {
    assert!(frame_buffer(CONTENT_LIMIT).capacity() <= 64 << 10);
    assert_eq!(frame_buffer(19).capacity(), 19);
}

#[test]
fn reviewed_short_reads() {
    short_reads::matrix();
    for unsupported in [
        &b"\x19hirsel.package-archive.v2"[..],
        &b"HIRSCLOS\x02"[..],
        &b"HIRSCLOS\x01\x03"[..],
    ] {
        let error = PackageArchive::read(unsupported, false).err().unwrap();
        assert!(error.starts_with("Unsupported("), "{error}");
    }
}

// tools/decoder-fuzz/BUCK builds this crate's test configuration with the
// libFuzzer callback for nightly discovery. No other build compiles it.
#[cfg(all(test, fuzzing))]
#[path = "../../../../tools/decoder-fuzz/host_target.rs"]
mod host_target;
#[cfg(all(test, fuzzing))]
use short_reads::discovered;

#[cfg(test)]
mod short_reads {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Limits {
        initial_output_bytes: usize,
        max_output_bytes: usize,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Setup {
        lengths: Vec<String>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Schedule {
        max_read: Option<usize>,
    }
    #[derive(Deserialize)]
    #[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
    enum Expected {
        Decoded {
            root: String,
            bytes: usize,
            package: String,
        },
        Refused {
            reason: String,
            output: String,
        },
    }

    struct Reads<'a> {
        bytes: &'a [u8],
        max: usize,
        calls: usize,
        forced_short: usize,
    }
    impl Read for Reads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = buf.len().min(self.bytes.len());
            let len = available.min(self.max);
            self.forced_short += usize::from(len < available);
            self.calls += usize::from(len > 0);
            self.bytes.read(&mut buf[..len])
        }
    }

    impl<'a> Reads<'a> {
        fn new(bytes: &'a [u8], schedule: &Schedule) -> Self {
            let max = schedule.max_read.unwrap_or(usize::MAX);
            assert!(max > 0);
            Self {
                bytes,
                max,
                calls: 0,
                forced_short: 0,
            }
        }
    }

    /// What one read exercised, beyond the answer the predicate checked.
    struct Exercised {
        calls: usize,
        forced_short: bool,
        /// The output buffer's capacity before the first output and after the last.
        buffer: Option<(usize, usize)>,
    }

    /// The owner predicate for one frame read: the output buffer's bounds at
    /// every step and the stated answer. A refusal's `output` of "any" leaves
    /// open whether output preceded it, which depends on the read schedule.
    fn check_frame(
        id: &str,
        limits: &Limits,
        expected: &Expected,
        frame: &[u8],
        schedule: &Schedule,
        known: bool,
    ) -> Exercised {
        let mut reader = Reads::new(frame, schedule);
        let mut observations = Vec::new();
        let decoded = Library::read_frame_observed(
            &mut reader,
            known.then_some(frame.len() as u64),
            None,
            |buf, chunk, decoder| {
                observations.push((buf.len(), buf.capacity(), chunk + decoder.sizeof()));
            },
        );
        let first = observations.first().copied();
        if let Some((first_len, first_cap, _)) = first {
            assert_eq!(first_len, 0, "{id}");
            assert!(
                first_cap <= limits.initial_output_bytes,
                "{id}: {first_cap}"
            );
        }
        for &(len, cap, workspace) in &observations {
            let first_cap = first.unwrap().1;
            assert!(
                len <= cap && cap <= first_cap.max(2 * len) && cap <= limits.max_output_bytes,
                "{id}: {len} output bytes, {cap} reserved, {workspace} codec workspace bytes"
            );
            assert!(workspace >= DCtx::out_size(), "{id}");
        }
        let (last_len, last_cap, workspace) = observations.last().copied().unwrap_or_default();
        eprintln!(
            "{id} known={known} max_read={:?} reads={} output={last_len} capacity={:?}..{last_cap} codec_workspace={workspace}",
            schedule.max_read,
            reader.calls,
            first.map(|first| first.1)
        );
        match expected {
            Expected::Decoded {
                root,
                bytes,
                package,
            } => {
                let (actual, library) = decoded.unwrap_or_else(|e| panic!("{id}: {e}"));
                assert!(reader.bytes.is_empty(), "{id}");
                assert_eq!(&actual.to_string(), root, "{id}");
                assert_eq!(&library.content.id.to_string(), package, "{id}");
                assert_eq!(last_len, *bytes, "{id}");
                assert!(
                    last_cap <= *bytes,
                    "{id}: {last_cap} reserved for {bytes} bytes"
                );
                let (canonical_root, canonical) =
                    library.content.inventory().unwrap().encode().unwrap();
                assert_eq!(canonical_root, actual, "{id}");
                assert_eq!(canonical.as_slice(), &library.encoded[..], "{id}");
            }
            Expected::Refused { reason, output } => {
                assert_eq!(&decoded.err().expect("frame accepted"), reason, "{id}");
                assert!(matches!(output.as_str(), "some" | "none" | "any"), "{id}");
                if output != "any" {
                    assert_eq!(last_len > 0, output == "some", "{id}");
                }
            }
        }
        Exercised {
            calls: reader.calls,
            forced_short: reader.forced_short > 0,
            buffer: first.map(|first| (first.1, last_cap)),
        }
    }

    /// The owner predicate for the archive reader over the same frame. It
    /// returns the archive's refusal for the caller's stated reason.
    fn check_archive(
        id: &str,
        expected: &Expected,
        frame: &[u8],
        schedule: &Schedule,
    ) -> (bool, Option<String>) {
        let mut wrapped = Writer::new(ARCHIVE_LIMIT);
        let root = match expected {
            Expected::Decoded { root, .. } => Root::parse(root).unwrap(),
            Expected::Refused { .. } => {
                let mut decoder = DCtx::create();
                entry(
                    frame,
                    Some(frame.len()),
                    &mut 0,
                    ARCHIVE_LIMIT,
                    &mut decoder,
                    |_, _, _| {},
                )
                .map_or(Root([0; 32]), |(root, _)| root)
            }
        };
        wrapped.raw(MAGIC);
        wrapped.raw(&[VERSION, LIBRARY]);
        wrapped.raw(&root.0);
        wrapped.number(1);
        wrapped.raw(&[LIBRARY]);
        wrapped.raw(&root.0);
        wrapped.frame(frame);
        let mut wrapped = wrapped.finish().unwrap();
        let mut reader = Reads::new(&wrapped, schedule);
        let archive = PackageArchive::read(&mut reader, false);
        let forced_short = reader.forced_short > 0;
        match expected {
            Expected::Decoded { root, .. } => {
                let (archive, consumed) = archive.unwrap_or_else(|e| panic!("{id}: {e}"));
                assert_eq!(&archive.head.to_string(), root, "{id}");
                assert_eq!(archive.entries.len(), 1, "{id}");
                assert_eq!(consumed, wrapped.len(), "{id}");
                assert!(reader.bytes.is_empty(), "{id}");
                wrapped.push(0);
                assert_eq!(
                    PackageArchive::read(&wrapped[..], false).err().unwrap(),
                    format!("trailing bytes at {consumed}"),
                    "{id}"
                );
                (forced_short, None)
            }
            Expected::Refused { .. } => (
                forced_short,
                Some(
                    archive
                        .err()
                        .unwrap_or_else(|| panic!("{id}: archive accepted")),
                ),
            ),
        }
    }

    const DISCOVERY_LIMITS: Limits = Limits {
        initial_output_bytes: 64 << 10,
        max_output_bytes: CONTENT_LIMIT,
    };

    /// Discovery's entry to the owner predicates. An arbitrary input has no
    /// reviewed answer, so the contiguous read of the declared length gives
    /// it and every other cell of the reviewed matrix must agree: a short
    /// read, an undeclared length and the archive reader. `expect` is a
    /// declared status that the answer must also meet. Returns the answer.
    pub(super) fn discovered(frame: &[u8], max_read: usize, expect: Option<&str>) -> String {
        let id = "discovered";
        let mut inflated = 0;
        let answer =
            Library::read_frame_observed(frame, Some(frame.len() as u64), None, |buf, _, _| {
                inflated = buf.len()
            });
        let (expected, observation) = match answer {
            Ok((root, library)) => (
                Expected::Decoded {
                    root: root.to_string(),
                    bytes: inflated,
                    package: library.content.id.to_string(),
                },
                format!("decoded {root} {inflated}"),
            ),
            Err(reason) => (
                Expected::Refused {
                    output: "any".into(),
                    reason: reason.clone(),
                },
                format!("refused {reason}"),
            ),
        };
        if let Some(expect) = expect {
            let status = observation.split(' ').next().unwrap();
            assert_eq!(status, expect, "{id}: declared status");
        }
        let schedules = [
            Schedule { max_read: None },
            Schedule {
                max_read: Some(max_read),
            },
        ];
        for schedule in &schedules {
            for known in [true, false] {
                check_frame(id, &DISCOVERY_LIMITS, &expected, frame, schedule, known);
            }
            let (_, refusal) = check_archive(id, &expected, frame, schedule);
            if let (Expected::Refused { reason, .. }, Some(refusal)) = (&expected, refusal) {
                // A frame that inflates and holds no package content is refused
                // by the content decoder, whose reason the archive does not prefix.
                assert!(
                    refusal == format!("bad compressed entry 0: {reason}") || &refusal == reason,
                    "{id}: archive refused with {refusal:?}, the frame with {reason:?}"
                );
            }
        }
        observation
    }

    type FrameCase = hirsel_reviewed_corpus::Case<Limits, Setup, Expected, Schedule>;

    pub(super) fn matrix() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../hirsel-reviewed-corpus/fixtures/archive.json");
        let cases: Vec<(FrameCase, Vec<u8>)> = hirsel_reviewed_corpus::read(
            &std::fs::read(path).unwrap(),
            "archive",
            "reviewed_short_reads",
            "zstd-frame",
            "package-content-v7",
        )
        .unwrap();
        let mut success_cells = 0;
        let mut encodings = BTreeSet::new();
        let mut roots = BTreeSet::new();
        let mut truncated = BTreeSet::new();
        let mut asset_refusals = BTreeSet::new();
        for (case, frame) in cases {
            let id = &case.id;
            assert_eq!(case.setup.lengths, ["known", "unknown"], "{id}");
            assert_eq!(case.limits.initial_output_bytes, 64 << 10, "{id}");
            assert_eq!(case.limits.max_output_bytes, CONTENT_LIMIT, "{id}");
            let [contiguous, short] = case.schedules.as_slice() else {
                panic!("{id}: expected two read schedules")
            };
            assert!(
                contiguous.max_read.is_none() && short.max_read.is_some(),
                "{id}"
            );
            let decoded = matches!(case.expected, Expected::Decoded { .. });
            for length in &case.setup.lengths {
                let known = length == "known";
                let read = |schedule: &Schedule| {
                    let read =
                        check_frame(id, &case.limits, &case.expected, &frame, schedule, known);
                    assert_eq!(read.forced_short, schedule.max_read.is_some(), "{id}");
                    let (first_cap, last_cap) = read.buffer.expect("reader reached frame buffer");
                    assert!(
                        !decoded || last_cap > first_cap,
                        "{id}: growth not exercised"
                    );
                    read.calls
                };
                let whole = read(contiguous);
                let split = read(short);
                assert!(split > whole, "{id}: both paths took {whole} reads");
                if decoded {
                    success_cells += 2;
                }
            }
            for schedule in &case.schedules {
                let (forced_short, refusal) = check_archive(id, &case.expected, &frame, schedule);
                match &case.expected {
                    Expected::Decoded { .. } => {
                        assert_eq!(forced_short, schedule.max_read.is_some(), "{id}")
                    }
                    Expected::Refused { reason, output } => {
                        assert!(matches!(output.as_str(), "some" | "none"), "{id}");
                        if id.starts_with("asset-") {
                            assert_eq!(&refusal.unwrap(), reason, "{id}");
                            asset_refusals.insert(id.clone());
                        } else {
                            let message = format!("bad compressed entry 0: {reason}");
                            assert_eq!(refusal.unwrap(), message, "{id}");
                            truncated.insert(output.clone());
                        }
                    }
                }
            }
            if let Expected::Decoded { root, .. } = case.expected {
                roots.insert(root);
                encodings.insert(frame);
            }
        }
        assert_eq!(success_cells, 8);
        assert_eq!(encodings.len(), 2);
        assert_eq!(roots.len(), 1);
        assert_eq!(truncated.len(), 2);
        assert_eq!(asset_refusals.len(), 5);
    }
}
