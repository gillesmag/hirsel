//! The public compute section carries SEM-10 identities evaluated from the
//! same checked codec witnesses and revision rows as the generated frames.
use crate::{ComputeDescriptor, ComputeProfile, Units};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::Identity;
use hirsel_core_ir::{FuncId, Module};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;

pub fn fingerprints(
    units: &Units,
    entries: &[Identity],
    revisions: &BTreeMap<Identity, ContentHash>,
) -> io::Result<Vec<[u8; 80]>> {
    let module = units.join(entries)?;
    let revisions = revisions
        .iter()
        .map(|(id, rev)| (id.digest(), *rev))
        .collect();
    let functions: BTreeMap<_, _> = module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| f.body.is_some())
        .map(|(i, f)| (module.identity(f.instance), FuncId(i as u32)))
        .collect();
    entries
        .iter()
        .map(|id| {
            let mut pair = [0; 80];
            let report = hirsel_core_eval::run_entry(
                &module,
                functions[id],
                &[],
                u64::MAX,
                hirsel_core_eval::Nans::Canonical,
                Some(&mut pair),
                1_000_000_000,
                &revisions,
                false,
                &[],
                None,
                None,
            )
            .0;
            if matches!(report.outcome, hirsel_core_eval::Outcome::Returned(_)) {
                Ok(pair)
            } else {
                Err(io::Error::other(format!(
                    "{}: SEM-10 fingerprint unavailable: {:?}",
                    id.definition, report.outcome
                )))
            }
        })
        .collect()
}

fn identity(bytes: &[u8]) -> Value {
    let schema = u64::from_le_bytes(bytes[32..].try_into().unwrap());
    json!({"storage": hirsel_core_ids::hex::encode(&bytes[..32]), "schema": format!("{schema:016x}")})
}

pub fn section(
    admission: &ComputeDescriptor,
    module: &Module,
    revisions: &BTreeMap<Identity, ContentHash>,
    profile: ComputeProfile,
    wire_bytes: u32,
    pairs: Vec<[u8; 80]>,
    map_key: bool,
) -> io::Result<Vec<u8>> {
    let entries: Vec<_> = admission.exports.iter().zip(pairs).enumerate().map(|(id,(export, pair))| {
        let revision = revisions[&Identity::plain(export.definition.clone())];
        json!({"id":id, "definition":export.definition.to_string(), "path":export.key.components().collect::<Vec<_>>(),
            "revision":revision.to_string(), "role":export.role, "packetGrants":export.packet_grants,
            "parameters":export.parameters,
            "parameterNames":export.parameter_names, "result":export.result,
            "argumentsFingerprint":identity(&pair[..40]), "resultFingerprint":identity(&pair[40..])})
    }).collect();
    let mut definitions = Vec::new();
    let mut item_ids = BTreeMap::new();
    let sites: Vec<_> = hirsel_llvm_lazy::core::compute::sites(module)
        .into_keys()
        .map(|(item, offset)| {
            let definition = item_ids.entry(item).or_insert_with(|| {
                let index = definitions.len();
                definitions.push(module.items[item as usize].to_string());
                index
            });
            (*definition, offset)
        })
        .collect();
    let private_memory = admission.packet_grants() || module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .any(|body| {
            body.insts.iter().any(|inst| {
                matches!(inst, hirsel_core_ir::Inst::Alloc { place, kind, .. }
                    if *place == hirsel_core_ir::AllocPlace::PrivateBytes || kind.private_resource(&module.types))
            }) || body.calls.iter().any(|call| {
                matches!(
                    call.callee,
                    hirsel_core_ir::Callee::Runtime(hirsel_core_ir::RtOp::CtBarrier)
                )
            })
        });
    let descriptor = json!({"abi":admission.abi, "target":admission.target, "layout":admission.layout,
        "features":admission.features, "state":admission.state.as_ref().map(ToString::to_string),
        "entries":entries, "definitions":definitions, "sites":sites,
        "memoryPages":profile.memory_pages, "stackBytes":profile.stack_bytes,
        "cleanupBytes":profile.cleanup_bytes, "wireBytes":wire_bytes,
        "privateMemory":private_memory, "mapKey":map_key, "maxNodes":wire_bytes.max(1), "maxDepth":hirsel_core_front::TYPE_DEPTH,
        "maxBytes":u64::MAX.to_string(), "maxSteps":u64::MAX.to_string()});
    let hash = hirsel_core_ids::hex::encode(&Sha256::digest(serde_json::to_vec(&descriptor)?));
    let data = serde_json::to_vec(&json!({"descriptor":descriptor,"sha256":hash}))?;
    const NAME: &[u8] = b"hirsel.compute.v2";
    let size = u32::try_from(data.len() + 1 + NAME.len()).map_err(io::Error::other)?;
    let mut section = vec![0];
    let mut n = size;
    while n >= 128 {
        section.push(n as u8 | 0x80);
        n >>= 7;
    }
    section.push(n as u8);
    section.push(NAME.len() as u8);
    section.extend_from_slice(NAME);
    section.extend(data);
    Ok(section)
}
