//! Stream a drafted reach record into a scratch file in canonical order so
//! neither the instance table nor the assembled record lives in RAM during
//! linking.
use super::*;
use std::io::Write;

/// One counted section's lengths and concatenated elements' bytes.
#[derive(Default)]
struct Vector {
    ends: Vec<u32>,
    blob: Vec<u8>,
}

/// A record whose payload does not fit u32 offsets: none is written.
struct Overflow;

impl Vector {
    fn push(&mut self, bytes: &[u8]) -> Result<(), Overflow> {
        self.blob.extend_from_slice(bytes);
        self.ends
            .push(u32::try_from(self.blob.len()).map_err(|_| Overflow)?);
        Ok(())
    }
    fn encode<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Overflow> {
        self.push(&encode_element(value))
    }
    fn byte_len(&self) -> Result<usize, Overflow> {
        u32::try_from(self.ends.len()).map_err(|_| Overflow)?;
        Ok(4 + 4 * (self.ends.len() + 1) + self.blob.len())
    }
    fn write_to(self, w: &mut impl Write) -> io::Result<()> {
        w.write_all(&(self.ends.len() as u32).to_le_bytes())?;
        w.write_all(&0u32.to_le_bytes())?;
        for end in self.ends {
            w.write_all(&end.to_le_bytes())?;
        }
        w.write_all(&self.blob)
    }
}

/// A pre-encoded reach record held on disk until linking produces its final head.
pub(crate) struct Staged {
    _dir: crate::store::Scratch,
    pub(super) path: std::path::PathBuf,
}

