//! Current-spec explanations, extracted from docs/spec when the compiler is built.
//! There is no separately authored guidance or fallback to the old language catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Rule {
    pub id: &'static str,
    pub title: &'static str,
    pub spec_file: &'static str,
    pub anchor: &'static str,
    /// First prose paragraph of the rule, with source wrapping removed; Markdown retained.
    pub statement: &'static str,
}

/// A front-end case with explicit refusal assertions for a rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Example {
    pub path: &'static str,
    pub source: &'static str,
    pub assertions: &'static [&'static str],
}

include!(concat!(env!("OUT_DIR"), "/catalogue.rs"));
/// All current rules, sorted by ID. Suitable for explain --list and JSON serialization.
pub fn rules() -> &'static [Rule] {
    RULES
}
/// Exact rule lookup; unknown IDs have no fabricated explanation.
pub fn rule(id: &str) -> Option<&'static Rule> {
    RULES
        .binary_search_by_key(&id, |r| r.id)
        .ok()
        .map(|i| &RULES[i])
}
/// Only passages selected from the specification and backed by a corpus law.
pub fn rule_for(id: &str, shape: Option<&str>) -> Option<&'static Rule> {
    CALL_RULES
        .iter()
        .find(|(s, r)| r.id == id && Some(*s) == shape)
        .map(|(_, r)| r)
        .or_else(|| rule(id))
}
/// The smallest case asserting a refusal for this rule, if one exists.
pub fn example(id: &str) -> Option<&'static Example> {
    example_for(id, "")
}

/// The smallest case asserting this exact refusal shape.
pub fn example_for(id: &str, shape: &str) -> Option<&'static Example> {
    EXAMPLES
        .binary_search_by(|(key, _)| key.cmp(&(id, shape)))
        .ok()
        .map(|i| &EXAMPLES[i].1)
}

pub fn explain_command(id: &str, shape: Option<&str>) -> String {
    match shape {
        Some(shape) => format!(
            "hirsel explain {id} --shape '{}'",
            shape.replace('\'', "'\\''")
        ),
        None => format!("hirsel explain {id}"),
    }
}

/// Populate `diag.explain` (`command`, `spec_url`, and inline rule `statement`) from `diag.rule`.
pub fn enrich(diag: &mut hirsel_envelope::Diagnostic, spec_url: impl Fn(&str, &str) -> String) {
    enrich_shape(diag, None, spec_url);
}

pub fn enrich_shape(
    diag: &mut hirsel_envelope::Diagnostic,
    shape: Option<String>,
    spec_url: impl Fn(&str, &str) -> String,
) {
    let Some(rule_id) = diag.rule.as_deref() else {
        return;
    };
    let Some(entry) = rule_for(rule_id, shape.as_deref()) else {
        return;
    };
    diag.explain = Some(hirsel_envelope::ExplainRef {
        command: explain_command(entry.id, shape.as_deref()),
        shape,
        spec_url: Some(spec_url(entry.spec_file, entry.anchor)),
        statement: Some(entry.statement.to_owned()),
    });
}

#[cfg(test)]
hirsel_guard::install!();
#[cfg(test)]
mod tests;
