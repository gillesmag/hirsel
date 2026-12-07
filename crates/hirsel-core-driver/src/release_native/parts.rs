//! Release-part lookup, generation, and publication in link order.

use super::*;
use crate::native::object_product::{LinkRange, Spool};
use std::collections::VecDeque;

/// A part's key: the compiler, libLLVM and target
/// (`generator`), the target machine's settings as libLLVM states them
/// (`machine`: CPU, features, relocation and code model, codegen options), and
/// the part's key (`ir`: what its bitcode records), which is all a part's
/// object is a function of. A coverage part also takes its unit's map
/// fragment (`coverage`), which the shared store keeps with the object: the
/// bitcode names only the record ids, not the places a fragment gives its
/// sites, so an edit can move a place and keep the part's bitcode.
fn part_key(
    generator: &impl serde::Serialize,
    machine: &str,
    ir: &[u8; 32],
    coverage: Option<ContentHash>,
) -> io::Result<ContentHash> {
    let part = (generator, machine, ContentHash(*ir));
    match coverage {
        None => crate::native::key("hirsel.core-release-part.v3", &part),
        Some(fragment) => crate::native::key("hirsel.core-release-part.v3", &(part, fragment)),
    }
}

/// A release tail's key: the compiler, libLLVM and target
/// (`generator`), the machine text and the linkage the definition's part
/// does not keep (`key`), and the key of the part at the cut (`ir`), which is
/// all the tail's output is a function of.
fn tail_key(
    generator: &impl serde::Serialize,
    key: &[u8],
    ir: &[u8; 32],
) -> io::Result<ContentHash> {
    crate::native::key(
        "hirsel.core-release-tail.v3",
        &(generator, ContentHash::of_bytes(key), ContentHash(*ir)),
    )
}

/// What the content store holds for a release program: each part's
/// object and each definition's release tail. A store error stops the
/// program after generation; until then nothing more is loaded or kept.
struct SharedParts<'a, G> {
    generator: &'a G,
    /// The digest of a coverage unit's map fragment ([`part_key`]).
    coverage: Option<ContentHash>,
    shared: &'a Store,
    /// The remote cache a part this host lacks is read from.
    remote: Option<&'a crate::remote::Remote>,
    spool: &'a Spool,
    stage_failure: &'a mut Option<NativeStop>,
    emit: &'a dyn Fn(String) -> NativeStop,
    fragment: Option<&'a hirsel_core_ir::coverage::Fragment>,
    missed: VecDeque<(String, ContentHash)>,
    made: &'a mut Vec<CutPart>,
    parts: &'a mut Vec<ContentHash>,
    held: &'a mut Vec<Held>,
    failure: &'a mut Option<io::Error>,
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub struct TailFixture {
    pub key: Vec<u8>,
    pub ir: [u8; 32],
    pub input: Vec<u8>,
    pub cached: Vec<u8>,
}

#[cfg(any(test, feature = "native-test-fixtures"))]
std::thread_local! {
    pub static TAIL_FIXTURES: std::cell::RefCell<Option<Vec<TailFixture>>> = const { std::cell::RefCell::new(None) };
}