/// Stream the record's sections into a scratch file in canonical order so
/// neither the instance table nor the assembled record lives in RAM during
/// linking. Equal content gives equal bytes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn stage_record<'a>(
    store: &Store,
    prior: Option<&'a Reach>,
    head: &Head,
    constants: &'a [DefPath],
    draft: &'a Draft,
    instances: &'a [Fresh],
    closures: &[Arc<Closure>],
    entry: &EntryLink,
    places: &[crate::native_sources::SourceRow<'a>],
    foreign: &'a BTreeSet<Identity>,
) -> io::Result<Option<Staged>> {
    let dir = store.scratch()?;
    let inst_path = dir.path().join("instances.bin");
    let record_path = dir.path().join("reach.bin");
    let mut path_bytes = Vector::default();
    let mut row_bytes = Vector::default();
    let mut paths: Vec<&'a DefPath> = vec![];
    let graph: Vec<u8> = match draft {
        Draft::Walked { rows, graph } => {
            for (path, row) in rows {
                if path_bytes.encode(path).is_err() || row_bytes.encode(row).is_err() {
                    return Ok(None);
                }
                paths.push(path);
            }
            let mut out = vec![];
            let edges: usize = graph.iter().map(|n| n.edges.len()).sum();
            let Ok(n) = u32::try_from(graph.len()) else {
                return Ok(None);
            };
            out.extend_from_slice(&n.to_le_bytes());
            let mut first = 0u32;
            for node in graph {
                let flags = node.body as u32 | (node.unavailable as u32) << 1;
                for word in [node.row, flags, first] {
                    out.extend_from_slice(&word.to_le_bytes());
                }
                first += node.edges.len() as u32;
            }
            let Ok(m) = u32::try_from(edges) else {
                return Ok(None);
            };
            out.extend_from_slice(&m.to_le_bytes());
            for node in graph {
                for &(row, body) in &node.edges {
                    out.extend_from_slice(&(row << 1 | body as u32).to_le_bytes());
                }
            }
            out
        }
        Draft::Patched { rows: patch } => {
            let prior = prior.expect("a patched vector has its record");
            let mut patch = patch.iter().peekable();
            for i in 0..prior.rows() {
                if path_bytes.push(prior.element(Section::Paths, i)).is_err() {
                    return Ok(None);
                }
                paths.push(prior.path(i));
                let step = match patch.next_if(|(at, _)| *at == i) {
                    Some((_, row)) => row_bytes.encode(row),
                    None => row_bytes.push(prior.element(Section::Rows, i)),
                };
                if step.is_err() {
                    return Ok(None);
                }
            }
            prior.section(Section::Graph).to_vec()
        }
    };
    let mut numbers: rustc_hash::FxHashMap<&'a DefPath, u32> = Default::default();
    numbers.reserve(paths.len() + instances.len());
    numbers.extend(paths.iter().enumerate().map(|(i, p)| (*p, i as u32)));
    let mut index = |path: &'a DefPath| -> Result<u32, Overflow> {
        let next = u32::try_from(paths.len()).map_err(|_| Overflow)?;
        Ok(*numbers.entry(path).or_insert_with(|| {
            paths.push(path);
            next
        }))
    };
    let mut constant_bytes = vec![];
    for path in constants {
        let Ok(i) = index(path) else {
            return Ok(None);
        };
        constant_bytes.extend_from_slice(&i.to_le_bytes());
    }
    let mut inst_ends: Vec<u32> = Vec::with_capacity(instances.len());
    let mut inst_blob_len = 0u32;
    {
        let mut w = io::BufWriter::new(std::fs::File::create(&inst_path)?);
        for e in instances {
            let Ok(definition) = index(&e.identity.definition) else {
                return Ok(None);
            };
            let Ok(items) = e
                .items
                .iter()
                .map(&mut index)
                .collect::<Result<Vec<_>, _>>()
            else {
                return Ok(None);
            };
            let encoded = encode_element(&StoredEntry {
                definition,
                dictionaries: &e.identity.dictionaries,
                closure_hashes: &e.identity.closures,
                own: e.own,
                body: e.body,
                pass: Arc::clone(&e.pass),
                location: e.location,
                object: e.object,
                debug: e.debug,
                definitions: e.definitions.clone(),
                children: &e.children,
                slots: &e.slots,
                signatures: &e.signatures,
                adapters: &e.adapters,
                described: &e.described,
                items: &items,
                closures: &e.closures,
            });
            let Ok(len) = u32::try_from(encoded.len()) else {
                return Ok(None);
            };
            let Some(next) = inst_blob_len.checked_add(len) else {
                return Ok(None);
            };
            w.write_all(&encoded)?;
            inst_blob_len = next;
            inst_ends.push(inst_blob_len);
        }
        w.flush()?;
    }
    let mut placed = vec![];
    for row in places {
        let Ok(i) = index(row.path) else {
            return Ok(None);
        };
        placed.push((i, row));
    }
    let Ok(foreign_len) = u32::try_from(foreign.len()) else {
        return Ok(None);
    };
    let mut foreign_bytes = foreign_len.to_le_bytes().to_vec();
    for identity in foreign {
        let Ok(i) = index(&identity.definition) else {
            return Ok(None);
        };
        foreign_bytes.extend_from_slice(&i.to_le_bytes());
    }
    for path in &paths[path_bytes.ends.len()..] {
        if path_bytes.encode(*path).is_err() {
            return Ok(None);
        }
    }
    let mut place_bytes = vec![0u8; paths.len() * PLACE];
    for (i, row) in placed {
        write_place(&mut place_bytes, i as usize, row);
    }
    let mut closure_bytes = Vector::default();
    for closure in closures {
        if closure_bytes.encode(closure).is_err() {
            return Ok(None);
        }
    }
    let link = encode_element(entry);
    let Ok(inst_n) = u32::try_from(inst_ends.len()) else {
        return Ok(None);
    };
    let inst_section_len = 4 + 4 * (inst_ends.len() + 1) + inst_blob_len as usize;
    let Ok(lens) = (|| -> Result<[usize; SECTIONS], Overflow> {
        Ok([
            path_bytes.byte_len()?,
            row_bytes.byte_len()?,
            constant_bytes.len(),
            graph.len(),
            inst_section_len,
            closure_bytes.byte_len()?,
            link.len(),
            place_bytes.len(),
            foreign_bytes.len(),
        ])
    })() else {
        return Ok(None);
    };
    let total = HEAD + lens.iter().copied().sum::<usize>();
    if u32::try_from(total).is_err() {
        return Ok(None);
    }
    let mut w = io::BufWriter::new(std::fs::File::create(&record_path)?);
    let mut header = Vec::with_capacity(HEAD);
    head.encode(&mut header);
    let mut offset = HEAD;
    for len in lens {
        header.extend_from_slice(&(offset as u32).to_le_bytes());
        header.extend_from_slice(&(len as u32).to_le_bytes());
        offset += len;
    }
    w.write_all(&header)?;
    path_bytes.write_to(&mut w)?;
    row_bytes.write_to(&mut w)?;
    w.write_all(&constant_bytes)?;
    w.write_all(&graph)?;
    w.write_all(&inst_n.to_le_bytes())?;
    w.write_all(&0u32.to_le_bytes())?;
    for end in inst_ends {
        w.write_all(&end.to_le_bytes())?;
    }
    io::copy(&mut std::fs::File::open(&inst_path)?, &mut w)?;
    let _ = std::fs::remove_file(&inst_path);
    closure_bytes.write_to(&mut w)?;
    w.write_all(&link)?;
    w.write_all(&place_bytes)?;
    w.write_all(&foreign_bytes)?;
    w.flush()?;
    Ok(Some(Staged {
        _dir: dir,
        path: record_path,
    }))
}
