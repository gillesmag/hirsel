//! A failed test's `failure {kind, site, detail}`, top-level envelope
//! diagnostics, and reproduction command (`docs/spec/cli.md`, "Test failures").
//! Runtime outcomes arrive on the typed `HIRSEL_OUTCOME_FD` channel (D5 S3);
//! guest stderr is never scraped for structured failure fields.
use super::{Engine, Source, TestOutcome};
use hirsel_core_driver::NativeStop;
use hirsel_core_ids::DefPath;
use hirsel_envelope::{
    CauseLink, CauseLinkKind, Diagnostic, DiagnosticKind, RefusalCode, SourceSite, Span,
};
use hirsel_observation_format::outcome::{self, CauseRecord, OutcomeRecord};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};

fn failure(kind: &str, site: Option<&str>, detail: Option<String>) -> Value {
    json!({"kind": kind, "site": site, "detail": detail})
}

/// The failure of a run that ended without passing.
pub(super) fn of_outcome(outcome: &TestOutcome) -> Value {
    if let Some((sweep, ordinal, problem)) = outcome.sweep_failure() {
        let mut row = problem.map_or_else(
            || of_run(outcome),
            |problem| failure(sweep.name(), None, Some(problem.to_owned())),
        );
        if let Some(ordinal) = ordinal {
            row[sweep.name()] = ordinal.into();
        }
        return row;
    }
    let Some(recorded) = &outcome.recorded else {
        return of_run(outcome);
    };
    // Never retried: a determined run that contradicts its recorded pass is a
    // runtime or runner fault, reported with both runs' outputs.
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    let output = &outcome.output;
    let mut run = json!({
        "status": output.status.code(),
        "stdout": text(&output.stdout),
        "stderr": text(&output.stderr),
    });
    if !output.status.success() {
        run["failure"] = of_run(outcome);
    }
    let mut failure = failure("nondeterministic", None, contradiction(outcome));
    failure["recorded"] = json!({
        "status": 0,
        "stdout": text(&recorded.stdout),
        "stderr": text(&recorded.stderr),
    });
    if let Some(tester) = recorded.tester {
        failure["recorded"]["tester"] = tester.to_string().into();
    }
    failure["run"] = run;
    failure
}

/// What of a run differs from the recorded pass it contradicts: its status,
/// stdout and stderr, or else its requested observations.
pub(super) fn contradiction(outcome: &TestOutcome) -> Option<String> {
    let recorded = outcome.recorded.as_ref()?;
    let output = &outcome.output;
    let mut differs: Vec<&str> = [
        (!output.status.success(), "status"),
        (output.stdout != recorded.stdout, "stdout"),
        (output.stderr != recorded.stderr, "stderr"),
    ]
    .into_iter()
    .filter_map(|(differs, part)| differs.then_some(part))
    .collect();
    if differs.is_empty() {
        differs.push("observations");
    }
    let detail = format!("differs from the recorded pass in {}", differs.join(", "));
    Some(match recorded.tester {
        Some(id) => format!("{detail} (tester {id})"),
        None => detail,
    })
}