impl<G: serde::Serialize> hirsel_llvm_lazy::Held for SharedParts<'_, G> {
    fn scratch_directory(&self) -> Option<&std::path::Path> {
        Some(self.shared.root())
    }

    fn stage_object(&mut self, object: &[u8]) -> bool {
        if self.stage_failure.is_none()
            && let Err(error) = self.cut(object)
        {
            *self.stage_failure = Some(error);
        }
        true
    }

    fn part(&mut self, name: &str, machine: &str, ir: &[u8; 32]) -> bool {
        let loaded = part_key(self.generator, machine, ir, self.coverage).and_then(|key| {
            self.parts.push(key);
            let local = crate::native_object::load(self.shared, key)?;
            let loaded = match (local, self.remote) {
                (None, Some(remote)) => remote.object(self.shared, key)?,
                (local, _) => local,
            };
            Ok(loaded.map(|loaded| (key, loaded)))
        });
        match loaded {
            Ok(Some((key, (bare, object)))) => {
                match Held::stage(self.spool, key, bare, object, false) {
                    Ok(part) => self.held.push(part),
                    Err(error) => {
                        self.stage_failure.get_or_insert_with(|| error.into());
                    }
                }
                true
            }
            Ok(None) => {
                self.missed
                    .push_back((name.to_owned(), crate::native::debug_alias(ir)));
                false
            }
            Err(error) => {
                self.failure.get_or_insert(error);
                true
            }
        }
    }

    fn tail(&mut self, key: &[u8], ir: &[u8; 32]) -> Option<Vec<u8>> {
        if self.failure.is_some() {
            return None;
        }
        tail_key(self.generator, key, ir)
            .and_then(|key| self.shared.get(key))
            .unwrap_or_else(|error| {
                self.failure.get_or_insert(error);
                None
            })
    }

    fn keep_tail(&mut self, key: &[u8], ir: &[u8; 32], input: &[u8], tail: &[u8]) {
        if self.failure.is_some() {
            return;
        }
        #[cfg(any(test, feature = "native-test-fixtures"))]
        TAIL_FIXTURES.with(|fixtures| {
            if let Some(fixtures) = fixtures.borrow_mut().as_mut() {
                fixtures.push(TailFixture {
                    key: key.to_vec(),
                    ir: *ir,
                    input: input.to_vec(),
                    cached: tail.to_vec(),
                });
            }
        });
        if let Err(error) =
            tail_key(self.generator, key, ir).and_then(|key| self.shared.put_keyed(key, tail))
        {
            self.failure.get_or_insert(error);
        }
    }

    /// A test that collects tail fixtures replays each tail from its input.
    #[cfg(any(test, feature = "native-test-fixtures"))]
    fn witness(&self) -> bool {
        TAIL_FIXTURES.with(|fixtures| fixtures.borrow().is_some())
    }
}

struct CutPart {
    range: LinkRange,
    debug: Option<LinkRange>,
    coverage: Option<hirsel_core_ir::coverage::Fragment>,
}

impl<G> SharedParts<'_, G> {
    fn cut(&mut self, object: &[u8]) -> Result<(), NativeStop> {
        // Release generation uses at least one LLVM job. A module that must
        // emit whole has one request with an empty part name.
        let (name, alias) = self
            .missed
            .pop_front()
            .expect("a delivered miss was requested");
        let cut = hirsel_llvm_lazy::core::split_native_object(
            object,
            &[(name.as_str(), alias)],
            true,
            self.fragment.cloned(),
        )
        .map_err(self.emit)?;
        for object in cut {
            let range = self
                .spool
                .put(&object.bytes, crate::store::checksum(&object.bytes))?;
            let debug = object
                .debug
                .map(|debug| self.spool.put_debug(debug))
                .transpose()?;
            self.made.push(CutPart {
                range,
                debug,
                coverage: object.coverage,
            });
        }
        Ok(())
    }
}

/// The release unit's record: its parts' keys in link order. A program whose
/// module cannot be cut is one part.
#[derive(Serialize, Deserialize)]
pub(super) struct Parts {
    pub(super) schema: u32,
    pub(super) parts: Vec<ContentHash>,
    pub(super) sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    pub(super) debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    pub(super) remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
}
pub(super) const PARTS_SCHEMA: u32 = 7;

pub(super) struct Held {
    pub(super) key: ContentHash,
    pub(super) bare: crate::store::Bare,
    pub(super) range: LinkRange,
    pub(super) debug: Option<LinkRange>,
    pub(super) compiled: bool,
}

impl Held {
    fn stage(
        spool: &Spool,
        key: ContentHash,
        bare: crate::store::Bare,
        object: hirsel_core_ir::source::NativeObject,
        compiled: bool,
    ) -> io::Result<Self> {
        Ok(Self {
            key,
            bare,
            range: spool.put(&object.bytes, bare.check)?,
            debug: object
                .debug
                .map(|debug| spool.put_debug(debug))
                .transpose()?,
            compiled,
        })
    }
}

/// Where a release program's parts are generated and kept.
pub(super) struct Generation<'a, G> {
    pub(super) generator: &'a G,
    /// The digest of a coverage unit's map fragment ([`part_key`]).
    pub(super) coverage: Option<ContentHash>,
    pub(super) fragment: Option<hirsel_core_ir::coverage::Fragment>,
    pub(super) shared: &'a Store,
    pub(super) spool: &'a Spool,
    pub(super) remote: Option<&'a crate::remote::Remote>,
}

