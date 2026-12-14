//! Standalone `--sim` world entry point and host `SimNet` / `SimFs` provider binders.
//!
//! Compiled strictly under `#[cfg(feature = "sim-world")]` (classified `"test-only"` in
//! `tools/buck2/production-features.json`). Production runtime archives never link this module.

use hirsel_core_ids::{
    launch::{TEST_SIM_CAPTURE_ENV, TEST_SIM_SCRIPT_ENV, TEST_SIM_SKEW_ENV, TEST_SIM_STRATEGY_ENV},
    sim_token::SimScriptPayload,
};
use hirsel_rt_host::{entry::OsConfig, host_file};
use hirsel_rt_kernel::{
    Context,
    abi_sites::SourceTable,
    outcome::{self, OutcomeRecord},
    process::{Entry, NOT_STARTED, View, diagnostic},
    sim_hooks,
};
use hirsel_rt_sim::{
    CrossingRecord, RecordedChoice, SimCoordinator, SimMountId, SimMove, SimProfile, SimRunOutcome,
    SimScript, SimStrategy, SkewMode, launch_sim_with, with_active_world,
};
use std::{fmt::Write as _, sync::Arc};

/// Marker symbol present only in `sim-world` test runtime archives.
#[unsafe(no_mangle)]
pub static hirsel_core_sim_world_runtime: u8 = 1;

struct SimWorldRunMarker;

fn ensure_sim_world_bound(files: &host_file::Files) {
    let grants = files.registry.run_grants();
    if grants.sim_world().is_none() {
        let _ = hirsel_rt_host::sim_world::bind_sim_world(grants, Arc::new(SimWorldRunMarker));
    }
}

/// Bind a deterministic `WorldSimNet` / `WorldSimUdp` capability for a `--sim` test entry parameter.
///
/// # Safety
/// `context` is live inside the generated entry trampoline during a `sim-world` run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_sim_net(context: *mut Context) -> u64 {
    // SAFETY: entry trampoline pins `context` and its Unit-local `Files`.
    let files = unsafe { &*host_file::files(context) };
    ensure_sim_world_bound(files);
    files.registry.grant(
        hirsel_rt_host::sim_world::net_provider(),
        hirsel_rt_host::provider::PORT_ROOT,
    )
}

/// Bind a deterministic `WorldSimFs` in-memory mount for a `--sim` test entry parameter.
///
/// # Safety
/// `context` is live inside the generated entry trampoline during a `sim-world` run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_entry_sim_fs(context: *mut Context) -> u64 {
    // SAFETY: entry trampoline pins `context` and its Unit-local `Files`.
    let files = unsafe { &*host_file::files(context) };
    ensure_sim_world_bound(files);
    let mount_id = SimMountId(sim_hooks::alloc_object_id().unwrap_or(sim_hooks::SimObjectId(0)));
    let root_handle = with_active_world(|world| world.fs.create_mount(mount_id)).unwrap_or(0);
    files
        .registry
        .grant(hirsel_rt_host::sim_world::fs_provider(), root_handle)
}

