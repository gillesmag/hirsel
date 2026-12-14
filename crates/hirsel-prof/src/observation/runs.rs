use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use hirsel_observation_format::{HEADER_BYTES, payload_bytes};

use crate::profile::Result;

pub(super) const DEFAULT_RUN_BUDGET_BYTES: usize = 16 * 1024 * 1024;
pub(super) const DEFAULT_MAX_FANIN: usize = 64;

const IO_BUFFER_BYTES: usize = 64 * 1024;
const MERGE_READER_BYTES: usize = 16 * 1024;
const PREFIX_BYTES: usize = 8 + HEADER_BYTES;

#[derive(Clone, Copy)]
struct RunEntry {
    ts: u64,
    seq: u64,
    offset: u32,
    len: u32,
}

pub(super) struct RunWriter {
    budget_bytes: usize,
    max_fanin: usize,
    bytes: Vec<u8>,
    entries: Vec<RunEntry>,
    files: Vec<File>,
    spilled_runs: usize,
    peak_buffer_bytes: usize,
}

impl RunWriter {
    pub(super) fn new(budget_bytes: usize, max_fanin: usize) -> Self {
        Self {
            budget_bytes: budget_bytes.max(1),
            max_fanin: max_fanin.max(2),
            bytes: Vec::new(),
            entries: Vec::new(),
            files: Vec::new(),
            spilled_runs: 0,
            peak_buffer_bytes: 0,
        }
    }

    pub(super) fn push(
        &mut self,
        ts: u64,
        seq: u64,
        header: &[u8; HEADER_BYTES],
        payload: &[u8],
    ) -> Result<()> {
        let record_len = HEADER_BYTES + payload.len();
        let record_mem = record_len + size_of::<RunEntry>();
        let current_mem = self.bytes.len() + self.entries.len() * size_of::<RunEntry>();
        if !self.entries.is_empty() && current_mem.saturating_add(record_mem) > self.budget_bytes {
            self.spill()?;
        }
        let offset = u32::try_from(self.bytes.len()).map_err(|_| "run buffer exceeds u32")?;
        let len = u32::try_from(record_len).map_err(|_| "record exceeds u32")?;
        self.bytes.extend_from_slice(header);
        self.bytes.extend_from_slice(payload);
        self.entries.push(RunEntry {
            ts,
            seq,
            offset,
            len,
        });
        let used = self.bytes.len() + self.entries.len() * size_of::<RunEntry>();
        self.peak_buffer_bytes = self.peak_buffer_bytes.max(used);
        Ok(())
    }

    fn spill(&mut self) -> Result<()> {
        self.entries
            .sort_unstable_by_key(|entry| (entry.ts, entry.seq));
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, tempfile::tempfile()?);
        for entry in &self.entries {
            writer.write_all(&entry.seq.to_le_bytes())?;
            let start = entry.offset as usize;
            let end = start + entry.len as usize;
            writer.write_all(&self.bytes[start..end])?;
        }
        let mut file = writer.into_inner().map_err(|error| error.into_error())?;
        file.seek(SeekFrom::Start(0))?;
        self.files.push(file);
        self.spilled_runs += 1;
        self.bytes.clear();
        self.entries.clear();
        if self.files.len() >= self.max_fanin {
            self.compact()?;
        }
        Ok(())
    }

    fn compact(&mut self) -> Result<()> {
        let inputs = std::mem::take(&mut self.files);
        let mut writer = BufWriter::with_capacity(IO_BUFFER_BYTES, tempfile::tempfile()?);
        merge_raw_files(&inputs, |seq, header, payload| {
            writer.write_all(&seq.to_le_bytes())?;
            writer.write_all(header)?;
            writer.write_all(payload)?;
            Ok(())
        })?;
        let mut merged = writer.into_inner().map_err(|error| error.into_error())?;
        merged.seek(SeekFrom::Start(0))?;
        self.files.push(merged);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<SortedRuns> {
        if self.files.is_empty() {
            self.entries
                .sort_unstable_by_key(|entry| (entry.ts, entry.seq));
            return Ok(SortedRuns::Memory {
                bytes: self.bytes,
                entries: self.entries,
                peak_buffer_bytes: self.peak_buffer_bytes,
            });
        }
        if !self.entries.is_empty() {
            self.spill()?;
        }
        Ok(SortedRuns::Spilled {
            files: self.files,
            spilled_runs: self.spilled_runs,
            peak_buffer_bytes: self.peak_buffer_bytes,
        })
    }
}

