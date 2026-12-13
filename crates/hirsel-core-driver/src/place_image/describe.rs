//! A Packed image's grant-free Describe runs its admitted Serve entry with
//! Describe launch metadata. The packed machine code contains only the
//! registration and factory, so this launch evaluates the retained CoreIR.
use super::*;
use crate::AssemblyRecord;
use crate::code_admission::{AdmittedModule, ReleaseLease, RuntimeRelease, limits, packed};
use crate::test_eval::Evaluated;
use hirsel_core_eval::{EntryObservations, Nans, Outcome};
use hirsel_core_ids::encoding::{read_compact_prefix, write_compact};
use hirsel_core_ids::launch::Metadata;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_core_layout::{Layout, Tag, case_of};
use hirsel_core_materialize::{Join, PreparedUnit};
use std::io::{self, Write};

impl VerifiedRelease {
    /// Run the admitted Serve entry's Describe branch. The caller supplies the
    /// identity of the Packed image it checked against this release.
    pub fn describe_packed(mut self, launch: &Metadata) -> Result<Evaluated, NativeStop> {
        let (export_index, entry) = self
            .recipe()
            .exports
            .iter()
            .enumerate()
            .find(|(_, export)| export.is_serve())
            .expect("verified Serve");
        let entry = entry.identity.clone();
        let (body, annex) = self.serve_body();
        let decl = EntryDecl {
            unit: false,
            exit: true,
            parameters: annex
                .1
                .clone()
                .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?,
            error: None,
        };
        let result = result_layout(&entry, &decl, &body.module)?;
        let limit = self.recipe().launch.root_limit;
        let export = self.project(export_index, true, AdmittedModule::retain_packed_bytes);
        drop(self);
        let revisions = export
            .addresses
            .iter()
            .map(|(identity, address)| (identity.digest(), hirsel_core_ir::code_revision(*address)))
            .collect();
        let mut join = Join::new(&entry);
        for (identity, unit) in export.units {
            join.add(&identity, Cow::Owned(unit.module.into_module()), FuncId(0))
                .map_err(NativeStop::Entry)?;
        }
        let (module, function) = join.finish().map_err(NativeStop::Entry)?;
        evaluate_description(module, function, result, limit, &revisions, launch)
    }
}

/// The private input from the admitting worker to the bounded inspector.
/// The member bodies are already admitted. The inspector binds their checked
/// constants and uses the same interpreter as a standalone Describe.
#[derive(serde::Serialize, serde::Deserialize)]
struct DescribeInput {
    root: ContentHash,
    digest: ContentHash,
    target: String,
    n_place: u64,
    revision: ContentHash,
    limit: u64,
    entry: Identity,
    decl: EntryDecl,
    revisions: hirsel_core_eval::Revisions,
    chunks: usize,
}

type Constants = Vec<(hirsel_core_ids::DefPath, Arc<hirsel_core_ir::StaticValue>)>;

impl RuntimeRelease {
    /// Stream the admitted Serve closure in pack order without loading or
    /// executing any part of the assembly. The caller owns the assembly's file.
    pub fn write_packed_describe(
        &self,
        lease: &ReleaseLease<'_>,
        record: &AssemblyRecord,
        module: &std::fs::File,
        mut out: impl Write,
        mut checkpoint: impl FnMut() -> io::Result<()>,
    ) -> Result<(), NativeStop> {
        let _phase = crate::meter::trace::span("packed Describe snapshot");
        checkpoint()?;
        let (head, digest) = hirsel_mod::named(module)
            .map_err(|why| NativeStop::Entry(format!("module: {why:?}")))?;
        if !record.packed
            || record.recipe != self.root()
            || lease.root() != self.root()
            || record.recipe_len != self.recipe_bytes().len() as u64
            || head.coreir != self.root()
            || digest != record.digest
        {
            return Err(NativeStop::Entry(
                "the packed assembly does not match the admitted release".into(),
            ));
        }
        let place = self
            .closure
            .place
            .as_ref()
            .ok_or_else(|| NativeStop::Entry("the release is no Place".into()))?;
        let entry = self
            .recipe()
            .serve()
            .expect("admitted Serve")
            .identity
            .clone();
        let export = &self.closure.export;
        let mut members: Vec<_> = export.units.iter().collect();
        members.sort_by_key(|(_, unit)| unit.code.pack);
        let chunks = members.chunk_by(|(_, a), (_, b)| a.code.pack == b.code.pack);
        let header =
            DescribeInput {
                root: self.root(),
                digest,
                target: self.recipe().launch.target.clone(),
                n_place: self.recipe().launch.n_place,
                revision: place.recipe.factory.revision,
                limit: self.recipe().launch.root_limit,
                decl: EntryDecl {
                    unit: false,
                    exit: true,
                    parameters: export.units[&entry].annex.1.clone().ok_or_else(|| {
                        NativeStop::Entry("Serve lacks startup parameters".into())
                    })?,
                    error: None,
                },
                entry,
                revisions: export
                    .addresses
                    .iter()
                    .map(|(id, at)| (id.digest(), hirsel_core_ir::code_revision(*at)))
                    .collect(),
                chunks: chunks.clone().count(),
            };
        write_compact(&mut out, &header)?;
        let packs = &self.recipe().packs;
        let source = lease.body_source(packs);
        for chunk in chunks {
            checkpoint()?;
            let pack = chunk[0].1.code.pack.map(|index| packs[index as usize]);
            write_compact(&mut out, &(pack, chunk.len()))?;
            if let Some(pack) = pack {
                // Admission already checked each member against this content-addressed pack.
                // Give the inspector the pooled rows directly.
                out.write_all(&source.read_verified(ObjectKind::Body, &pack)?)?;
            }
            for (identity, unit) in chunk {
                checkpoint()?;
                let body = unit.code.body;
                write_compact(&mut out, &(identity, &unit.values, body))?;
                if pack.is_none() {
                    out.write_all(&source.read_verified(ObjectKind::Body, &body)?)?;
                }
            }
        }
        checkpoint()?;
        out.flush()?;
        Ok(())
    }
}

