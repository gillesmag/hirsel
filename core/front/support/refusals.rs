//! A case's diagnostic expectations compared with the refusals a check reported. The
//! compiler corpus and the refusal cases of `hirsel test` (PROG-4) both decide a case here.
use super::case_source::{DiagnosticExpectation, expectations};

/// One reported refusal, with its sites written the way a case writes them.
pub struct Found {
    pub rule: String,
    /// The primary site as `LINE:COL`.
    pub at: String,
    pub message: String,
    /// Each causal site: `LINE:COL` in the case's own file, else the module that holds it.
    pub causes: Vec<String>,
    pub declared: Option<String>,
    pub required: Option<String>,
    pub shape: Option<String>,
}

pub struct Compared<'a> {
    pub failures: Vec<String>,
    /// How many `// expect:` lines the source has.
    pub expectations: usize,
    /// How many of them are `refuse` lines.
    pub refusals: usize,
    /// The expectations that state no diagnostic, left for the caller to read.
    pub rest: Vec<&'a str>,
}

/// The refusals must be exactly the `refuse` lines, and each `cause` and `compared` line
/// must hold. A `message` line names text the message of the refusal it names contains.
/// With `complete`, the corpus's PROG-7 obligation, every refusal that has causal sites
/// also states them in a `cause` line and every one that compares two facts states them
/// in a `compared` line.
pub fn compare<'a>(source: &'a str, found: &[Found], complete: bool) -> Compared<'a> {
    let mut want_refusals = vec![];
    let mut want_causes = vec![];
    let mut want_compared = vec![];
    let mut failures = vec![];
    let mut rest = vec![];
    let mut count = 0;
    for e in expectations(source) {
        count += 1;
        let words: Vec<&str> = e.split_whitespace().collect();
        match DiagnosticExpectation::parse(e, &words) {
            Some(DiagnosticExpectation::Refuse { rule, at }) => {
                want_refusals.push(format!("{rule} at {at}"));
            }
            Some(DiagnosticExpectation::Cause { rule, at, from }) => {
                want_causes.push(format!("{rule} at {at} from {from}"));
            }
            Some(DiagnosticExpectation::Compared {
                head,
                declared,
                required,
            }) => want_compared.push(format!("{head} | {declared} | {required}")),
            Some(DiagnosticExpectation::Shape { rule, at, shape }) => {
                if !found.iter().any(|row| {
                    row.rule == rule && row.at == at && row.shape.as_deref() == Some(shape)
                }) {
                    failures.push(format!("missing shape {rule} at {at}: {shape}"));
                }
            }
            Some(DiagnosticExpectation::Message { rule, at, text }) => {
                if !found
                    .iter()
                    .any(|r| r.rule == rule && r.at == at && r.message.contains(&text))
                {
                    failures.push(format!("missing message {rule} at {at}: {text}"));
                }
            }
            None => rest.push(e),
        }
    }
    let mut got_refusals: Vec<String> = found
        .iter()
        .map(|r| format!("{} at {}", r.rule, r.at))
        .collect();
    got_refusals.sort();
    want_refusals.sort();
    if got_refusals != want_refusals {
        let detail: Vec<_> = found
            .iter()
            .map(|r| format!("{} at {}: {}", r.rule, r.at, r.message))
            .collect();
        failures.push(format!("refusals: want {want_refusals:?}, got {detail:?}"));
    }
    let mut got_causes: Vec<String> = found
        .iter()
        .filter(|r| !r.causes.is_empty())
        .map(|r| format!("{} at {} from {}", r.rule, r.at, r.causes.join(" ")))
        .collect();
    got_causes.sort();
    want_causes.sort();
    if !holds(&want_causes, &got_causes, complete) {
        failures.push(format!("causes: want {want_causes:?}, got {got_causes:?}"));
    }
    let mut got_compared: Vec<String> = found
        .iter()
        .filter(|r| r.declared.is_some() || r.required.is_some())
        .map(|r| {
            format!(
                "{} at {} | {} | {}",
                r.rule,
                r.at,
                r.declared.as_deref().unwrap_or("-"),
                r.required.as_deref().unwrap_or("-")
            )
        })
        .collect();
    got_compared.sort();
    want_compared.sort();
    if !holds(&want_compared, &got_compared, complete) {
        failures.push(format!(
            "compared: want {want_compared:?}, got {got_compared:?}"
        ));
    }
    Compared {
        failures,
        expectations: count,
        refusals: want_refusals.len(),
        rest,
    }
}

fn holds(want: &[String], got: &[String], complete: bool) -> bool {
    if complete {
        want == got
    } else {
        want.iter().all(|line| got.contains(line))
    }
}
