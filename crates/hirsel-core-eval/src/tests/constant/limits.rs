//! A root refusal bypasses guest failure edges and leaves the caller able to
//! evaluate another constant. This law also runs in a shipping panic=abort binary.
#[cfg(test)]
use crate as hirsel_core_eval;
use hirsel_core_eval::{
    EnclosingRefusal, Outcome, PureInput, PureModule, PureOperation, PureScope, PureStop,
    PureWorkspace, WorkspaceCapacity, run_pure, run_pure_scoped,
};
use hirsel_core_ir::{FuncId, text};

#[cfg_attr(test, test)]
pub fn refusal_and_next_constant() {
    let steps = text::parse(include_str!(
        "../../../../hirsel-core-ir/samples/steps.core"
    ))
    .unwrap();
    let steps = PureModule::new(&steps);
    let admission = text::parse(include_str!(
        "../../../../hirsel-core-ir/samples/admission.core"
    ))
    .unwrap();
    let admission = PureModule::new(&admission);
    let constant = PureInput::constant(Default::default());
    // Entry and each recursive edge cost one step. depth(4095) needs 4096
    // activations. The last of these returns without calling again.
    for (n, input, want) in [
        (4096, constant, Outcome::Stopped(PureStop::Activations)),
        (
            4095,
            PureInput {
                steps: Some(4095),
                ..constant
            },
            Outcome::Stopped(PureStop::OutOfTime),
        ),
        (
            4095,
            PureInput {
                activations: 4095,
                ..constant
            },
            Outcome::Stopped(PureStop::Activations),
        ),
        (
            4095,
            PureInput {
                steps: Some(4096),
                ..constant
            },
            Outcome::Returned(vec![4095]),
        ),
    ] {
        assert_eq!(run_pure(&steps, FuncId(12), &[n], input).outcome, want);
    }
    assert_eq!(
        run_pure(&steps, FuncId(14), &[4094], constant).outcome,
        Outcome::Returned(vec![0x4214_0000]) // 37.0f32 read back from the upper lane
    );
    assert_eq!(
        run_pure(&steps, FuncId(14), &[4095], constant).outcome,
        Outcome::Stopped(PureStop::Activations)
    );
    // On the same entry, enclosing refusal wins over zero steps, space
    // and activations. The byte price here is one test credit per frame.
    struct Scope {
        enclosed: bool,
        room: std::cell::Cell<u64>,
    }
    impl PureScope for Scope {
        fn admit(&self, _: PureOperation) -> Result<(), EnclosingRefusal> {
            self.enclosed.then_some(()).ok_or(EnclosingRefusal)
        }
        fn reserve(&self, workspace: PureWorkspace) -> Result<(), WorkspaceCapacity> {
            let n = match workspace {
                PureWorkspace::Frame(_) => 1,
                PureWorkspace::CleanupSlots(n) => n as u64,
            };
            self.room
                .set(self.room.get().checked_sub(n).ok_or(WorkspaceCapacity)?);
            Ok(())
        }
        fn release(&self, workspace: PureWorkspace) {
            let n = match workspace {
                PureWorkspace::Frame(_) => 1,
                PureWorkspace::CleanupSlots(n) => n as u64,
            };
            self.room.set(self.room.get() + n);
        }
    }
    let run = |enclosed, steps_left, room: u64, activations, want| {
        let scope = Scope {
            enclosed,
            room: room.into(),
        };
        let input = PureInput {
            activations,
            steps: Some(steps_left),
            ..constant
        };
        assert_eq!(
            run_pure_scoped(&steps, FuncId(12), &[1], input, &scope).outcome,
            want
        );
        assert_eq!(scope.room.get(), room);
    };
    run(false, 0, 0, 0, Outcome::Stopped(PureStop::Enclosing));
    run(true, 0, 0, 0, Outcome::Stopped(PureStop::OutOfTime));
    run(true, 1, 0, 0, Outcome::Stopped(PureStop::Capacity));
    run(true, 2, 2, 1, Outcome::Stopped(PureStop::Activations));
    run(true, 2, 2, 2, Outcome::Returned(vec![1]));
    // An underfunded instruction stops before its guest arithmetic fault.
    let run = |n| {
        run_pure(
            &steps,
            FuncId(4),
            &[0],
            PureInput {
                instructions: n,
                ..constant
            },
        )
        .outcome
    };
    assert_eq!(run(2), Outcome::Stopped(PureStop::Instructions));
    assert_eq!(run(3), Outcome::Failed(vec!["Overflow".into()]));

    // A deep mechanical traversal needs more scratch than its two live
    // functions. An early stop returns both kinds of workspace to the caller.
    let chain = text::parse(include_str!(
        "../../../../hirsel-core-ir/samples/finalizer-chain.core"
    ))
    .unwrap();
    let chain = PureModule::new(&chain);
    for (room, want) in [
        (2, Outcome::Stopped(PureStop::Capacity)),
        (128, Outcome::Returned(vec![32])),
    ] {
        let scope = Scope {
            enclosed: true,
            room: room.into(),
        };
        assert_eq!(
            run_pure_scoped(&chain, FuncId(0), &[32], constant, &scope).outcome,
            want
        );
        assert_eq!(scope.room.get(), room);
    }
    // A host representation limit after successful logical admission is not a guest refusal.
    let huge = run_pure(
        &admission,
        FuncId(0),
        &[1u64 << 33],
        PureInput {
            limit: u64::MAX,
            ..constant
        },
    );
    assert_eq!(huge.outcome, Outcome::Stopped(PureStop::HostMemory));
    // twice(40) owns both 40-byte blocks before freeing either one.
    for (limit, want) in [
        (79, Outcome::Stopped(PureStop::Capacity)),
        (80, Outcome::Returned(vec![1, 0])),
    ] {
        let run = run_pure(
            &admission,
            FuncId(0),
            &[40],
            PureInput { limit, ..constant },
        );
        assert_eq!(run.outcome, want);
    }
}

/// Bug: Eval runs, or panics on, a contained import's guest stop. Contained
/// imports run only in native images, so the stop ends the run as foreign code
/// before any cleanup edge (FFI-15).
#[test]
fn guest_stop_is_foreign() {
    let module = text::parse(
        "core v1\nsig g0 = (u32) -> ()\nsig g1 = () -> ()\n\
         inst n0 = test@0/eval/exit [] []\ninst n1 = test@0/eval/trap [] []\n\
         fn f0 = n0 g0 {\nb0(v0: u32):\n  call rt.guest_exit g0 (v0) fail b1\n  unreachable\nb1:\n  return\n}\n\
         fn f1 = n1 g1 {\nb0:\n  call rt.guest_trap g1 () fail b1\n  unreachable\nb1:\n  return\n}\n",
    )
    .unwrap();
    let module = PureModule::new(&module);
    let constant = PureInput::constant(Default::default());
    for (f, args) in [(FuncId(0), &[7][..]), (FuncId(1), &[])] {
        assert_eq!(
            run_pure(&module, f, args, constant).outcome,
            Outcome::Stopped(PureStop::Foreign)
        );
    }
}
