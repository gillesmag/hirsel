//! FFI-16: the foreign functions a recipe binds, by address.
use super::{AdmissionError, charge_map, charge_rows};
use crate::fast_map::FxHashMap;
use crate::foreign_header::Abi;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::address::{contained_address, foreign_address};
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::release_recipe::{ContainedImport, ForeignFunction, ObjectRef, Recipe};
use sha2::{Digest, Sha256};

pub(super) struct ForeignIndex<'a> {
    pub(super) addresses: FxHashMap<ContentHash, usize>,
    pub(super) functions: Vec<ForeignSlot<'a>>,
}

pub(super) struct ForeignSlot<'a> {
    pub(super) address: ContentHash,
    pub(super) function: &'a ForeignFunction,
    pub(super) abi: Abi<'a>,
    pub(super) archive: ObjectRef,
    /// A contained module's import rows, whose targets it reaches (FFI-16).
    pub(super) imports: &'a [ContainedImport],
    pub(super) reached: bool,
}

impl<'a> ForeignIndex<'a> {
    pub(super) fn new(recipe: &'a Recipe, budget: &Debit<'_>) -> Result<Self, AdmissionError> {
        let mut index = Self {
            addresses: FxHashMap::default(),
            functions: Vec::new(),
        };
        for leaf in &recipe.foreign_modules {
            if leaf.functions.is_empty() {
                return Err(AdmissionError::Refused(format!(
                    "Extra(foreign module {})",
                    leaf.module
                )));
            }
            budget.check()?;
            // FFI-16: a contained function is addressed by its module's pin,
            // which is also what its grant binds; a linked one by its
            // archive-set digest, with its target's archive.
            let (code, archive) = match leaf.wasm() {
                Some(module) => (
                    Ok((module.hash.0, leaf.imports().expect("a contained leaf"))),
                    module,
                ),
                None => {
                    let encoded = budget.scratch();
                    let len = leaf.archive_set_encoded_len();
                    charge_rows::<u8>(&encoded, len)?;
                    let mut rows = Vec::with_capacity(len);
                    leaf.encode_archive_set(&mut rows);
                    let archives = ContentHash(Sha256::digest(&rows).into());
                    drop((rows, encoded));
                    let selected = leaf
                        .targets()
                        .binary_search_by(|row| row.target.cmp(&recipe.launch.target))
                        .expect("archive inventory selects a row for each reached module");
                    (Err(archives), leaf.targets()[selected].archive)
                }
            };
            for function in &leaf.functions {
                budget.charge_slots(1)?;
                let abi = Abi::parse(&function.header)
                    .ok_or(AdmissionError::Binding("invalid foreign function header"))?;
                let address = match code {
                    Ok((pin, imports)) => contained_address(function, &leaf.symbols, pin, imports),
                    Err(archives) => foreign_address(function, &leaf.symbols, archives),
                };
                charge_map::<ContentHash, usize>(budget, 1)?;
                if index
                    .addresses
                    .insert(address, index.functions.len())
                    .is_some()
                {
                    return Err(AdmissionError::Binding("duplicate foreign address"));
                }
                budget.reserve(&mut index.functions, 1)?;
                index.functions.push(ForeignSlot {
                    address,
                    function,
                    abi,
                    archive,
                    imports: leaf.imports().map_or(&[], |table| &table.rows),
                    reached: false,
                });
            }
        }
        Ok(index)
    }

    pub(super) fn reach(&mut self, address: ContentHash) -> Option<&ForeignSlot<'a>> {
        let &index = self.addresses.get(&address)?;
        let row = &mut self.functions[index];
        row.reached = true;
        Some(row)
    }

    pub(super) fn extra(&self) -> Option<ContentHash> {
        self.functions
            .iter()
            .find_map(|row| (!row.reached).then_some(row.address))
    }
}

/// FFI-12: an import target's checked signature is `(mut m:
/// foreign.GuestMemory, p0, ...) -> R`, whose by-value scalars and result are
/// exactly the row's recorded lanes. Unit host state has no parameter.
pub(super) fn callback_matches(
    row: &ContainedImport,
    signature: &hirsel_core_ir::Signature,
    module: &hirsel_core_ir::Module,
) -> bool {
    use hirsel_core_ir::{Loan, Param, PlaceTy, Result_};
    use hirsel_core_layout::Ty;
    let Some((&memory, params)) = signature.params.split_first() else {
        return false;
    };
    let memory = matches!(memory, Param::Address { place: PlaceTy::Declared(ty), loan: Loan::Mut }
        if module.types.get(ty.index()).is_some_and(|shape| shape.name == GUEST_MEMORY));
    let result = match row.result {
        None => signature.results.is_empty(),
        Some(lane) => signature.results == [Result_::Value(Ty::Scalar(lane.scalar()))],
    };
    memory
        && result
        && signature.dest.is_none()
        && signature.anchors.is_empty()
        && !signature.never
        && params.len() == row.params.len()
        && params
            .iter()
            .zip(&row.params)
            .all(|(&param, lane)| param == Param::Value(Ty::Scalar(lane.scalar())))
}

/// The layout name of `core.foreign.GuestMemory`.
const GUEST_MEMORY: &str = "core@1/foreign/GuestMemory";

/// FFI-12 Checked bodies, revalidated from the admitted IR: the member reach
/// of an import target, every body of each reached module included, runs only
/// admitted operations and binds no foreign function or builtin.
pub(super) fn checked_reach(
    root: super::MemberIndex,
    groups: &[hirsel_core_ir::address::Group],
    index: &super::GroupIndex,
    load_body: &mut impl FnMut(
        usize,
        &Debit<'_>,
    ) -> Result<
        std::sync::Arc<hirsel_core_ir::normal::DecodedBody>,
        AdmissionError,
    >,
    budget: &Debit<'_>,
) -> Result<Option<String>, AdmissionError> {
    use hirsel_core_ir::address::Binding;
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    while let Some(at) = stack.pop() {
        budget.check()?;
        charge_map::<(usize, usize), ()>(budget, 1)?;
        if !seen.insert((at.group, at.member)) {
            continue;
        }
        let row = &groups[at.group].members[at.member];
        let body = index.members[at.group][at.member]
            .body
            .ok_or(AdmissionError::Missing(row.body))?;
        let scratch = budget.scratch();
        let decoded = load_body(body, &scratch)?;
        if let Some(refusal) =
            hirsel_core_ir::release_recipe::guest_import::forbidden_call(&decoded.module)
        {
            return Ok(Some(refusal));
        }
        drop((decoded, scratch));
        for binding in &row.slots {
            budget.reserve(&mut stack, 1)?;
            match *binding {
                Binding::Value(_) => {}
                Binding::Internal(member) => stack.push(super::MemberIndex {
                    group: at.group,
                    member: member as usize,
                }),
                Binding::External(address) => match index.addresses.get(&address) {
                    Some(&member) => stack.push(member),
                    None => return Ok(Some("a foreign call".into())),
                },
                Binding::Builtin(_) => return Ok(Some("a builtin call".into())),
            }
        }
    }
    Ok(None)
}