/// Standalone OS entry for `--sim` test binaries: runs the root Unit and all spawned Units
/// on a single deterministic worker (`w = 1`) inside `hirsel_rt_sim::launch_sim_with`.
///
/// # Safety
/// `input`, `parameter_names`, and `sources` remain pinned for the lifetime of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_os_run_sim_world(
    input: *const OsConfig,
    parameter_names: *const View,
    sources: *const SourceTable,
    entry: Entry,
    omit_digest: u8,
    foreign_waits: u8,
    has_foreign: u8,
) -> u8 {
    outcome::init_from_env();
    // SAFETY: caller pins the generated `OsConfig` for the whole run.
    let os_config = unsafe { &*input };
    let stderr_fd = if os_config.stderr_fd == 0 {
        2
    } else {
        os_config.stderr_fd
    };
    let root_seed = match parse_env_seed() {
        Ok(seed) => seed,
        Err(msg) => return fail_not_started(stderr_fd, &msg),
    };
    let strategy_override = match std::env::var(TEST_SIM_STRATEGY_ENV) {
        Ok(raw) if !raw.is_empty() => match SimStrategy::parse(&raw) {
            Some(s) => Some(s),
            None => {
                return fail_not_started(
                    stderr_fd,
                    &format!("invalid {TEST_SIM_STRATEGY_ENV} value `{raw}`"),
                );
            }
        },
        _ => None,
    };
    let skew_override = match std::env::var(TEST_SIM_SKEW_ENV) {
        Ok(raw) if !raw.is_empty() => match SkewMode::parse(&raw) {
            Some(s) => Some(s),
            None => {
                return fail_not_started(
                    stderr_fd,
                    &format!("invalid {TEST_SIM_SKEW_ENV} value `{raw}`"),
                );
            }
        },
        _ => None,
    };
    let profile = SimProfile::from_seed_with_overrides(root_seed, strategy_override, skew_override);
    let mut coordinator = match std::env::var(TEST_SIM_SCRIPT_ENV) {
        Ok(raw) if !raw.is_empty() => match SimScriptPayload::decode_base32(&raw) {
            Ok(payload) => {
                let mut coord = SimCoordinator::with_script(
                    root_seed,
                    profile,
                    SimScript::sparse(payload.overrides),
                );
                if payload.use_explicit_skew_map {
                    coord.set_explicit_skew(payload.skew_overrides);
                }
                coord
            }
            Err(err) => {
                return fail_not_started(
                    stderr_fd,
                    &format!("invalid {TEST_SIM_SCRIPT_ENV}: {err}"),
                );
            }
        },
        _ => SimCoordinator::with_profile(root_seed, profile),
    };
    let capture_path = std::env::var_os(TEST_SIM_CAPTURE_ENV).filter(|v| !v.is_empty());
    if capture_path.is_some() {
        coordinator.enable_recording(true);
    }
    let cores = os_config.cores_grant();
    coordinator.world.allowances.dedicated_cores = cores.unwrap_or(0);

    struct Shared<T>(T);
    // SAFETY: single-worker `launch_sim_with` pins these pointers through completion.
    unsafe impl<T> Sync for Shared<T> {}
    let shared = Shared((os_config, parameter_names, sources));

    let result = launch_sim_with(coordinator, 1, os_config.root_limit, &|| {
        let &Shared((cfg, names, srcs)) = std::convert::identity(&shared);
        let mut cfg = *cfg;
        if cores.is_some()
            && let Some(count) = with_active_world(|world| world.allowances.dedicated_cores)
        {
            cfg.cores = u64::from(count) + 1;
        }
        // SAFETY: forwarded from `hirsel_core_os_run_sim_world` caller contract.
        unsafe {
            hirsel_rt_host::sim_world::run_sourced_sim(
                &cfg,
                names,
                srcs,
                entry,
                omit_digest != 0,
                |config, entry| {
                    if has_foreign != 0 {
                        crate::process::hirsel_core_run_with_foreign(
                            config,
                            entry,
                            foreign_waits != 0,
                        )
                    } else {
                        crate::process::hirsel_core_run(config, entry)
                    }
                },
            )
        }
    });

    match result {
        Ok(run) => {
            if let Some(path) = capture_path {
                let json = format_capture_json(&run.coordinator, &run.outcome);
                let _ = std::fs::write(path, json);
            }
            match run.outcome {
                SimRunOutcome::Exited(code) => code,
                SimRunOutcome::Stopped(stop) => {
                    let name = String::from_utf8_lossy(stop.as_bytes()).into_owned();
                    outcome::write_record(&OutcomeRecord::RunStop { name: name.clone() });
                    let line = format!("run stop: {name}\n");
                    diagnostic(stderr_fd, line.as_bytes());
                    102
                }
                SimRunOutcome::Deadlock(dl) => {
                    outcome::write_record(&OutcomeRecord::RunStop {
                        name: "SimDeadlock".into(),
                    });
                    let text = format!("run stop: SimDeadlock\n{dl}");
                    diagnostic(stderr_fd, text.as_bytes());
                    102
                }
                SimRunOutcome::OutsideWait(wait) => {
                    outcome::write_record(&OutcomeRecord::RunStop {
                        name: "SimOutsideWait".into(),
                    });
                    let text = format!("run stop: SimOutsideWait\n{wait}");
                    diagnostic(stderr_fd, text.as_bytes());
                    102
                }
            }
        }
        Err(err) => fail_not_started(stderr_fd, &format!("sim world launch failed: {err}")),
    }
}