/// Run only the launcher's private, admitted inspection input. No grant table
/// or executable is accepted by this entry point.
pub fn evaluate_packed_describe(
    bytes: &[u8],
    root: ContentHash,
    digest: ContentHash,
) -> Result<Evaluated, NativeStop> {
    let (header, mut bytes): (DescribeInput, _) = read_compact_prefix(bytes)?;
    if header.root != root || header.digest != digest {
        return Err(NativeStop::Entry(
            "the Describe input names a different packed assembly".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    let mut join = Join::new(&header.entry);
    let mut result = None;
    // Keep a small number of independent ABI caches across batches. Each
    // worker holds about a MiB of member input, rounded up to whole packs.
    // A loose chunk has no pack size bound, so stream it one unit at a time.
    let width = hirsel_guard::jobs().min(6);
    let mut caches: Vec<_> = (0..width)
        .map(|_| normal::AbiClosureCache::default())
        .collect();
    let mut batch = Vec::new();
    let mut size = 0_u64;
    const GROUP_BYTES: u64 = 1 << 20;
    for _ in 0..header.chunks {
        let ((pack, count), rest): ((Option<ObjectRef>, usize), _) = read_compact_prefix(bytes)?;
        bytes = rest;
        if !batch.is_empty() && (pack.is_none() || (size >= GROUP_BYTES && batch.len() == width)) {
            join_packs(&mut batch, &mut caches, &header, &mut join, &mut result)?;
        }
        let mut chunk = if let Some(pack) = pack {
            Some(DescribePack {
                hash: pack.hash,
                frame: describe_frame(&mut bytes, pack)?,
                members: Vec::new(),
            })
        } else {
            None
        };
        for _ in 0..count {
            let ((identity, values, body), rest): ((Identity, Constants, ObjectRef), _) =
                read_compact_prefix(bytes)?;
            bytes = rest;
            if !seen.insert(identity.clone()) {
                return Err(NativeStop::Entry("duplicate Describe member".into()));
            }
            if let Some(chunk) = &mut chunk {
                chunk.members.push((identity, values, body));
            } else {
                let mut module = normal::assembly_module(describe_frame(&mut bytes, body)?);
                hirsel_code_admission::bind_module_constants(&mut module, &values);
                if identity == header.entry {
                    result = Some(result_layout(&identity, &header.decl, &module)?);
                }
                join.add(&identity, Cow::Owned(module), FuncId(0))
                    .map_err(NativeStop::Entry)?;
            }
        }
        if let Some(chunk) = chunk {
            if batch.is_empty() || size >= GROUP_BYTES {
                batch.push(Vec::new());
                size = 0;
            }
            for (_, _, body) in &chunk.members {
                size = size.saturating_add(body.len);
            }
            batch.last_mut().unwrap().push(chunk);
        }
    }
    join_packs(&mut batch, &mut caches, &header, &mut join, &mut result)?;
    drop(caches);
    if !bytes.is_empty() {
        return Err(NativeStop::Entry("trailing Describe input".into()));
    }
    let (module, function) = join.finish().map_err(NativeStop::Entry)?;
    let launch = Metadata::embedded(Some(digest.0), &header.target, header.n_place, true)
        .with_launch_identity(Some(header.revision.0), true);
    evaluate_description(
        module,
        function,
        result.ok_or_else(|| NativeStop::Entry("the Describe entry is absent".into()))?,
        header.limit,
        &header.revisions,
        &launch,
    )
}

struct DescribePack<'a> {
    hash: ContentHash,
    frame: &'a [u8],
    members: Vec<(Identity, Constants, ObjectRef)>,
}

fn join_packs(
    batch: &mut Vec<Vec<DescribePack<'_>>>,
    caches: &mut [normal::AbiClosureCache],
    header: &DescribeInput,
    join: &mut Join<'_>,
    result: &mut Option<ResultLayout>,
) -> Result<(), NativeStop> {
    let tasks = batch.iter().zip(caches).collect();
    let prepared =
        hirsel_guard::in_order(tasks, |(group, cache)| prepare_packs(group, cache, header))?;
    for (units, layout) in prepared {
        if layout.is_some() {
            *result = layout;
        }
        for unit in units {
            join.add_prepared(unit).map_err(NativeStop::Entry)?;
        }
    }
    batch.clear();
    Ok(())
}

fn prepare_packs<'a>(
    group: &'a [DescribePack<'_>],
    cache: &mut normal::AbiClosureCache,
    header: &DescribeInput,
) -> Result<(Vec<PreparedUnit<'a>>, Option<ResultLayout>), NativeStop> {
    // unbounded-ok: the launcher copies already-admitted packs into a private
    // snapshot and runs this inspector under a process memory limit.
    let budget = limits::local_budget();
    let mut units = Vec::new();
    let mut result = None;
    for chunk in group {
        let pack = packed::decode_pack(chunk.frame, chunk.hash, &budget.debit())?;
        for (identity, values, body) in &chunk.members {
            let index = pack.find_body(body.hash).ok_or_else(|| {
                NativeStop::Entry("the Describe member is absent from its pack".into())
            })?;
            let mut module = pack.unpack_module(index).map_err(AdmissionError::from)?;
            hirsel_code_admission::bind_module_constants(&mut module, values);
            if identity == &header.entry {
                result = Some(result_layout(identity, &header.decl, &module)?);
            }
            units.push(PreparedUnit::new(
                identity,
                Cow::Owned(module),
                FuncId(0),
                cache,
            ));
        }
    }
    Ok((units, result))
}