/// The failure of a run's own outcome, decoded from its typed outcome record
/// (`HIRSEL_OUTCOME_FD` or evaluator outcome) without scraping stderr.
fn of_run(outcome: &TestOutcome) -> Value {
    if outcome.timed_out {
        return failure("timed_out", None, None);
    }
    if outcome.output.status.success()
        && let Some(cause) = outcome.unobserved_laws()
    {
        return failure("unobserved", None, Some(cause.to_owned()));
    }
    let decoded = outcome.outcome_record.as_deref().and_then(outcome::decode);
    let status = outcome.output.status;
    match status.code() {
        Some(101) => match decoded {
            Some(OutcomeRecord::CauseChain(causes)) if !causes.is_empty() => {
                let mut rows = causes.iter().map(cause_record_value);
                let mut primary = rows.next().unwrap();
                let rest: Vec<Value> = rows.collect();
                if !rest.is_empty() {
                    primary["causes"] = rest.into();
                }
                primary
            }
            _ => failure("failure", None, None),
        },
        Some(102) => match decoded {
            Some(OutcomeRecord::RunStop { name }) => failure("run_stop", None, Some(name)),
            _ => failure("run_stop", None, None),
        },
        Some(103) => match decoded {
            Some(OutcomeRecord::NotStarted { message }) => {
                failure("not_started", None, Some(message))
            }
            _ => failure("not_started", None, None),
        },
        Some(code) => match decoded {
            Some(OutcomeRecord::MainError { message }) if code == 1 => {
                failure("error", None, Some(message))
            }
            _ => failure("exit", None, Some(format!("status {code}"))),
        },
        None => match status.signal() {
            Some(signal) => {
                let mut row = failure("signal", None, Some(status.to_string()));
                row["signal"] = signal.into();
                row
            }
            None => failure("exit", None, Some(hirsel_launch::outcome_text(status))),
        },
    }
}

/// The stream is reported only after the requested output write succeeded.
pub(super) fn attach_stderr_path(row: &mut Value, path: Option<PathBuf>, json: bool) {
    let Some(path) = path else { return };
    let failure = &row["failure"];
    let run = if failure["kind"] == "nondeterministic" {
        &failure["run"]["failure"]
    } else {
        failure
    };
    if matches!(run["kind"].as_str(), Some("signal" | "exit")) {
        if !json {
            println!("  stderr: {}", path.display());
        }
        row["stderr_path"] = path.display().to_string().into();
    }
}

fn cause_record_value(record: &CauseRecord) -> Value {
    let kind = outcome::cause_name(record.kind).unwrap_or("failure");
    let mut detail = if let Some(detail) = &record.detail {
        Some(detail.clone())
    } else if let Some(message) = &record.message {
        Some(message.clone())
    } else if let (Some(requested), Some(available)) = (record.requested, record.available) {
        Some(format!("requested: {requested}, available: {available}"))
    } else {
        None
    };
    if let Some(limit) = record.root_limit {
        let note = format!("root limit {limit} bytes, raise tests.root_limit");
        detail = Some(match detail {
            Some(existing) => format!("{existing} ({note})"),
            None => note,
        });
    }
    failure(kind, record.site.as_deref(), detail)
}

/// Write the terminal summary's failed groups and one repro per group.
pub fn write_failure_groups(out: &mut impl Write, rows: &[Value]) -> io::Result<()> {
    struct Group<'a> {
        first: usize,
        count: usize,
        sample: &'a Value,
    }

    let mut groups = BTreeMap::new();
    for (index, row) in rows.iter().enumerate() {
        if row["passed"] != false || row["repro"].as_str().is_none() {
            continue;
        }
        let failure = &row["failure"];
        let located = |cause: &Value| cause["site"].as_str().is_some_and(|site| !site.is_empty());
        let cause = std::iter::once(failure)
            .chain(failure["causes"].as_array().into_iter().flatten())
            .find(|cause| located(cause))
            .unwrap_or(failure);
        let site = cause["site"].as_str().filter(|site| !site.is_empty());
        let detail = cause["detail"].as_str().filter(|_| site.is_none());
        let key = (
            row["definition"].as_str().unwrap(),
            row["engine"].as_str(),
            cause["kind"].as_str().unwrap_or("failure"),
            site,
            detail,
        );
        let group = groups.entry(key).or_insert(Group {
            first: index,
            count: 0,
            sample: row,
        });
        group.count += 1;
        if let Some(seed) = row["seed"].as_u64()
            && group.sample["seed"]
                .as_u64()
                .is_none_or(|current| seed < current)
        {
            group.sample = row;
        }
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_unstable_by_key(|(_, group)| group.first);
    for ((test, engine, kind, site, detail), group) in groups {
        write!(out, "  failure group {test}")?;
        if let Some(engine) = engine {
            write!(out, " ({engine})")?;
        }
        let detail = detail.and_then(|detail| detail.lines().next());
        write!(out, ": {}", describe(kind, detail))?;
        if let Some(site) = site {
            write!(out, " at {site}")?;
        }
        let unit = if group.count == 1 { "run" } else { "runs" };
        write!(out, " ({} {unit}", group.count)?;
        if let Some(seed) = group.sample["seed"].as_u64() {
            write!(out, ", sample seed {seed}")?;
        }
        writeln!(out, ")")?;
        writeln!(out, "  {}", group.sample["repro"].as_str().unwrap())?;
    }
    Ok(())
}

