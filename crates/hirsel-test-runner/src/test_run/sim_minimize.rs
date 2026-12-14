use super::TestOutcome;
use super::launch::LaunchSpec;
use hirsel_core_ids::{
    DefPath,
    launch::{TEST_SIM_CAPTURE_ENV, TEST_SIM_SCRIPT_ENV, TEST_SIM_SKEW_ENV},
    sim_token::{SimScheduleToken, SimScriptPayload},
};
use hirsel_observation_format::outcome::{self, OutcomeRecord};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub const DEFAULT_MINIMIZE_BUDGET: Duration = Duration::from_secs(5);

pub(super) struct SimLaunchContext {
    pub spec: LaunchSpec,
    pub build_digest_short: String,
    pub root_seed: u64,
    pub enable_minimize: bool,
    pub explicit_replay_token: Option<String>,
    pub host_nondeterministic: bool,
}

impl LaunchSpec {
    pub(super) fn clone_for_sim(&self) -> Self {
        Self {
            collection: None,
            place_seed: self.place_seed.clone(),
            open_places: self.open_places.clone(),
            sealed_creds: self.sealed_creds.clone(),
            test_sweep: None,
            sweep_jobs: 1,
            memory_budget: self.memory_budget,
            program: self.program.clone(),
            args: self.args.clone(),
            env: self.env.clone(),
            slots: self.slots.clone(),
            image: self.image.clone(),
            laws: None,
            coverage: None,
            foreign: self.foreign,
            timeout: self.timeout,
        }
    }
}

