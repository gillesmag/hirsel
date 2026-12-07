//! The driver's report of each case, and the run stop that may end it.
use super::*;

pub(super) struct NativeReport {
    pub(super) outcome: eval::Outcome,
    pub(super) used: u64,
    pub(super) trace: Vec<u64>,
    pub(super) admissions: usize,
    pub(super) messages: Vec<String>,
    pub(super) arc_events: Vec<(u8, u64)>,
    pub(super) sites: Vec<u64>,
    pub(super) peak_reserved: Option<u64>,
}
impl NativeReport {
    /// A run stop ends the process where it is: it has only its name.
    pub(super) fn stopped(name: &'static str) -> Self {
        NativeReport {
            outcome: eval::Outcome::Stopped(name),
            used: 0,
            trace: Vec::new(),
            admissions: 0,
            messages: Vec::new(),
            arc_events: Vec::new(),
            sites: Vec::new(),
            peak_reserved: None,
        }
    }
}
/// One case's line of the driver's output.
pub(super) fn native_report(
    module: &Module,
    case: &Case,
    observing: bool,
    line: &str,
) -> NativeReport {
    let mut parts = line.split('|');
    let peak_reserved = observing.then(|| parts.next().unwrap().parse().unwrap());
    let mut values = parts.next().unwrap().split_whitespace();
    let status = values.next().unwrap();
    let outcome = if status == "R" {
        let signature =
            &module.signatures[module.functions[case.function.index()].signature.index()];
        eval::Outcome::Returned(
            values
                .enumerate()
                .map(|(i, v)| eval::observed(signature.results[i], v.parse().unwrap()))
                .collect(),
        )
    } else {
        eval::Outcome::Failed(values.map(str::to_string).collect())
    };
    NativeReport {
        outcome,
        peak_reserved,
        used: parts.next().unwrap().parse().unwrap(),
        trace: parts
            .next()
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect(),
        admissions: parts.next().unwrap().parse().unwrap(),
        messages: parts
            .next()
            .unwrap()
            .split_whitespace()
            .map(str::to_string)
            .collect(),
        arc_events: parts
            .next()
            .unwrap()
            .split_whitespace()
            .map(|pair| {
                let (kind, value) = pair.split_once(':').unwrap();
                (kind.parse().unwrap(), value.parse().unwrap())
            })
            .collect(),
        sites: parts
            .next()
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect(),
    }
}

/// The output of a driver run, and the name of the run stop that ended it.
pub(super) fn stopped_output(command: &mut Command) -> (String, Option<&'static str>) {
    let out = command
        .output()
        .unwrap_or_else(|e| panic!("{command:?}: {e}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stop = (out.status.code() == Some(102))
        .then(|| stderr.strip_prefix("run stop: ")?.strip_suffix('\n'))
        .flatten();
    assert!(
        (out.status.success() || stop.is_some()) && !stderr.contains("checked allocator: leaked "),
        "{command:?}: {}\n{}\n{stderr}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
    );
    let stop = stop.map(|name| &*Box::leak(name.to_owned().into_boxed_str()));
    (String::from_utf8(out.stdout).unwrap(), stop)
}
