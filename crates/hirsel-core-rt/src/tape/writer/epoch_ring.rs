//! Live bounded flight-recorder spool ring (`HIRSEL_RECORD_KEEP_EPOCHS=K`).
//!
//! Spools root, blobs, opaque headers, and active/kept child streams inside a
//! private staging directory beside the destination tape path. When finished
//! child `#(K+1)` completes (`END`), finished child `#1`'s spool file is
//! unlinked immediately and replaced in memory by its `(stream_id, parent,
//! spawn_index)` tombstone. On flush/exit, the surviving streams and
//! transitively reachable blobs are assembled atomically onto the destination
//! path and the staging directory is removed.
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::super::{IoError, format};

static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

fn io_err(err: io::Error) -> IoError {
    let code = err.raw_os_error().unwrap_or(libc::EIO);
    IoError {
        tag: 5,
        code: code as u32,
    }
}

fn read_at_retry(file: &File, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read_at(buf, offset) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            res => return res,
        }
    }
}

fn create_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

fn create_staging_dir(final_path: &Path) -> io::Result<PathBuf> {
    let parent = final_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base = final_path
        .file_name()
        .unwrap_or(OsStr::new("tape"))
        .to_string_lossy();
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = STAGING_SEQ.fetch_add(1, Relaxed);
        let dir = parent.join(format!(".{base}.hirsel-epochs-{pid}-{seq}"));
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique epoch staging directory",
    ))
}

struct ActiveSpool {
    file: File,
    path: PathBuf,
    parent_stream: u32,
    spawn_index: u64,
}

struct FinishedSpool {
    stream_id: u32,
    path: PathBuf,
    parent_stream: u32,
    spawn_index: u64,
}

pub(super) struct EpochRing {
    final_path: PathBuf,
    staging_dir: PathBuf,
    keep_epochs: usize,
    tape_id: Option<[u8; 16]>,
    root_path: PathBuf,
    root_file: Option<File>,
    root_ended: bool,
    blobs_path: PathBuf,
    blobs_file: Option<File>,
    has_blobs: bool,
    blobs_truncated: bool,
    opaque_path: PathBuf,
    opaque_file: Option<File>,
    has_opaque: bool,
    active: HashMap<u32, ActiveSpool>,
    finished: VecDeque<FinishedSpool>,
    truncated: Vec<(u32, PathBuf)>,
    pruned: Vec<(u32, u32, u64)>,
    assembled: bool,
}