fn parse_env_seed() -> Result<u64, String> {
    let Ok(raw) = std::env::var("HIRSEL_TEST_SIM_SEED") else {
        return Ok(0);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
            .map_err(|_| format!("invalid HIRSEL_TEST_SIM_SEED `{trimmed}`"))
    } else {
        trimmed
            .parse::<u64>()
            .map_err(|_| format!("invalid HIRSEL_TEST_SIM_SEED `{trimmed}`"))
    }
}

fn fail_not_started(stderr_fd: i32, message: &str) -> u8 {
    let full = format!("not started: {message}");
    outcome::write_record(&OutcomeRecord::NotStarted {
        message: full.clone(),
    });
    let line = format!("{full}\n");
    diagnostic(stderr_fd, line.as_bytes());
    NOT_STARTED
}

fn format_capture_json(coordinator: &SimCoordinator, outcome: &SimRunOutcome) -> String {
    let mut out = String::with_capacity(1024);
    let (trace_digest, preemptions, decisions_len, sparse, skews, interleaving) =
        if let Some(rec) = coordinator.recorder.as_ref() {
            let digest = rec.trace_digest(&coordinator.crossing_log).to_string();
            let interleaving = build_interleaving_lines(coordinator, rec.events());
            (
                digest,
                rec.preemption_count(),
                rec.decisions().len(),
                rec.sparse_overrides().clone(),
                rec.skew_events().clone(),
                interleaving,
            )
        } else {
            (
                String::new(),
                0,
                0,
                Default::default(),
                Default::default(),
                Vec::new(),
            )
        };
    let outcome_kind = match outcome {
        SimRunOutcome::Exited(code) => format!("exited:{code}"),
        SimRunOutcome::Stopped(stop) => {
            format!("stopped:{}", String::from_utf8_lossy(stop.as_bytes()))
        }
        SimRunOutcome::Deadlock(_) => "deadlock".to_owned(),
        SimRunOutcome::OutsideWait(_) => "outside-wait".to_owned(),
    };

    let _ = write!(
        out,
        "{{\"root_seed\":{},\"strategy\":\"{}\",\"skew_mode\":\"{}\",\"trace_digest\":\"{}\",\"preemptions\":{},\"now_world_ns\":{},\"step_count\":{},\"decisions_len\":{},\"outcome\":\"",
        coordinator.root_seed,
        coordinator.profile.strategy.as_str(),
        coordinator.profile.skew_mode.as_str(),
        trace_digest,
        preemptions,
        coordinator.now_world_ns,
        coordinator.step_count,
        decisions_len,
    );
    push_json_escaped(&mut out, &outcome_kind);
    out.push_str("\",\"sparse_overrides\":[");
    for (i, (&step, &idx)) in sparse.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "[{step},{idx}]");
    }
    out.push_str("],\"skew_events\":[");
    for (i, (&step, &delta_ns)) in skews.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "[{step},{delta_ns}]");
    }
    out.push_str("],\"interleaving\":[");
    for (i, line) in interleaving.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        push_json_escaped(&mut out, line);
        out.push('"');
    }
    out.push_str("]}\n");
    out
}

fn build_interleaving_lines(
    coordinator: &SimCoordinator,
    events: &[hirsel_rt_sim::SimDecision],
) -> Vec<String> {
    let mut lines = Vec::new();
    let max_lines = 48usize;
    let crossings: &[CrossingRecord] = &coordinator.crossing_log;
    let start = crossings.len().saturating_sub(max_lines);
    for rec in &crossings[start..] {
        let unit = rec
            .unit
            .map_or_else(|| "world".to_owned(), |u| format!("Unit({})", u.0));
        lines.push(format!(
            "step {} T={}ns {} {:?}",
            rec.step, rec.now_world_ns, unit, rec.point.kind
        ));
    }
    if lines.is_empty() {
        let ev_start = events.len().saturating_sub(max_lines);
        for ev in &events[ev_start..] {
            match ev.choice {
                RecordedChoice::Move(SimMove::RunUnit(u)) => {
                    lines.push(format!("step {} run Unit({})", ev.step, u.0));
                }
                RecordedChoice::Move(SimMove::DeliverArrival(lane)) => {
                    lines.push(format!("step {} deliver {:?}", ev.step, lane));
                }
                RecordedChoice::TieBreak { at_world_ns } => {
                    lines.push(format!(
                        "step {} tie-break @{}ns -> {}",
                        ev.step, at_world_ns, ev.chosen_index
                    ));
                }
            }
        }
    }
    lines
}

fn push_json_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}
