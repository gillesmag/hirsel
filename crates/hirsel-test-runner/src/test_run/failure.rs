//! A failed test's `failure {kind, site, detail}` and its reproduction command
//! (`docs/spec/cli.md`, "Test failures"). The run's stderr lines are PROG-3's
//! outcome table; this reads them back into fields.
use super::{Engine, Source, TestOutcome};
use hirsel_core_driver::NativeStop;
use hirsel_core_ids::DefPath;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;

/// FAIL-2's closed list of primary causes.
const CAUSES: [&str; 9] = [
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

/// The failure of a run's own outcome.
fn of_run(outcome: &TestOutcome) -> Value {
    if outcome.timed_out {
        return failure("timed_out", None, None);
    }
    if outcome.output.status.success()
        && let Some(cause) = outcome.unobserved_laws()
    {
        return failure("unobserved", None, Some(cause.to_owned()));
    }
    let stderr = String::from_utf8_lossy(&outcome.output.stderr);
    let lines: Vec<&str> = stderr.lines().filter(|line| !line.is_empty()).collect();
    let status = outcome.output.status;
    match status.code() {
        Some(101) => {
            // The cause chain ends stderr, primary first.
            let start = lines
                .iter()
                .rposition(|line| cause(line).is_none())
                .map_or(0, |last| last + 1);
            let mut causes = lines[start..].iter().filter_map(|line| cause(line));
            match causes.next() {
                Some(mut primary) => {
                    let rest: Vec<Value> = causes.collect();
                    if !rest.is_empty() {
                        primary["causes"] = rest.into();
                    }
                    primary
                }
                None => failure("failure", None, lines.last().map(|line| (*line).to_owned())),
            }
        }
        Some(102) => failure(
            "run_stop",
            None,
            lines
                .iter()
                .rev()
                .find_map(|line| line.strip_prefix("run stop: "))
                .map(str::to_owned),
        ),
        Some(103) => failure("not_started", None, Some(lines.join("\n"))),
        Some(code) => match lines.last().and_then(|line| line.strip_prefix("error: ")) {
            Some(text) if code == 1 => failure("error", None, Some(text.to_owned())),
            _ => failure("exit", None, Some(format!("status {code}"))),
        },
        None => failure(
            "signal",
            None,
            status.signal().map(|signal| format!("signal {signal}")),
        ),
    }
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
        write!(out, ": {kind}")?;
        if let Some(site) = site {
            write!(out, " at {site}")?;
        } else if let Some(detail) = detail.and_then(|detail| detail.lines().next()) {
            write!(out, ": {detail}")?;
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

/// One PROG-3 cause line: `NAME at SITE`, `Fail("TEXT") at SITE`,
/// `Unwrap at SITE: DETAIL` or `Capacity(requested: N, available: A) at SITE[ (NOTE)]`.
fn cause(line: &str) -> Option<Value> {
    let name_end = line
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(line.len());
    let kind = &line[..name_end];
    if !CAUSES.contains(&kind) {
        return None;
    }
    let mut rest = &line[name_end..];
    let mut detail = None;
    if let Some(inner) = rest.strip_prefix('(') {
        let (text, after) = if kind == "Fail" {
            debug_string(inner)?
        } else {
            let close = inner.find(')')?;
            (inner[..close].to_owned(), &inner[close + 1..])
        };
        detail = Some(text);
        rest = after;
    }
    let rest = rest.strip_prefix(" at ")?;
    let (site, tail) = split_site(rest);
    match tail {
        Some(Tail::Detail(text)) => detail = Some(text.to_owned()),
        Some(Tail::Note(note)) => {
            detail = Some(match detail {
                Some(detail) => format!("{detail} ({note})"),
                None => note.to_owned(),
            })
        }
        None => {}
    }
    Some(failure(kind, Some(site), detail))
}

enum Tail<'a> {
    Detail(&'a str),
    Note(&'a str),
}

/// A site is `PATH:LINE:COLUMN` (or a bare site number) with no space or `": "`.
fn split_site(rest: &str) -> (&str, Option<Tail<'_>>) {
    if let Some((site, detail)) = rest.split_once(": ") {
        if !site.contains(' ') {
            return (site, Some(Tail::Detail(detail)));
        }
    }
    if let Some((site, note)) = rest.split_once(" (") {
        return (site, note.strip_suffix(')').map(Tail::Note));
    }
    (rest, None)
}

/// A Rust `{:?}` string at the start of `text`: its value and what follows its `)`.
fn debug_string(text: &str) -> Option<(String, &str)> {
    let mut chars = text.strip_prefix('"')?.char_indices();
    let mut value = String::new();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => {
                let after = text[1 + index + 1..].strip_prefix(')')?;
                return Some((value, after));
            }
            '\\' => value.push(match chars.next()?.1 {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                '0' => '\0',
                'u' => {
                    let (_, '{') = chars.next()? else {
                        return None;
                    };
                    let mut code = 0;
                    loop {
                        match chars.next()?.1 {
                            '}' => break,
                            digit => code = code * 16 + digit.to_digit(16)?,
                        }
                    }
                    char::from_u32(code)?
                }
                other => other,
            }),
            c => value.push(c),
        }
    }
    None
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
    pub fn replay(&self, test: &DefPath, seed: Option<u64>, tape: &Path) -> String {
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
        .line(test, seed, None)
    }

    /// `--debug`: the command that opens a kept tape in the debugger.
    pub fn debug(tape: &Path) -> String {
        format!("hirsel debug {}", quote(&tape.to_string_lossy()))
    }
}

/// A POSIX shell word that reads back as `word`.
fn quote(word: &str) -> String {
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
