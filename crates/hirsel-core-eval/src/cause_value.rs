use super::*;

/// One cause of a chain: its `CauseKind` case and, for `Fail`, the message's
/// `String` carrier `{data, length, capacity}`, which the cause owns (FAIL-10).
#[derive(Clone, Copy, Debug)]
pub(super) struct Cause {
    pub(super) kind: &'static str,
    pub(super) message: [u64; 3],
    pub(super) site: Option<Anchor>,
    pub(super) unwrap_detail: hirsel_core_layout::show::AbortDetail,
}
/// `CauseKind` in declaration order, its case ordinals.
pub(super) const CAUSE_KINDS: [&str; 9] = [
    "Overflow",
    "Bounds",
    "Division",
    "Unwrap",
    "Fail",
    "Cancelled",
    "Capacity",
    "OutOfTime",
    "Stack",
];
/// A cause cell: core's `Cause` (32 bytes: the `Fail` carrier at 0, `Site` at 24),
/// then the next cell's pointer. `CauseKind` is the carrier's capacity niche (FORM
/// #75): another kind `k` is the capacity `CAUSE_KIND_START + k`.
pub(super) const CELL_NEXT: u64 = 32;
pub(super) const CAUSE_CAPACITY: u64 = 16;
pub(super) const CAUSE_SITE: u64 = 24;

pub(super) const CAUSE_KIND_START: u64 = 1 << 63;

pub(super) fn unwrap_details(chain: &[Cause]) -> Vec<Option<String>> {
    chain
        .iter()
        .map(|cause| {
            let detail = cause.unwrap_detail.as_str();
            (!detail.is_empty()).then(|| detail.to_owned())
        })
        .collect()
}

pub(super) fn unwrap_programs(
    m: &Module,
    recipes: &[RecipeRow],
) -> HashMap<Option<TypeId>, Vec<u8>> {
    let mut unwrap_programs = HashMap::new();
    for body in m.functions.iter().filter_map(|f| f.body.as_ref()) {
        for terminator in &body.terminators {
            if let Terminator::Raise {
                cause: RaiseCause::Unwrap(address),
                ..
            } = terminator
            {
                let ty = address.map(|address| unwrap_result_type(body, address));
                unwrap_programs.entry(ty).or_insert_with(|| {
                    unwrap_program(
                        *address,
                        body,
                        &m.types,
                        recipes,
                        hirsel_core_layout::PhysicalLayout::Native64,
                    )
                });
            }
        }
    }
    unwrap_programs
}
