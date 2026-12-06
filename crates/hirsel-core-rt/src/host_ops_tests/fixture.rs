use super::*;
use hirsel_core_ids::launch::GrantKind;

unsafe extern "C" fn wait(state: *mut u8, request: *mut Request, token: u64) -> Wait {
    unsafe {
        (*state.cast::<State>()).os.as_mut().map_or(
            Wait {
                kind: WAIT_READY,
                deadline_ns: 0,
            },
            |os| {
                let provider = os.provider();
                (provider.wait)(provider.state, request, token)
            },
        )
    }
}
unsafe extern "C" fn step_issue(s: *mut u8, r: *mut Request, token: u64) -> Step {
    // SAFETY: the provider owns both pinned operands here.
    unsafe {
        let outcome = issue(s, r);
        let state = &mut *s.cast::<State>();
        if matches!(state.scenario, Scenario::IoSweep) && (*r).operation == OPEN {
            state.pending_open = Some(outcome);
            hirsel_rt_kernel::readiness::hirsel_core_ready(token);
            return Step {
                kind: STEP_PENDING,
                ..Step::default()
            };
        }
        Step {
            kind: STEP_DONE,
            outcome,
            deadline_ns: 0,
        }
    }
}

unsafe extern "C" fn resume_open(state: *mut u8, _: *mut Request, _: u64) -> Step {
    // SAFETY: the pending open pins the fixture provider.
    let state = unsafe { &mut *state.cast::<State>() };
    state.resumed += 1;
    Step {
        outcome: state.pending_open.take().unwrap(),
        ..Step::default()
    }
}
unsafe extern "C" fn deliver(state: *mut u8, r: *mut Request, out: Outcome) -> Outcome {
    // SAFETY: recording delivery borrows only callback metadata, not carrier ownership.
    unsafe {
        (*state.cast::<State>()).delivered.push((*r).operation);
    }
    out
}
unsafe extern "C" fn diagnostic(state: *mut u8, p: *const u8, n: usize) {
    // SAFETY: run pins its diagnostic bytes through this callback.
    unsafe {
        (*state.cast::<State>())
            .diagnostics
            .extend_from_slice(std::slice::from_raw_parts(p, n));
    }
}
pub(super) fn fixture(scripted: bool, scenario: Scenario, args: &[&[u8]]) -> (u8, Box<State>) {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let mut os = Box::new(hirsel_rt_host::os::OsProvider::new(
        File::create(root.join("stdout")).unwrap().into(),
        File::create(root.join("stderr")).unwrap().into(),
    ));
    let directory = os.grant(root).unwrap();
    // A real EACCES, independent of path confinement.
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(root.join("denied"), b"secret").unwrap();
    std::fs::set_permissions(root.join("denied"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let mut state = Box::new(State {
        os: (!scripted).then_some(os),
        directory: if scripted { 7 } else { directory },
        scenario,
        issued: vec![],
        delivered: vec![],
        stdout: vec![],
        stderr: vec![],
        diagnostics: vec![],
        observed: vec![],
        created: false,
        made: false,
        close_next_read: false,
        pending_open: None,
        resumed: 0,
    });
    let provider = Provider {
        state: (&mut *state as *mut State).cast(),
        wait: wait,
        issue: step_issue,
        resume: resume_open,
        abort: hirsel_rt_host::provider::immediate::abort,
        deliver,
    };
    let grants = [
        Grant {
            kind: GrantKind::Dir as u8,
            provider: &provider,
            handle: state.directory,
            terminal: false,
        },
        Grant {
            kind: GrantKind::Clock as u8,
            provider: &provider,
            handle: 0,
            terminal: false,
        },
        Grant {
            kind: GrantKind::Stdout as u8,
            provider: &provider,
            handle: 0,
            terminal: false,
        },
        Grant {
            kind: GrantKind::Stderr as u8,
            provider: &provider,
            handle: 0,
            terminal: false,
        },
        Grant {
            kind: GrantKind::Args as u8,
            provider: &provider,
            handle: 0,
            terminal: false,
        },
    ];
    let carriers = args.iter().map(|a| literal(a)).collect::<Vec<_>>();
    let config = Config {
        launch: std::ptr::null(),
        describe_output: None,
        root_limit: 4096,
        args: carriers.as_ptr(),
        args_len: carriers.len(),
        grants: ptr::null(),
        grants_len: 0,
        provider: &provider,
        state: provider.state,
        diagnostic,
        describe: None,
        scheduler: Default::default(),
        stop_fd: 0,
        capabilities: grants.as_ptr(),
        capabilities_len: grants.len(),
        close_grants: None,
    };
    // SAFETY: all run-owned operands and callback state outlive the synchronous run.
    let status = unsafe { hirsel_core_run(&config, entry) };
    assert_eq!(state.issued, state.delivered, "issue/delivery order");
    if !scripted {
        state.stdout = std::fs::read(root.join("stdout")).unwrap();
        state.stderr = std::fs::read(root.join("stderr")).unwrap();
        if matches!(scenario, Scenario::IoSweep) {
            state.stdout = std::fs::read(root.join("log")).unwrap();
        }
    }
    (status, state)
}