impl<G: serde::Serialize> Generation<'_, G> {
    /// Generate `program`'s parts, each the store holds reused, and publish
    /// each part generated. Returns its record, without sites, and its
    /// objects in link order.
    pub(super) fn parts(
        &self,
        program: impl FnOnce(
            &mut dyn hirsel_llvm_lazy::Held,
        ) -> Result<hirsel_llvm_lazy::Program, String>,
        emit: &dyn Fn(String) -> NativeStop,
    ) -> Result<(Parts, Vec<Held>), NativeStop> {
        let mut parts = Vec::new();
        let mut held = Vec::new();
        let mut failure = None;
        let mut stage_failure = None;
        let mut made = Vec::new();
        let mut reuse = SharedParts {
            generator: self.generator,
            coverage: self.coverage,
            shared: self.shared,
            remote: self.remote,
            spool: self.spool,
            stage_failure: &mut stage_failure,
            emit,
            fragment: self.fragment.as_ref(),
            missed: VecDeque::new(),
            made: &mut made,
            parts: &mut parts,
            held: &mut held,
            failure: &mut failure,
        };
        let program = program(&mut reuse).map_err(emit)?;
        if let Some(error) = failure {
            return Err(error.into());
        }
        if let Some(error) = stage_failure {
            return Err(error);
        }
        let mut made = made.into_iter();
        let mut hits = std::mem::take(&mut held).into_iter();
        for (part, &key) in program.parts.iter().zip(&parts) {
            held.push(match part.reused {
                true => hits.next().expect("a reused part was loaded"),
                false => {
                    let CutPart {
                        range,
                        debug,
                        coverage,
                    } = made.next().expect("a missed part was generated");
                    let object = hirsel_core_ir::source::NativeObject {
                        bytes: range.read()?,
                        debug: debug.as_ref().map(|debug| debug.debug()).transpose()?,
                        coverage,
                    };
                    let bare = crate::native_object::publish(self.shared, key, &object)?;
                    if let Some(remote) = self.remote {
                        remote.offer(crate::remote::Kind::Object, self.shared, key);
                    }
                    Held {
                        key,
                        bare,
                        range,
                        debug,
                        compiled: true,
                    }
                }
            });
        }
        let mut remarks = program.remarks;
        remarks.sort_unstable();
        let record = Parts {
            schema: PARTS_SCHEMA,
            parts,
            sites: Vec::new(),
            debug_sites: Vec::new(),
            remarks,
        };
        Ok((record, held))
    }
}

/// A partitioned release unit's parts, in partition order. A part two
/// partitions both define (a descriptor, a weak revision) is linked once.
#[derive(Default)]
pub(super) struct Joined {
    parts: Vec<ContentHash>,
    held: Vec<Held>,
    remarks: Vec<hirsel_core_ir::source::CodegenRemark>,
    sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    debug_sites: Vec<hirsel_core_ir::source::ReleaseSite>,
    seen: std::collections::HashSet<ContentHash>,
}

impl Joined {
    pub(super) fn add(&mut self, record: Parts, held: Vec<Held>) {
        self.remarks.extend(record.remarks);
        self.sites.extend(record.sites);
        self.debug_sites.extend(record.debug_sites);
        for (key, held) in record.parts.into_iter().zip(held) {
            if self.seen.insert(key) {
                self.parts.push(key);
                self.held.push(held);
            }
        }
    }

    pub(super) fn finish(self) -> (Parts, Vec<Held>) {
        let record = Parts {
            schema: PARTS_SCHEMA,
            parts: self.parts,
            sites: self.sites,
            debug_sites: self.debug_sites,
            remarks: self.remarks,
        };
        (record, self.held)
    }
}

pub(super) fn load_parts(
    store: &Store,
    spool: &Spool,
    key: ContentHash,
    partition: bool,
) -> io::Result<Option<(Parts, Vec<Held>)>> {
    let Some(record) = store.get(key)?.and_then(|bytes| decode::<Parts>(&bytes)) else {
        return Ok(None);
    };
    if record.schema != PARTS_SCHEMA || (!partition && record.parts.is_empty()) {
        return Ok(None);
    }
    let mut held = Vec::with_capacity(record.parts.len());
    let mut stage_failure = None;
    for &key in &record.parts {
        let Some((bare, object)) = crate::native_object::load(store, key)? else {
            return Ok(None);
        };
        match Held::stage(spool, key, bare, object, false) {
            Ok(part) => held.push(part),
            Err(error) => {
                stage_failure.get_or_insert(error);
            }
        }
    }
    if let Some(error) = stage_failure {
        return Err(error);
    }
    Ok(Some((record, held)))
}
