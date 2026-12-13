use super::*;

pub(super) enum Verdict {
    Accepted,
    Faults(usize, &'static [Fault]),
    Derived(usize),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Fault {
    DoubleDrop,
    UseAfterDrop,
    ViewDrop,
    DanglingView,
    DoubleConsume,
    ForgedOwner,
    StaleBorrow,
    DeadElement,
}

impl Fault {
    pub(super) const ALL: [Self; 8] = [
        Self::DoubleDrop,
        Self::UseAfterDrop,
        Self::ViewDrop,
        Self::DanglingView,
        Self::DoubleConsume,
        Self::ForgedOwner,
        Self::StaleBorrow,
        Self::DeadElement,
    ];

    pub(super) fn lean(self) -> &'static str {
        match self {
            Self::DoubleDrop => "doubleDrop",
            Self::UseAfterDrop => "useAfterDrop",
            Self::ViewDrop => "viewDrop",
            Self::DanglingView => "danglingView",
            Self::DoubleConsume => "doubleConsume",
            Self::ForgedOwner => "forgedOwner",
            Self::StaleBorrow => "staleBorrow",
            Self::DeadElement => "deadElement",
        }
    }

    pub(super) fn canary(self) -> &'static str {
        match self {
            Self::DoubleDrop => "ownership_rejects_a_drop_repeated_on_its_failure_edge/twice",
            Self::UseAfterDrop => "ownership_follows_a_joined_pointer_along_its_edge/after",
            Self::ViewDrop => "ownership_refuses_to_drop_a_view_parameters_place/dropped",
            Self::DanglingView => "rewriting_an_anchor_ends_the_view_at_the_write/after",
            Self::DoubleConsume => "a_loop_freeing_its_owner_each_trip_is_consumed_twice/loop_free",
            Self::ForgedOwner => {
                "releasing_a_borrowed_counted_holder_is_a_forged_owner/release_borrowed"
            }
            Self::StaleBorrow => "a_pointer_into_a_freed_block_is_stale/freed_block",
            Self::DeadElement => "a_sub_field_hole_hides_every_element/read_in_hole",
        }
    }
}

pub(super) fn verdict(refusal: &Refusal, refs: &[Ref]) -> Result<Verdict, String> {
    use Fault::*;
    use RefusalKind as K;
    let faults: &'static [Fault] = match refusal.kind {
        K::DoubleDrop => &[DoubleDrop, DanglingView],
        K::UseDropped => &[UseAfterDrop, DanglingView],
        K::DropViewParam => &[ViewDrop],
        K::DropDerived => &[],
        K::DoubleConsume => &[DoubleConsume],
        K::ForgedOwner => &[ForgedOwner],
        K::LenWord | K::ElementHole => &[DeadElement],
        K::StaleBorrow
            if refs.iter().any(|r| {
                let text = refusal.to_string();
                text.contains(&format!(": v{}: a borrow used where", r.v))
            }) =>
        {
            &[StaleBorrow]
        }
        K::PacketReadDropped
        | K::SlotAfterEnd
        | K::SliceIntoDropping
        | K::ReturnsSlotPointer
        | K::ReturnsLocalAnchor
        | K::ReturnsDroppedAnchor
        | K::EntryEdgePointer
        | K::MutOverlapsArgument
        | K::MutOverlapsCallee
        | K::MoveNotPlain
        | K::AnchorsNoDest
        | K::AnchorsNotAscending
        | K::AnchorNotAddress
        | K::OwningCopy
        | K::ScopedEscape
        | K::UseAfterConsume
        | K::ModeJoin
        | K::BorrowEscape
        | K::StaleBorrow
        | K::UseDroppedThrough
        | K::WriteThroughShared
        | K::SharedPayloadWrite => {
            return Err(format!(
                "refused by a check the model does not have: {refusal}"
            ));
        }
    };
    let block = refusal
        .block
        .expect("a refusal of the flow names its block") as usize;
    Ok(if faults.is_empty() {
        Verdict::Derived(block)
    } else {
        Verdict::Faults(block, faults)
    })
}

pub(super) fn fault_list(faults: &[Fault]) -> String {
    let faults = faults.iter().map(|f| format!(".{}", f.lean()));
    format!("[{}]", faults.collect::<Vec<_>>().join(", "))
}
