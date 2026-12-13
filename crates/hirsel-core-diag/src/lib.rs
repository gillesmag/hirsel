#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Rule {
    pub id: &'static str,
    pub title: &'static str,
    pub spec_file: &'static str,
    pub anchor: &'static str,
    /// First prose paragraph of the rule, with source wrapping removed; Markdown retained.
    pub statement: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Example {
    pub path: &'static str,
    pub source: &'static str,
    pub assertions: &'static [&'static str],
}

include!(concat!(env!("OUT_DIR"), "/catalogue.rs"));

pub fn rules() -> &'static [Rule] {
    RULES
}

pub fn rule(id: &str) -> Option<&'static Rule> {
    RULES
        .binary_search_by_key(&id, |r| r.id)
        .ok()
        .map(|i| &RULES[i])
}

pub fn rule_for(id: &str, shape: Option<&str>) -> Option<&'static Rule> {
    CALL_RULES
        .iter()
        .find(|(s, r)| r.id == id && Some(*s) == shape)
        .map(|(_, r)| r)
        .or_else(|| rule(id))
}

pub fn example(id: &str) -> Option<&'static Example> {
    example_for(id, "")
}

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