pub(super) enum SortedRuns {
    Memory {
        bytes: Vec<u8>,
        entries: Vec<RunEntry>,
        #[cfg_attr(not(test), allow(dead_code))]
        peak_buffer_bytes: usize,
    },
    Spilled {
        files: Vec<File>,
        #[cfg_attr(not(test), allow(dead_code))]
        spilled_runs: usize,
        #[cfg_attr(not(test), allow(dead_code))]
        peak_buffer_bytes: usize,
    },
}

impl SortedRuns {
    #[cfg(test)]
    pub(super) fn spill_stats(&self) -> (usize, usize) {
        match self {
            Self::Memory {
                peak_buffer_bytes, ..
            } => (0, *peak_buffer_bytes),
            Self::Spilled {
                spilled_runs,
                peak_buffer_bytes,
                ..
            } => (*spilled_runs, *peak_buffer_bytes),
        }
    }

    pub(super) fn for_each_raw(
        &self,
        mut visit: impl FnMut(&[u8; HEADER_BYTES], &[u8]) -> Result<()>,
    ) -> Result<()> {
        match self {
            Self::Memory { bytes, entries, .. } => {
                for entry in entries {
                    let start = entry.offset as usize;
                    let end = start + entry.len as usize;
                    let slice = &bytes[start..end];
                    let header: &[u8; HEADER_BYTES] = slice[..HEADER_BYTES].try_into()?;
                    visit(header, &slice[HEADER_BYTES..])?;
                }
                Ok(())
            }
            Self::Spilled { files, .. } => {
                merge_raw_files(files, |_, header, payload| visit(header, payload))
            }
        }
    }
}

struct HeapItem {
    ts: u64,
    seq: u64,
    run: usize,
    header: [u8; HEADER_BYTES],
    payload: Vec<u8>,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        (self.ts, self.seq) == (other.ts, other.seq)
    }
}

impl Eq for HeapItem {}

impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.ts, other.seq).cmp(&(self.ts, self.seq))
    }
}

fn read_run_record(
    reader: &mut BufReader<File>,
    header: &mut [u8; HEADER_BYTES],
    payload: &mut Vec<u8>,
) -> Result<Option<(u64, u64)>> {
    let mut prefix = [0u8; PREFIX_BYTES];
    match reader.read_exact(&mut prefix) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let seq = u64::from_le_bytes(prefix[..8].try_into()?);
    header.copy_from_slice(&prefix[8..]);
    let ts = u64::from_le_bytes(header[..8].try_into()?);
    let words = usize::from(u16::from_le_bytes(header[14..16].try_into()?));
    let bytes = u32::from_le_bytes(header[16..20].try_into()?) as usize;
    let size = payload_bytes(words, bytes).ok_or("invalid runtime observation record length")?;
    payload.resize(size, 0);
    reader.read_exact(payload)?;
    Ok(Some((ts, seq)))
}

fn merge_raw_files(
    files: &[File],
    mut visit: impl FnMut(u64, &[u8; HEADER_BYTES], &[u8]) -> Result<()>,
) -> Result<()> {
    let mut readers = Vec::with_capacity(files.len());
    let mut heap = BinaryHeap::with_capacity(files.len());
    for (run, file) in files.iter().enumerate() {
        let mut cloned = file.try_clone()?;
        cloned.seek(SeekFrom::Start(0))?;
        let mut reader = BufReader::with_capacity(MERGE_READER_BYTES, cloned);
        let mut header = [0u8; HEADER_BYTES];
        let mut payload = Vec::new();
        if let Some((ts, seq)) = read_run_record(&mut reader, &mut header, &mut payload)? {
            heap.push(HeapItem {
                ts,
                seq,
                run,
                header,
                payload,
            });
        }
        readers.push(reader);
    }
    while let Some(mut item) = heap.pop() {
        visit(item.seq, &item.header, &item.payload)?;
        if let Some((ts, seq)) =
            read_run_record(&mut readers[item.run], &mut item.header, &mut item.payload)?
        {
            item.ts = ts;
            item.seq = seq;
            heap.push(item);
        }
    }
    Ok(())
}
