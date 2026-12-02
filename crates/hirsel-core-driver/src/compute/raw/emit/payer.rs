//! Certify Wasm32 byte-scope exits whose region cannot attach a `Block` or
//! `Lent` record to the child payer.
//!
//! Every `physical_alloc`, `lend`, `promote_frame`, `allocate_resource`,
//! `isolate_enter`, and `handover` site in `compute/raw` is audited here:
//! only operations that never install `current_bytes` into a heap block or
//! lent frame record—and never switch `current_bytes`—may appear inside a
//! certified scope.
use super::*;

/// Closed-module fixed point of functions whose bodies cannot attach a live
/// `Block` or `Lent` entry to `current_bytes` (nor switch `current_bytes`).
pub(super) fn transparent_functions(module: &Module, recipes: &[RecipeRow]) -> Vec<bool> {
    let mut transparent: Vec<bool> = module
        .functions
        .iter()
        .map(|function| {
            let Some(body) = &function.body else {
                return false;
            };
            body.insts.iter().all(|inst| match inst {
                Inst::Call { call }
                    if matches!(body.calls[call.index()].callee, Callee::Direct(_)) =>
                {
                    true
                }
                _ => local_payer_transparent(module, recipes, body, inst),
            })
        })
        .collect();

    loop {
        let mut changed = false;
        for (i, function) in module.functions.iter().enumerate() {
            if !transparent[i] {
                continue;
            }
            let body = function.body.as_ref().unwrap();
            let calls_opaque = body.insts.iter().any(|inst| {
                let Inst::Call { call } = inst else {
                    return false;
                };
                matches!(
                    body.calls[call.index()].callee,
                    Callee::Direct(target) if !transparent[target.index()]
                )
            });
            if calls_opaque {
                transparent[i] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    transparent
}

/// Instruction indices of `Inst::LimitExit` rows in `body` whose matched byte
/// scope can skip the O(live + lent) payer retag loop in `heap.h`.
pub(super) fn empty_exits(
    module: &Module,
    recipes: &[RecipeRow],
    transparent: &[bool],
    body: &Body,
) -> BTreeSet<usize> {
    hirsel_core_ir::byte_scopes::matched_exits(body, |inst| match inst {
        Inst::Call { call } => match body.calls[call.index()].callee {
            Callee::Direct(target) => transparent[target.index()],
            Callee::Runtime(op) => runtime_payer_transparent(op),
            Callee::Indirect(_) | Callee::PackExport(_) => false,
        },
        _ => local_payer_transparent(module, recipes, body, inst),
    })
}

fn local_payer_transparent(
    module: &Module,
    recipes: &[RecipeRow],
    body: &Body,
    inst: &Inst,
) -> bool {
    match inst {
        Inst::Const { .. }
        | Inst::ReadStatic { .. }
        | Inst::FunctionRef { .. }
        | Inst::DescriptorRef { .. }
        | Inst::Unary { .. }
        | Inst::Binary { .. }
        | Inst::Compare { .. }
        | Inst::Convert { .. }
        | Inst::IntArith { .. }
        | Inst::MulAdd { .. }
        | Inst::ScalarUnary { .. }
        | Inst::Address { .. }
        | Inst::Read { .. }
        | Inst::Store { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::UpdateMask { .. }
        | Inst::Pointer { .. }
        | Inst::FrameAdmit { .. }
        | Inst::FrameActive { .. }
        | Inst::FrameRefund { .. }
        | Inst::Copy { .. }
        | Inst::Move { .. }
        | Inst::Case { .. }
        | Inst::SetCase { .. }
        | Inst::RegionOpen { .. }
        | Inst::RegionClose { .. }
        | Inst::Trim { .. }
        | Inst::Share { .. }
        | Inst::TryUnwrap { .. }
        | Inst::Mark { .. }
        | Inst::Unmark { .. }
        | Inst::Step { .. }
        | Inst::StackCheck { .. }
        | Inst::LayoutConst { .. }
        | Inst::CompactWidth { .. }
        | Inst::Simd { .. }
        | Inst::SimdTernary { .. }
        | Inst::SimdShuffle { .. }
        | Inst::SimdExtract { .. }
        | Inst::PutLanes { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::Prefetch { .. } => true,
        Inst::Call { call } => match body.calls[call.index()].callee {
            Callee::Runtime(op) => runtime_payer_transparent(op),
            Callee::Direct(_) | Callee::Indirect(_) | Callee::PackExport(_) => false,
        },
        // Non-dropping `Drop` emits zero C statements; any actual drop can run
        // finalizers or `free_value` handover.
        Inst::Drop { ty, .. } => !cleanup::needs_drop(module, recipes, *ty),
        // `Alloc` (even zero-size, lent-frame, region, or resource), `Grow`,
        // `PromoteFrame`, `Free`, `Release`, and nested byte scopes can attach
        // or retag a payer.
        Inst::Alloc { .. }
        | Inst::Grow { .. }
        | Inst::PromoteFrame { .. }
        | Inst::Free { .. }
        | Inst::Release { .. }
        | Inst::LimitEnter { .. }
        | Inst::LimitExit => false,
    }
}

/// Whitelist of `compute/raw` runtime helpers audited to never attach
/// `current_bytes` to a `Block` or `Lent` entry or switch `current_bytes`.
fn runtime_payer_transparent(op: RtOp) -> bool {
    match op {
        RtOp::StepEnter
        | RtOp::StepLeave
        | RtOp::StepCatch
        | RtOp::WorkSteps
        | RtOp::DestId
        | RtOp::CauseValue
        | RtOp::CauseNext
        | RtOp::CompareBytes
        | RtOp::ZeroBytes
        | RtOp::GlueMark
        | RtOp::GluePush
        | RtOp::GluePop
        | RtOp::GlueCut
        | RtOp::StaticString
        | RtOp::StaticFrozen
        | RtOp::ShareStaticFrozen
        | RtOp::ByteCapacity { .. }
        | RtOp::MapHashWord
        | RtOp::MapStrongWord
        | RtOp::MapHashBytes
        | RtOp::MapStrongBytes
        | RtOp::MapPlaceWord
        | RtOp::MapPlaceBytes
        | RtOp::MapHashStart
        | RtOp::MapStrongStart
        | RtOp::MapHashAddWord
        | RtOp::MapHashAddBytes
        | RtOp::MapHashFinish
        | RtOp::Sha256Blocks
        | RtOp::Sha512Blocks
        | RtOp::Sha1Blocks
        | RtOp::Sha1Compress
        | RtOp::Crc32c
        | RtOp::Crc64Nvme
        | RtOp::Crc32cCombine
        | RtOp::Crc64NvmeCombine
        | RtOp::Xxh3Short
        | RtOp::Xxh3Stripes
        | RtOp::Argon2id
        | RtOp::Ed25519Verify
        | RtOp::P256Verify
        | RtOp::P256VerifyDer
        | RtOp::P384Verify
        | RtOp::P384VerifyDer
        | RtOp::RsaVerifyPkcs1Sha256
        | RtOp::RsaVerifyPssSha256
        | RtOp::Host(HostOp::NetClass)
        | RtOp::ResourceOrigin { .. }
        | RtOp::DropStaticStrings
        | RtOp::ReleaseStaticBytes => true,
        RtOp::Closed(index) => matches!(
            hirsel_core_ir::CLOSED.get(usize::from(index)),
            Some(&"code.revision" | &"unique.new")
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emit_c(source: &str) -> String {
        let module = hirsel_core_ir::text::parse(source).unwrap();
        let profile = ComputeProfile {
            memory_pages: 4,
            stack_bytes: 16 * 1024,
            cleanup_bytes: 4096,
        };
        let frames = Frames::new(&module, profile).unwrap();
        let root = module.identity(module.functions[0].instance);
        program(
            &module,
            &[root],
            profile,
            Boundary::Words,
            &Revisions::new(),
            &frames,
        )
        .unwrap()
    }

    fn step0_body(c: &str) -> &str {
        let start = c.find("static void step0(Frame *frame) {").unwrap();
        let rest = &c[start..];
        let end = rest.find("\n}\n").unwrap();
        &rest[..end]
    }

    #[test]
    fn certifies_local_and_transparent_direct_callee_scopes() {
        const IR: &str = "
core v1
sig g0 = (u64) -> (u64)
inst n0 = app@1/main/entry [] []
inst n1 = app@1/main/helper [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b4
b1:
  v4: u64 = call f1 g0 (v0) fail b3
  jump b2
b2:
  limit_exit
  return v4
b3:
  limit_exit
  propagate
b4:
  return v3
}
fn f1 = n1 g0 {
b0(v0: u64):
  v1: u64 = const 1
  v2: u64 = add v0, v1
  return v2
}
";
        let c = emit_c(IR);
        let body = step0_body(&c);
        assert_eq!(body.matches("leave_bytes_empty();").count(), 2, "{body}");
        assert_eq!(body.matches("leave_bytes();").count(), 0, "{body}");
    }

    #[test]
    fn refuses_zero_size_alloc_resource_isolate_and_allocating_callee() {
        const ZERO_ALLOC: &str = "
core v1
type t0 = own \"Unit\" { }
sig g0 = () -> (u64)
inst n0 = app@1/main/entry [] []
fn f0 = n0 g0 {
b0:
  v0: u64 = const 8
  v1: u64 = const 0
  v2: bool, v3: u64 = limit_enter v0
  branch v2, b1, b2
b1:
  v4: ptr, v5: u64 = alloc for box t0 v1 align 8 charge v1
  limit_exit
  return v5
b2:
  return v3
}
";
        const RESOURCE_ALLOC: &str = "
core v1
type t0 = resource \"Res\" { id: u64 }
sig g0 = () -> (u64)
inst n0 = app@1/main/entry [] []
fn f0 = n0 g0 {
b0:
  v0: u64 = const 40
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v0
  branch v2, b1, b2
b1:
  v4: ptr, v5: u64 = alloc resource grant 0 v1 align 8 charge v0
  limit_exit
  return v5
b2:
  return v3
}
";
        const ISOLATE_ENTER: &str = "
core v1
sig g0 = () -> (u64)
sig g1 = () -> (bool, u64)
inst n0 = app@1/main/entry [] []
fn f0 = n0 g0 {
b0:
  v0: u64 = const 32
  v1: bool, v2: u64 = limit_enter v0
  branch v1, b1, b2
b1:
  v3: bool, v4: u64 = call rt.isolate_enter g1 ()
  limit_exit
  return v4
b2:
  return v2
}
";
        const ALLOCATING_CALLEE: &str = "
core v1
type t0 = own \"Unit\" { }
sig g0 = () -> (u64)
inst n0 = app@1/main/entry [] []
inst n1 = app@1/main/allocates [] []
fn f0 = n0 g0 {
b0:
  v0: u64 = const 8
  v1: bool, v2: u64 = limit_enter v0
  branch v1, b1, b3
b1:
  v3: u64 = call f1 g0 () fail b2
  limit_exit
  return v3
b2:
  limit_exit
  propagate
b3:
  return v2
}
fn f1 = n1 g0 {
b0:
  v0: u64 = const 0
  v1: ptr, v2: u64 = alloc for box t0 v0 align 8 charge v0
  return v2
}
";
        for case in [ZERO_ALLOC, RESOURCE_ALLOC, ISOLATE_ENTER, ALLOCATING_CALLEE] {
            let c = emit_c(case);
            let body = step0_body(&c);
            assert_eq!(body.matches("leave_bytes_empty();").count(), 0, "{body}");
            assert!(body.matches("leave_bytes();").count() >= 1, "{body}");
        }
    }

    #[test]
    fn nested_scope_certifies_inner_and_keeps_outer_retag() {
        const NESTED: &str = "
core v1
sig g0 = () -> (u64)
inst n0 = app@1/main/entry [] []
fn f0 = n0 g0 {
b0:
  v0: u64 = const 8
  v1: bool, v2: u64 = limit_enter v0
  branch v1, b1, b4
b1:
  v3: bool, v4: u64 = limit_enter v0
  branch v3, b2, b3
b2:
  limit_exit
  limit_exit
  return v0
b3:
  limit_exit
  return v4
b4:
  return v2
}
";
        let c = emit_c(NESTED);
        let body = step0_body(&c);
        assert_eq!(body.matches("leave_bytes_empty();").count(), 1, "{body}");
        assert_eq!(body.matches("leave_bytes();").count(), 2, "{body}");
    }
}