impl EpochRing {
    pub(super) fn new(final_path: PathBuf, keep_epochs: usize) -> Result<Self, IoError> {
        let staging_dir = create_staging_dir(&final_path).map_err(io_err)?;
        let root_path = staging_dir.join("root.spool");
        let blobs_path = staging_dir.join("blobs.spool");
        let opaque_path = staging_dir.join("opaque.spool");
        let root_file = create_private_file(&root_path).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            io_err(e)
        })?;
        let blobs_file = create_private_file(&blobs_path).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            io_err(e)
        })?;
        let opaque_file = create_private_file(&opaque_path).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            io_err(e)
        })?;
        Ok(Self {
            final_path,
            staging_dir,
            keep_epochs,
            tape_id: None,
            root_path,
            root_file: Some(root_file),
            root_ended: false,
            blobs_path,
            blobs_file: Some(blobs_file),
            has_blobs: false,
            blobs_truncated: false,
            opaque_path,
            opaque_file: Some(opaque_file),
            has_opaque: false,
            active: HashMap::new(),
            finished: VecDeque::new(),
            truncated: Vec::new(),
            pruned: Vec::new(),
            assembled: false,
        })
    }

    pub(super) fn is_root_ended(&self) -> bool {
        self.root_ended
    }

    pub(super) fn is_assembled(&self) -> bool {
        self.assembled
    }

    pub(super) fn write_blocks(&mut self, blocks: &[super::Block]) -> Result<(), (usize, IoError)> {
        for (idx, block) in blocks.iter().enumerate() {
            if let Err(err) = self.write_one(&block.bytes) {
                return Err((idx, err));
            }
        }
        Ok(())
    }

    fn write_one(&mut self, bytes: &[u8]) -> Result<(), IoError> {
        if bytes.len() < format::BLOCK_HEAD + format::BLOCK_CHECK {
            return Err(IoError {
                tag: 5,
                code: libc::EINVAL as u32,
            });
        }
        let flags = bytes[0];
        let stream_id = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let seq = u64::from_le_bytes(bytes[8..16].try_into().unwrap());

        if stream_id == 0 {
            if seq == 0 {
                let start = format::BLOCK_HEAD + format::TAPE_ID_AT;
                if let Some(id_slice) = bytes.get(start..start + 16) {
                    self.tape_id = Some(id_slice.try_into().unwrap());
                }
            }
            let file = self.root_file.as_mut().ok_or(IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?;
            file.write_all(bytes).map_err(io_err)?;
            if flags == format::END {
                self.root_ended = true;
            }
            return Ok(());
        }

        if stream_id == format::BLOB_STREAM {
            let file = self.blobs_file.as_mut().ok_or(IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?;
            file.write_all(bytes).map_err(io_err)?;
            self.has_blobs = true;
            if flags == format::TRUNCATED {
                self.blobs_truncated = true;
            }
            return Ok(());
        }

        if flags == format::OPAQUE {
            let file = self.opaque_file.as_mut().ok_or(IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?;
            file.write_all(bytes).map_err(io_err)?;
            self.has_opaque = true;
            return Ok(());
        }

        // Recorded helper stream (`stream_id >= 1`).
        if seq == 0 {
            let payload_start = format::BLOCK_HEAD;
            if bytes.len() < payload_start + 12 + format::BLOCK_CHECK {
                return Err(IoError {
                    tag: 5,
                    code: libc::EINVAL as u32,
                });
            }
            let parent_stream =
                u32::from_le_bytes(bytes[payload_start..payload_start + 4].try_into().unwrap());
            let spawn_index = u64::from_le_bytes(
                bytes[payload_start + 4..payload_start + 12]
                    .try_into()
                    .unwrap(),
            );
            let path = self.staging_dir.join(format!("stream-{stream_id}.spool"));
            let mut file = create_private_file(&path).map_err(io_err)?;
            file.write_all(bytes).map_err(io_err)?;
            self.active.insert(
                stream_id,
                ActiveSpool {
                    file,
                    path,
                    parent_stream,
                    spawn_index,
                },
            );
            return Ok(());
        }

        if let Some(spool) = self.active.get_mut(&stream_id) {
            spool.file.write_all(bytes).map_err(io_err)?;
        } else {
            return Err(IoError {
                tag: 5,
                code: libc::ENOENT as u32,
            });
        }

        if flags == format::END {
            if let Some(done) = self.active.remove(&stream_id) {
                drop(done.file);
                self.finished.push_back(FinishedSpool {
                    stream_id,
                    path: done.path,
                    parent_stream: done.parent_stream,
                    spawn_index: done.spawn_index,
                });
                while self.finished.len() > self.keep_epochs {
                    if let Some(evicted) = self.finished.pop_front() {
                        let _ = fs::remove_file(&evicted.path);
                        self.pruned.push((
                            evicted.stream_id,
                            evicted.parent_stream,
                            evicted.spawn_index,
                        ));
                    }
                }
            }
        } else if flags == format::TRUNCATED
            && let Some(cut_spool) = self.active.remove(&stream_id)
        {
            drop(cut_spool.file);
            self.truncated.push((stream_id, cut_spool.path));
        }
        Ok(())
    }

    /// Assemble the final single-file tape atomically onto `final_path` and
    /// remove the private staging directory.
    pub(super) fn assemble(&mut self) -> Result<(), IoError> {
        if self.assembled {
            return Ok(());
        }
        self.assembled = true;

        // Close all open spool file descriptors before reading/copying.
        self.root_file = None;
        self.blobs_file = None;
        self.opaque_file = None;
        let mut surviving_helpers: Vec<(u32, PathBuf)> = Vec::new();
        for spool in self.finished.drain(..) {
            surviving_helpers.push((spool.stream_id, spool.path));
        }
        surviving_helpers.append(&mut self.truncated);
        for (stream_id, active) in self.active.drain() {
            drop(active.file);
            surviving_helpers.push((stream_id, active.path));
        }
        surviving_helpers.sort_by_key(|&(id, _)| id);

        let result = self.assemble_inner(&surviving_helpers);
        let _ = fs::remove_dir_all(&self.staging_dir);
        result
    }

    fn assemble_inner(&mut self, surviving_helpers: &[(u32, PathBuf)]) -> Result<(), IoError> {
        let Some(tape_id) = self.tape_id else {
            return Ok(());
        };

        // 1. Collect referenced blob digests across root and every surviving helper stream.
        let mut root_digests: BTreeSet<[u8; 32]> = BTreeSet::new();
        {
            let root_f = File::open(&self.root_path).map_err(io_err)?;
            let d = format::prune::collect_spool_blob_digests(&tape_id, 0, |off, buf| {
                read_at_retry(&root_f, off, buf)
            })
            .map_err(|_| IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?;
            root_digests.extend(d);
        }
        for (stream_id, path) in surviving_helpers {
            let hf = File::open(path).map_err(io_err)?;
            let d = format::prune::collect_spool_blob_digests(&tape_id, *stream_id, |off, buf| {
                read_at_retry(&hf, off, buf)
            })
            .map_err(|_| IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?;
            root_digests.extend(d);
        }

        // 2. Transitive BFS over blobs.spool to retain only reachable blobs.
        let reachable_blobs = if self.has_blobs && !root_digests.is_empty() {
            let bf = File::open(&self.blobs_path).map_err(io_err)?;
            let blob_index =
                format::prune::index_blob_blocks(tape_id, |off, buf| read_at_retry(&bf, off, buf))
                    .map_err(|_| IoError {
                        tag: 5,
                        code: libc::EIO as u32,
                    })?;
            let allow_missing = self.blobs_truncated || blob_index.is_partial();
            format::prune::collect_reachable_blobs(
                &blob_index,
                &root_digests,
                allow_missing,
                |off, buf| read_at_retry(&bf, off, buf),
            )
            .map_err(|_| IoError {
                tag: 5,
                code: libc::EIO as u32,
            })?
        } else {
            std::collections::BTreeMap::new()
        };

        // 3. Split root.spool raw blocks into header (seq 0), middle blocks, and optional END block.
        let root_raw = fs::read(&self.root_path).map_err(io_err)?;
        let (header_block, root_mid, root_end) = split_root_blocks(&root_raw).ok_or(IoError {
            tag: 5,
            code: libc::EIO as u32,
        })?;

        // 4. Write assembled single-file tape in the staging dir, then atomically rename onto final_path.
        let assembled_path = self.staging_dir.join("assembled.tape");
        {
            let out_file = create_private_file(&assembled_path).map_err(io_err)?;
            let mut writer = BufWriter::new(out_file);

            // (a) Block 0 (Header)
            writer.write_all(header_block).map_err(io_err)?;

            // (b) Transitive reachable BLOB_STREAM blocks (re-numbered seq = 0, 1, ...)
            let blob_seq =
                format::prune::write_reachable_blobs(&tape_id, &reachable_blobs, |block| {
                    writer.write_all(block)
                })
                .map_err(io_err)?;
            if self.blobs_truncated {
                let marker = format::stream_block(
                    &tape_id,
                    format::TRUNCATED,
                    format::BLOB_STREAM,
                    blob_seq,
                    &[],
                );
                writer.write_all(&marker).map_err(io_err)?;
            }

            // (c) PRUNED tombstones for evicted epochs
            self.pruned.sort_by_key(|&(stream_id, _, _)| stream_id);
            for &(stream_id, parent_stream, spawn_index) in &self.pruned {
                let tombstone = format::prune::pruned_tombstone_block(
                    &tape_id,
                    stream_id,
                    parent_stream,
                    spawn_index,
                );
                writer.write_all(&tombstone).map_err(io_err)?;
            }

            // (d) OPAQUE header blocks
            if self.has_opaque {
                let mut of = File::open(&self.opaque_path).map_err(io_err)?;
                io::copy(&mut of, &mut writer).map_err(io_err)?;
            }

            // (e) Surviving helper streams
            for (_, path) in surviving_helpers {
                let mut hf = File::open(path).map_err(io_err)?;
                io::copy(&mut hf, &mut writer).map_err(io_err)?;
            }

            // (f) Root stream non-END blocks, followed by stream 0's END block very last
            for block in root_mid {
                writer.write_all(block).map_err(io_err)?;
            }
            if let Some(end_block) = root_end {
                writer.write_all(end_block).map_err(io_err)?;
            }
            writer.flush().map_err(io_err)?;
        }

        fs::rename(&assembled_path, &self.final_path).map_err(io_err)?;
        Ok(())
    }
}

impl Drop for EpochRing {
    fn drop(&mut self) {
        if !self.assembled {
            let _ = self.assemble();
        }
    }
}

/// Partition raw concatenated stream-0 blocks into `(block_0, non_end_blocks, end_block)`.
fn split_root_blocks(raw: &[u8]) -> Option<(&[u8], Vec<&[u8]>, Option<&[u8]>)> {
    let mut at = 0usize;
    let mut blocks = Vec::new();
    while at < raw.len() {
        if raw.len() - at < format::BLOCK_HEAD + format::BLOCK_CHECK {
            break;
        }
        let len = u32::from_le_bytes(raw[at + 16..at + 20].try_into().unwrap()) as usize;
        let size = format::BLOCK_HEAD + len + format::BLOCK_CHECK;
        if raw.len() - at < size {
            break;
        }
        blocks.push(&raw[at..at + size]);
        at += size;
    }
    let mut iter = blocks.into_iter();
    let header = iter.next()?;
    let mut mid = Vec::new();
    let mut end = None;
    for blk in iter {
        if blk[0] == format::END {
            end = Some(blk);
        } else {
            mid.push(blk);
        }
    }
    Some((header, mid, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tape::format::{
        Args, BlobKind, CanonicalValue, Chooser, END, Encoder, Ending, Entry, Frame, Grants,
        Header, HelperEnding, HelperOutcome, Index, Out, Status, TapeKind, Value, blob_digest,
        block, encode_shared_payload, op, put_varint, stream_block, verify::verify,
    };

    fn make_blob(raw: &[u8]) -> ([u8; 32], Vec<u8>) {
        let mut canon = Vec::new();
        put_varint(&mut canon, 8);
        canon.extend_from_slice(&[0u8; 8]);
        put_varint(&mut canon, 1);
        canon.push(0);
        put_varint(&mut canon, raw.len() as u64);
        canon.extend_from_slice(raw);
        let body = encode_shared_payload(8, &[[0, 0, 1, 1]], &canon);
        let d = blob_digest(BlobKind::SharedPayload, &body);
        (d, body)
    }

    fn shared_val(d: [u8; 32]) -> Vec<u8> {
        let mut v = Vec::new();
        put_varint(&mut v, 8);
        v.extend_from_slice(&[0u8; 8]);
        put_varint(&mut v, 1);
        v.push(1);
        v.push(1);
        put_varint(&mut v, 1);
        v.extend_from_slice(&0u32.to_le_bytes());
        put_varint(&mut v, 1);
        v.extend_from_slice(&d);
        put_varint(&mut v, 0);
        v
    }

    #[test]
    fn epoch_ring_evicts_spools_immediately_and_assembles_gc_tape() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("flight.tape");
        // Create 0-byte placeholder just like Tape::open does.
        File::create(&final_path).unwrap();

        let tape_id = [0x88u8; 16];
        let revision = [0x99u8; 32];
        let root_stream = crate::tape::writer::Stream::new_bounded(final_path.clone(), 2, None)
            .expect("bounded stream");
        let blobs = root_stream.blob_handle(tape_id);

        let header = Header {
            kind: TapeKind::Run(Grants::default()),
            tape_id,
            identity: b"app@1/main/main".to_vec(),
            revision,
            charge_policy: 0,
            limit: 65_536,
            bound: 0,
            chooser: Chooser::Fifo,
            arg: Vec::new(),
        };
        let hdr_blk = block(&tape_id, 0, 0, &header.encode(revision).unwrap());
        assert!(crate::tape::writer::push(
            &root_stream,
            hdr_blk,
            0,
            0,
            false
        ));

        // 5 sequential epochs: 0..2 will be evicted, 3..4 kept!
        // Epoch 0 creates live_d (also passed to epoch 4) + dead_d (only in epoch 0).
        let (live_d, live_body) = make_blob(b"live-from-epoch-0-for-epoch-4");
        let (dead_d, dead_body) = make_blob(b"dead-only-in-epoch-0");
        assert!(blobs.push(live_d, BlobKind::SharedPayload, &live_body));
        assert!(blobs.push(dead_d, BlobKind::SharedPayload, &dead_body));

        let desc = [hirsel_core_ids::CODE_IDENTITY_VERSION, b'e'];
        let plain = [0u8, 0u8];
        let mut root_spawns = Vec::new();
        for epoch in 0u64..5 {
            let sid = (epoch + 1) as u32;
            let helper = root_stream.helper(epoch);
            let val = if epoch == 0 {
                shared_val(dead_d)
            } else if epoch == 4 {
                shared_val(live_d)
            } else {
                plain.to_vec()
            };
            let mut sa = Vec::new();
            put_varint(&mut sa, desc.len() as u64);
            sa.extend_from_slice(&desc);
            sa.extend_from_slice(&4096u64.to_le_bytes());
            sa.extend(Value::decode(&val).unwrap().canonical());
            root_spawns.push((sid, Args::of(&sa)));

            let mut ebody = Vec::new();
            put_varint(&mut ebody, desc.len() as u64);
            ebody.extend_from_slice(&desc);
            ebody.extend_from_slice(&4096u64.to_le_bytes());
            ebody.push(0);
            ebody.extend_from_slice(&val);
            let entry = Entry::decode(0, epoch, ebody).unwrap();
            let mut hbuf = Vec::new();
            assert!(entry.encode(&mut hbuf).is_empty());
            assert!(crate::tape::writer::push(
                &helper,
                stream_block(&tape_id, 0, sid, 0, &hbuf),
                0,
                0,
                false,
            ));
            let mut enc = Encoder::default();
            let (end_f, _) = enc
                .frame(&Frame::HelperEnd {
                    gap: 0,
                    ending: HelperEnding::encode(
                        &HelperOutcome::Returned(CanonicalValue::decode(&plain).unwrap()),
                        0,
                        0,
                    ),
                })
                .unwrap();
            assert!(crate::tape::writer::push(
                &helper,
                stream_block(&tape_id, END, sid, 1, &end_f),
                1,
                1,
                true,
            ));
        }

        let mut enc0 = Encoder::default();
        let mut rbuf = Vec::new();
        for (sid, args) in root_spawns {
            let (f, _) = enc0
                .frame(&Frame::Op {
                    task: 0,
                    op: op::UNIT_SPAWN,
                    object: 0,
                    args,
                    out: Out {
                        status: Status::Ok,
                        value: u64::from(sid),
                        ..Out::default()
                    },
                })
                .unwrap();
            rbuf.extend(f);
        }
        let (end0, _) = enc0
            .frame(&Frame::End {
                gap: 0,
                ending: Ending::returned(&0u32.to_le_bytes()),
            })
            .unwrap();
        rbuf.extend(end0);
        assert!(crate::tape::writer::push(
            &root_stream,
            block(&tape_id, END, 1, &rbuf),
            6,
            1,
            true,
        ));

        crate::tape::writer::flush_and_finalize();

        // Only final_path remains in dir (staging dir cleaned up!).
        let entries: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries, vec![OsStr::new("flight.tape")]);

        let f = File::open(&final_path).unwrap();
        let (idx, _) = Index::open(|off, buf| read_at_retry(&f, off, buf)).unwrap();
        assert!(idx.is_complete());
        assert!(!idx.blobs().contains_key(&dead_d));
        assert!(idx.blobs().contains_key(&live_d));

        let rep = verify(|off, buf| read_at_retry(&f, off, buf)).unwrap();
        assert!(rep.is_consistent(), "{:?}", rep.violations);
        assert_eq!(rep.sealed, 3); // root, root.3, root.4
        assert_eq!(rep.pruned, 3); // root.0, root.1, root.2
        assert_eq!(rep.blobs, 1); // only live_d
    }
}