/// The failure of a run the runner stopped before it ended on its own.
pub(super) fn of_stop(stop: &NativeStop) -> Value {
    let site = match stop {
        NativeStop::ForeignRecording { site, .. } => Some(site.as_str()),
        _ => None,
    };
    failure("stopped", site, Some(stop.to_string()))
}

/// Convert failed test report rows into canonical top-level envelope diagnostics.
pub fn diagnostics_from_rows(rows: &[Value]) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for row in rows {
        if row["passed"] != false || row["not_run"] == true {
            continue;
        }
        let definition = row["definition"].as_str().unwrap_or("test");
        if row["refusal"] == true {
            let detail = row["failures"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "refusal case failed".to_owned());
            out.push(Diagnostic::error(
                DiagnosticKind::Runtime,
                RefusalCode::TestFailed,
                format!("{definition}: {detail}"),
            ));
            continue;
        }
        let failure_val = &row["failure"];
        let kind_str = failure_val["kind"].as_str().unwrap_or("failure");
        let detail = failure_val["detail"].as_str();
        let code = match kind_str {
            "timed_out" => RefusalCode::TimedOut,
            "run_stop" => RefusalCode::RunStop,
            "not_started" => RefusalCode::NotStarted,
            "nondeterministic" => RefusalCode::Nondeterministic,
            "unobserved" => RefusalCode::UnobservedLaws,
            "stopped" => RefusalCode::LaunchFailed,
            "Overflow" | "Bounds" | "Division" | "Unwrap" | "Fail" | "Cancelled" | "Capacity"
            | "OutOfTime" | "Stack" | "failure" => RefusalCode::RuntimeFailure,
            _ => RefusalCode::TestFailed,
        };
        let mut message = format!("{definition}: {}", describe(kind_str, detail));
        if let Some(path) = row["stderr_path"].as_str() {
            message.push_str(&format!("; stderr saved to {path}"));
        }
        let mut diag = Diagnostic::error(DiagnosticKind::Runtime, code, message);
        diag.primary = failure_val["site"].as_str().and_then(parse_source_site);
        if let Some(link) = cause_link_from_value(failure_val) {
            diag.cause_chain.push(link);
        }
        if let Some(causes) = failure_val["causes"].as_array() {
            for cause in causes {
                if let Some(link) = cause_link_from_value(cause) {
                    diag.cause_chain.push(link);
                }
            }
        }
        out.push(diag);
    }
    out
}

fn describe<'a>(kind: &'a str, detail: Option<&'a str>) -> std::borrow::Cow<'a, str> {
    match detail.filter(|detail| !detail.is_empty()) {
        Some(detail) if kind == "signal" => detail.into(),
        Some(detail) => format!("{kind}: {detail}").into(),
        None => kind.into(),
    }
}

fn parse_source_site(site: &str) -> Option<SourceSite> {
    let (prefix, col_str) = site.rsplit_once(':')?;
    let (module, line_str) = prefix.rsplit_once(':')?;
    let line = line_str.parse::<usize>().ok()?;
    let column = col_str.parse::<usize>().ok()?;
    (!module.is_empty()).then(|| SourceSite {
        module: module.to_owned(),
        span: Span { start: 0, end: 0 },
        line: Some(line),
        column: Some(column),
        end_line: None,
        end_column: None,
        line_text: None,
    })
}