fn describe_frame<'a>(bytes: &mut &'a [u8], object: ObjectRef) -> io::Result<&'a [u8]> {
    let len = usize::try_from(object.len).map_err(io::Error::other)?;
    let (frame, rest) = bytes
        .split_at_checked(len)
        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
    *bytes = rest;
    Ok(frame)
}

struct ResultLayout {
    size: usize,
    tag: Tag,
    exit: usize,
    grants: usize,
}

fn result_layout(
    entry: &Identity,
    decl: &EntryDecl,
    module: &Module,
) -> Result<ResultLayout, NativeStop> {
    let (abi, _) = crate::native::bound_entry_abi(decl, &entry.definition, module, FuncId(0))
        .map_err(NativeStop::Entry)?;
    let Layout::Fixed(layout) = abi.recipe.layout else {
        return Err(NativeStop::Entry("Serve result has no fixed layout".into()));
    };
    let (Some(tag), Some(exit)) = (layout.tag, abi.exit_offset) else {
        return Err(NativeStop::Entry(
            "Serve must return Result[(), Exit]".into(),
        ));
    };
    Ok(ResultLayout {
        size: layout.size as usize,
        tag,
        exit: exit as usize,
        grants: decl.parameters.len(),
    })
}

fn evaluate_description(
    module: Module,
    function: FuncId,
    layout: ResultLayout,
    limit: u64,
    revisions: &hirsel_core_eval::Revisions,
    launch: &Metadata,
) -> Result<Evaluated, NativeStop> {
    let ResultLayout {
        size,
        tag,
        exit,
        grants,
    } = layout;
    let mut result = vec![0; size];
    let grants = vec![0; grants];
    let (report, _) = hirsel_core_eval::run_entry_with_grants(
        Cow::Owned(module),
        function,
        &grants,
        limit,
        Nans::Canonical,
        Some(&mut result),
        u64::MAX,
        revisions,
        EntryObservations {
            events: false,
            cleanup_trace: false,
        },
        &[],
        Some(launch),
        None,
        None,
        None,
    );
    let mut stderr = report.stderr;
    let status = match report.outcome {
        Outcome::Returned(_) => {
            let mut word = [0; 8];
            let width = tag.width as usize;
            let at = tag.offset as usize;
            word[..width].copy_from_slice(&result[at..at + width]);
            if case_of(&tag, u64::from_le_bytes(word)) == 0 {
                0
            } else {
                match result[exit] {
                    status @ 1..=100 => i32::from(status),
                    _ => 1,
                }
            }
        }
        Outcome::Failed(_) => {
            for head in report.heads {
                stderr.extend_from_slice(head.as_bytes());
                stderr.push(b'\n');
            }
            101
        }
        Outcome::Stopped(_) => 102,
    };
    Ok(Evaluated {
        status,
        stdout: report.stdout,
        stderr,
        timed_out: false,
        wall_time: std::time::Duration::ZERO,
        outcome_record: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_describe_evaluates_a_callee_from_pooled_rows() {
        let mut module = hirsel_core_ir::text::parse(
            r#"core v1
type t0 = own "core@1/core/Exit" { status: u8 }
type t1 = own "Result" | Ok { } | Error { error: t0 }
sig g0 = () -> () dest t1
sig g1 = () -> (u8)
inst n0 = app@1/main/serve [] []
inst n1 = app@1/main/status [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t1
  addr a1 = a0 case 1 0 : t0
  addr a2 = a1 field 0 : u8
b0(v0: ptr(place t1)):
  step
  v1: u8 = call f1 g1 ()
  address a0
  set_case a0, 1
  address a1
  address a2
  store a2, v1
  return
}
fn f1 = n1 g1 {
b0:
  v0: u8 = const 37
  return v0
}
"#,
        )
        .unwrap();
        let entry = module.identity(module.functions[0].instance);
        let callee = module.identity(module.functions[1].instance);
        let positions = hirsel_core_ir::source::SourceMap::default();
        let object = |bytes: &[u8]| ObjectRef {
            hash: ObjectKind::Body.hash(bytes),
            len: bytes.len() as u64,
        };
        let (callee_body, callee_annex) =
            normal::encode_with_annex(&module, FuncId(1), &positions.positions());
        module.functions[1].body = None;
        let (entry_body, entry_annex) =
            normal::encode_with_annex(&module, FuncId(0), &positions.positions());
        let mut builder = normal::PackedClosureBuilder::default();
        let callee_ref = object(&callee_body.bytes);
        builder
            .add_body(callee_ref.hash, &callee_body.bytes, &callee_annex.encode())
            .unwrap();
        let pack = packed::compress_pack(&builder.encode()).unwrap();

        let header = DescribeInput {
            root: ContentHash::of_bytes(b"recipe"),
            digest: ContentHash::of_bytes(b"assembly"),
            target: crate::host::HOST_TARGET.triple().to_owned(),
            n_place: 4096,
            revision: ContentHash::default(),
            limit: 1 << 20,
            decl: EntryDecl {
                unit: false,
                exit: true,
                parameters: Vec::new(),
                error: None,
            },
            entry: entry.clone(),
            revisions: Default::default(),
            chunks: 2,
        };
        let mut snapshot = Vec::new();
        let values = Constants::new();
        write_compact(&mut snapshot, &header).unwrap();
        write_compact(&mut snapshot, &(None::<ObjectRef>, 1_usize)).unwrap();
        write_compact(&mut snapshot, &(&entry, &values, object(&entry_body.bytes))).unwrap();
        snapshot.extend_from_slice(&entry_body.bytes);
        write_compact(&mut snapshot, &(Some(object(&pack)), 1_usize)).unwrap();
        snapshot.extend_from_slice(&pack);
        write_compact(&mut snapshot, &(&callee, &values, callee_ref)).unwrap();

        let result = evaluate_packed_describe(&snapshot, header.root, header.digest).unwrap();
        assert_eq!(result.status, 37, "{:?}", result.stderr);

        let mut builder = normal::PackedClosureBuilder::default();
        let entry_ref = object(&entry_body.bytes);
        builder
            .add_body(entry_ref.hash, &entry_body.bytes, &entry_annex.encode())
            .unwrap();
        let entry_pack = packed::compress_pack(&builder.encode()).unwrap();
        snapshot.clear();
        write_compact(&mut snapshot, &header).unwrap();
        for (frame, id, body) in [
            (&pack, &callee, callee_ref),
            (&entry_pack, &entry, entry_ref),
        ] {
            write_compact(&mut snapshot, &(Some(object(frame)), 1_usize)).unwrap();
            snapshot.extend_from_slice(frame);
            write_compact(&mut snapshot, &(id, &values, body)).unwrap();
        }
        let pooled = evaluate_packed_describe(&snapshot, header.root, header.digest).unwrap();
        assert_eq!(pooled.status, result.status);
        assert_eq!(pooled.stdout, result.stdout);
        assert_eq!(pooled.stderr, result.stderr);
    }
}