pub(super) fn configure_sim_command(
    command: &mut std::process::Command,
    options: &hirsel_core_driver::native::NativeOptions,
    build_identity: &hirsel_core_ids::ContentHash,
) -> Result<Option<(String, bool, Option<String>)>, hirsel_core_driver::NativeStop> {
    if !options.sim_providers.sim_world {
        return Ok(None);
    }
    let build_digest_short = SimScheduleToken::short_digest(build_identity);
    let mut enable_minimize = true;
    let mut explicit_replay_token = None;
    if let Some(cfg) = &options.sim_config {
        enable_minimize = cfg.minimize;
        if let Some(skew) = &cfg.skew {
            command.env(TEST_SIM_SKEW_ENV, skew);
        }
        if let Some(strategy) = &cfg.strategy {
            command.env(hirsel_core_ids::launch::TEST_SIM_STRATEGY_ENV, strategy);
        }
        if let Some(token) = &cfg.replay {
            token
                .verify_build_digest(&build_digest_short, cfg.allow_build_drift)
                .map_err(hirsel_core_driver::NativeStop::Entry)?;
            command.env(TEST_SIM_SKEW_ENV, &token.skew_mode);
            command.env(TEST_SIM_SCRIPT_ENV, token.payload.encode_base32());
            explicit_replay_token = Some(token.encode());
        }
    }
    Ok(Some((
        build_digest_short,
        enable_minimize,
        explicit_replay_token,
    )))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SimCapture {
    pub root_seed: u64,
    pub strategy: String,
    pub skew_mode: String,
    pub trace_digest: String,
    pub preemptions: usize,
    pub now_world_ns: u64,
    pub step_count: u64,
    pub decisions_len: usize,
    pub outcome: String,
    pub sparse_overrides: Vec<(u64, u16)>,
    pub skew_events: Vec<(u64, u64)>,
    pub interleaving: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SimFailureInfo {
    pub root_seed: u64,
    pub strategy: String,
    pub skew_mode: String,
    pub build_digest_short: String,
    pub trace_digest: String,
    pub original_preemptions: usize,
    pub minimized_preemptions: usize,
    pub override_count: usize,
    pub skew_count: usize,
    pub minimized: bool,
    pub token: Option<String>,
    pub interleaving: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FailureSignature {
    exit_code: Option<i32>,
    timed_out: bool,
    kind: String,
    primary: String,
}

impl FailureSignature {
    pub(crate) fn of(outcome: &TestOutcome) -> Self {
        let decoded = outcome.outcome_record.as_deref().and_then(outcome::decode);
        let (kind, primary) = match decoded {
            Some(OutcomeRecord::CauseChain(causes)) if !causes.is_empty() => {
                let first = &causes[0];
                let kind = outcome::cause_name(first.kind)
                    .unwrap_or("Cause")
                    .to_owned();
                let primary = format!(
                    "{}:{}",
                    first.site.as_deref().unwrap_or(""),
                    first
                        .detail
                        .as_deref()
                        .or(first.message.as_deref())
                        .unwrap_or("")
                );
                (kind, primary)
            }
            Some(OutcomeRecord::RunStop { name }) => ("RunStop".to_owned(), name),
            Some(OutcomeRecord::NotStarted { message }) => ("NotStarted".to_owned(), message),
            Some(OutcomeRecord::MainError { message }) => ("MainError".to_owned(), message),
            _ => {
                let first_line = String::from_utf8_lossy(&outcome.output.stderr)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_owned();
                ("Exit".to_owned(), first_line)
            }
        };
        Self {
            exit_code: outcome.output.status.code(),
            timed_out: outcome.timed_out,
            kind,
            primary,
        }
    }
}

fn is_outside_wait_capture(capture: &SimCapture) -> bool {
    capture.outcome == super::SIM_CAPTURE_OUTSIDE_WAIT
}

#[allow(clippy::too_many_arguments)]
pub(super) fn capture_and_minimize(
    test: &DefPath,
    base_spec: &LaunchSpec,
    initial_outcome: &TestOutcome,
    build_digest_short: &str,
    root_seed: u64,
    enable_minimize: bool,
    explicit_replay_token: Option<&str>,
    budget: Duration,
) -> Option<SimFailureInfo> {
    if initial_outcome.is_sim_outside_wait() {
        return None;
    }
    let target_sig = FailureSignature::of(initial_outcome);
    let (initial_cap_outcome, initial_capture) = run_with_capture(test, base_spec, None, None)?;
    if initial_cap_outcome.is_sim_outside_wait() || is_outside_wait_capture(&initial_capture) {
        return None;
    }
    let original_preemptions = initial_capture.preemptions;

    if let Some(existing_token) = explicit_replay_token {
        return Some(SimFailureInfo {
            root_seed,
            strategy: initial_capture.strategy,
            skew_mode: initial_capture.skew_mode,
            build_digest_short: build_digest_short.to_owned(),
            trace_digest: initial_capture.trace_digest,
            original_preemptions,
            minimized_preemptions: initial_capture.preemptions,
            override_count: initial_capture.sparse_overrides.len(),
            skew_count: initial_capture.skew_events.len(),
            minimized: false,
            token: Some(existing_token.to_owned()),
            interleaving: initial_capture.interleaving,
        });
    }

    let skew_mode = initial_capture.skew_mode.clone();
    let strategy = initial_capture.strategy.clone();
    let use_explicit_skew = !initial_capture.skew_events.is_empty();

    if !enable_minimize {
        let payload = SimScriptPayload {
            overrides: initial_capture.sparse_overrides.iter().copied().collect(),
            skew_overrides: initial_capture.skew_events.iter().copied().collect(),
            use_explicit_skew_map: use_explicit_skew,
        };
        let token = SimScheduleToken {
            build_digest_short: build_digest_short.to_owned(),
            root_seed,
            skew_mode: skew_mode.clone(),
            payload,
        }
        .encode();
        return Some(SimFailureInfo {
            root_seed,
            strategy,
            skew_mode,
            build_digest_short: build_digest_short.to_owned(),
            trace_digest: initial_capture.trace_digest,
            original_preemptions,
            minimized_preemptions: initial_capture.preemptions,
            override_count: initial_capture.sparse_overrides.len(),
            skew_count: initial_capture.skew_events.len(),
            minimized: false,
            token: Some(token),
            interleaving: initial_capture.interleaving,
        });
    }

    let deadline = Instant::now() + budget;
    let initial_skews: BTreeMap<u64, u64> = initial_capture.skew_events.iter().copied().collect();

    let mut best_overrides = initial_capture.sparse_overrides.clone();
    let mut best_capture = initial_capture;
    let probe_overrides = |candidate: &[(u64, u16)]| -> Option<SimCapture> {
        let payload = SimScriptPayload {
            overrides: candidate.iter().copied().collect(),
            skew_overrides: initial_skews.clone(),
            use_explicit_skew_map: use_explicit_skew,
        };
        let (outcome, cap) =
            run_with_capture(test, base_spec, Some(&payload), Some(skew_mode.as_str()))?;
        (!outcome.passed()
            && !outcome.is_sim_outside_wait()
            && !is_outside_wait_capture(&cap)
            && FailureSignature::of(&outcome) == target_sig)
            .then_some(cap)
    };

    best_overrides = ddmin_reduce(
        best_overrides,
        deadline,
        &mut |cand| {
            let cap = probe_overrides(cand)?;
            best_capture = cap;
            Some(best_capture.decisions_len as u64)
        },
        |(step, _), limit| *step < limit,
    );

    let mut best_skews: Vec<(u64, u64)> = best_capture
        .skew_events
        .iter()
        .copied()
        .filter(|(step, _)| *step <= best_capture.step_count)
        .collect();
    if use_explicit_skew && !best_skews.is_empty() && Instant::now() < deadline {
        let fixed_overrides: BTreeMap<u64, u16> = best_overrides.iter().copied().collect();
        best_skews = ddmin_reduce(
            best_skews,
            deadline,
            &mut |cand_skews| {
                let payload = SimScriptPayload {
                    overrides: fixed_overrides.clone(),
                    skew_overrides: cand_skews.iter().copied().collect(),
                    use_explicit_skew_map: true,
                };
                let (outcome, cap) =
                    run_with_capture(test, base_spec, Some(&payload), Some(skew_mode.as_str()))?;
                if !outcome.passed()
                    && !outcome.is_sim_outside_wait()
                    && !is_outside_wait_capture(&cap)
                    && FailureSignature::of(&outcome) == target_sig
                {
                    best_capture = cap;
                    Some(best_capture.step_count)
                } else {
                    None
                }
            },
            |(step, _), limit| *step <= limit,
        );
    }

    let decision_horizon = best_capture.decisions_len as u64;
    best_overrides.retain(|(step, _)| *step < decision_horizon);
    best_skews.retain(|(step, _)| *step <= best_capture.step_count);

    let final_payload = SimScriptPayload {
        overrides: best_overrides.iter().copied().collect(),
        skew_overrides: best_skews.iter().copied().collect(),
        use_explicit_skew_map: use_explicit_skew,
    };
    let final_skew_mode = if final_payload.skew_overrides.is_empty() && use_explicit_skew {
        "off".to_owned()
    } else {
        skew_mode
    };
    let final_payload_for_token = if final_skew_mode == "off" {
        SimScriptPayload {
            overrides: final_payload.overrides,
            skew_overrides: BTreeMap::new(),
            use_explicit_skew_map: false,
        }
    } else {
        final_payload
    };

    // Final capture pass on the minimized payload so trace_digest / preemptions /
    // interleaving match `--sim-replay <token>` verbatim.
    if let Some((outcome, cap)) = run_with_capture(
        test,
        base_spec,
        Some(&final_payload_for_token),
        Some(final_skew_mode.as_str()),
    ) {
        if outcome.is_sim_outside_wait() || is_outside_wait_capture(&cap) {
            return None;
        }
        if !outcome.passed() {
            best_capture = cap;
        }
    }

    let token = SimScheduleToken {
        build_digest_short: build_digest_short.to_owned(),
        root_seed,
        skew_mode: final_skew_mode.clone(),
        payload: final_payload_for_token.clone(),
    }
    .encode();

    Some(SimFailureInfo {
        root_seed,
        strategy,
        skew_mode: final_skew_mode,
        build_digest_short: build_digest_short.to_owned(),
        trace_digest: best_capture.trace_digest,
        original_preemptions,
        minimized_preemptions: best_capture.preemptions,
        override_count: final_payload_for_token.overrides.len(),
        skew_count: final_payload_for_token.skew_overrides.len(),
        minimized: true,
        token: Some(token),
        interleaving: best_capture.interleaving,
    })
}

pub(crate) fn ddmin_reduce<T: Clone>(
    mut items: Vec<T>,
    deadline: Instant,
    test_fn: &mut impl FnMut(&[T]) -> Option<u64>,
    keep_within: impl Fn(&T, u64) -> bool,
) -> Vec<T> {
    if items.is_empty() || Instant::now() >= deadline {
        return items;
    }
    if test_fn(&[]).is_some() {
        return Vec::new();
    }
    let mut n = 2usize.min(items.len());
    while items.len() > 1 && Instant::now() < deadline {
        let len = items.len();
        let chunk_size = len.div_ceil(n);
        let mut reduced = false;
        let mut start = 0usize;
        while start < len && Instant::now() < deadline {
            let end = (start + chunk_size).min(len);
            let mut candidate = Vec::with_capacity(len - (end - start));
            candidate.extend_from_slice(&items[..start]);
            candidate.extend_from_slice(&items[end..]);
            if let Some(horizon) = test_fn(&candidate) {
                candidate.retain(|item| keep_within(item, horizon));
                items = candidate;
                n = n.saturating_sub(1).max(2).min(items.len().max(1));
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if n >= len {
                break;
            }
            n = (n * 2).min(len);
        }
    }
    items
}

fn run_with_capture(
    test: &DefPath,
    base_spec: &LaunchSpec,
    script: Option<&SimScriptPayload>,
    skew_override: Option<&str>,
) -> Option<(TestOutcome, SimCapture)> {
    let capture_file = tempfile::NamedTempFile::new().ok()?;
    let capture_path = capture_file.path().to_path_buf();
    let mut spec = base_spec.clone_for_sim();
    spec.set_env(TEST_SIM_CAPTURE_ENV, &capture_path.to_string_lossy());
    if let Some(skew) = skew_override {
        spec.set_env(TEST_SIM_SKEW_ENV, skew);
    }
    if let Some(payload) = script {
        spec.set_env(TEST_SIM_SCRIPT_ENV, &payload.encode_base32());
    }
    let ran = spec.run().ok()?;
    let outcome = ran.outcome(test);
    let raw = std::fs::read_to_string(&capture_path).ok()?;
    let capture: SimCapture = serde_json::from_str(&raw).ok()?;
    Some((outcome, capture))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddmin_reduces_synthetic_schedule_to_minimal_critical_overrides() {
        let initial: Vec<(u64, u16)> = (0..40).map(|i| (i as u64, 1)).collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        let minimized = ddmin_reduce(
            initial,
            deadline,
            &mut |cand| {
                let has_7 = cand.iter().any(|&(s, _)| s == 7);
                let has_23 = cand.iter().any(|&(s, _)| s == 23);
                (has_7 && has_23).then_some(25)
            },
            |&(step, _), limit| step < limit,
        );
        assert_eq!(minimized, vec![(7, 1), (23, 1)]);
    }

    #[test]
    fn ddmin_fast_path_clears_when_greedy_baseline_fails() {
        let initial: Vec<(u64, u16)> = (0..16).map(|i| (i as u64, 1)).collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        let minimized = ddmin_reduce(
            initial,
            deadline,
            &mut |_| Some(100),
            |&(step, _), limit| step < limit,
        );
        assert!(minimized.is_empty());
    }
}