fn cause_link_from_value(val: &Value) -> Option<CauseLink> {
    let kind_str = val["kind"].as_str()?;
    let kind = match kind_str {
        "Overflow" => CauseLinkKind::Overflow,
        "Bounds" => CauseLinkKind::Bounds,
        "Division" => CauseLinkKind::Division,
        "Unwrap" => CauseLinkKind::Unwrap,
        "Fail" => CauseLinkKind::Fail,
        "Cancelled" => CauseLinkKind::Cancelled,
        "Capacity" => CauseLinkKind::Capacity,
        "OutOfTime" => CauseLinkKind::OutOfTime,
        "Stack" => CauseLinkKind::Stack,
        "run_stop" => CauseLinkKind::RunStop,
        "not_started" => CauseLinkKind::StartupGrant,
        _ => return None,
    };
    let message = val["detail"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map_or_else(|| kind_str.to_owned(), str::to_owned);
    Some(CauseLink {
        kind,
        code: None,
        rule: None,
        message,
        site: val["site"].as_str().and_then(parse_source_site),
        data: None,
    })
}

/// What reproduces one failed run alone: the package directory and every
/// setting of the original command but its selection, rounds, scheduling,
/// several engines and report format.
#[derive(Clone, Debug, Default)]
pub struct Repro {
    pub dir: String,
    pub settings: Vec<String>,
}

impl Repro {
    /// `engine` is the failed run's, when the command named several.
    pub fn line(&self, test: &DefPath, seed: Option<u64>, engine: Option<Engine>) -> String {
        let mut words = vec![
            "hirsel".to_owned(),
            "test".to_owned(),
            self.dir.clone(),
            "--exact".to_owned(),
            test.to_string(),
        ];
        if let Some(seed) = seed {
            words.extend(["--seed".to_owned(), seed.to_string()]);
        }
        if let Some(engine) = engine {
            words.extend(["--backend".to_owned(), engine.name().to_owned()]);
        }
        words.extend(self.settings.iter().cloned());
        words
            .iter()
            .map(|word| quote(word))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl Repro {
    /// `--debug`: the repro line that replays the run's kept tape instead of
    /// recording a new one.
    pub fn replay(
        &self,
        test: &DefPath,
        seed: Option<u64>,
        engine: Option<Engine>,
        tape: &Path,
    ) -> String {
        let mut settings: Vec<String> = self
            .settings
            .iter()
            .filter(|word| *word != "--debug")
            .cloned()
            .collect();
        settings.extend([
            "--replay".into(),
            "--tape".into(),
            tape.display().to_string(),
        ]);
        Self {
            dir: self.dir.clone(),
            settings,
        }
        .line(test, seed, engine)
    }

    /// `--debug`: the command that opens a kept tape in the debugger.
    pub fn debug(tape: &Path) -> String {
        format!("hirsel debug {}", quote(&tape.to_string_lossy()))
    }
}

/// A POSIX shell word that reads back as `word`.
pub(super) fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// A run's counts by row result.
#[derive(Default, serde::Serialize)]
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
    pub timed_out: usize,
    pub cached: usize,
    pub not_run: usize,
}

impl Summary {
    pub(super) fn from_rows(rows: &[serde_json::Value]) -> Self {
        let mut summary = Self::default();
        for row in rows {
            if row["not_run"] == true {
                summary.not_run += 1;
            } else if row["timed_out"] == true {
                summary.timed_out += 1;
            } else if row["passed"] == false {
                summary.failed += 1;
            } else if row["source"] == Source::Cached.as_str() {
                summary.cached += 1;
            } else {
                summary.passed += 1;
            }
        }
        summary
    }
}
