//! Describe runs tape the private reply, not the entry signature's inert slots.
use super::*;

pub(super) fn install_reply(run: &mut Run, tape: &Tape) -> Result<(), Fault> {
    let source = if run.mode == 0 {
        Provider {
            state: (run as *mut Run).cast(),
            issue: write_describe,
            ..NO_HOST
        }
    } else {
        NO_HOST
    };
    let (p, h, _) = tape.on_tape_stream(format::StreamGrant::Stdout, (source, 0), false)?;
    run.describe_tape = (p, h);
    Ok(())
}

pub(super) unsafe fn invoke_describe(
    run: &mut Run,
    tape: Tape,
    context: *mut Context,
    config: &Config,
    result: *mut MainResult,
) -> u8 {
    // The describe entry keeps the signature's slots, but none designates
    // a capability. Only the private reply stream goes through the tape.
    run.grants.resize(run.requirements_len, 0);
    let substituted = Config {
        grants: run.grants.as_ptr(),
        grants_len: run.grants.len(),
        capabilities: ptr::null(),
        capabilities_len: 0,
        launch: &*run.launch,
        ..*config
    };
    // SAFETY: invoke pins the entry, context and result until the entry returns.
    unsafe {
        let failed = (run.entry)(context, &substituted, result);
        run.complete(tape, context, failed, &*result)
    }
}

unsafe extern "C" fn write_describe(state: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: Run pins the original launch callback/state and the request's bytes.
    unsafe {
        let run = &*state.cast::<Run>();
        let bytes = &(*request).buffer;
        let written = run
            .describe_output
            .is_some_and(|(write, state)| write(state, bytes.data, bytes.len));
        done(Outcome {
            written: if written { bytes.len as u64 } else { 0 },
            error: if written {
                IoError::OK
            } else {
                IoError { tag: 5, code: 0 }
            },
            ..Outcome::default()
        })
    }
}

pub(super) unsafe extern "C" fn emit_describe(
    state: *mut u8,
    bytes: *const u8,
    len: usize,
) -> bool {
    // SAFETY: process startup pins Run; the private transport pins its output.
    unsafe {
        let (p, h) = (*state.cast::<Run>()).describe_tape;
        let mut r = request(
            STDOUT,
            0,
            h,
            &[],
            Buffer {
                data: bytes.cast_mut(),
                len,
                capacity: 0,
            },
        );
        if (p.wait)(p.state, &mut r, 0).kind != WAIT_READY {
            return false;
        }
        let step = (p.issue)(p.state, &mut r, 0);
        if step.kind != STEP_DONE {
            return false;
        }
        let out = (p.deliver)(p.state, &mut r, step.outcome);
        out.status == 0 && out.error == IoError::OK
    }
}
