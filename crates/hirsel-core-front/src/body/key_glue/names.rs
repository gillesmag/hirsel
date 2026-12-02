//! The core names of the key glue operations.
use super::*;

/// The core path (module, name) of every glue operation [`KeyOp::named`] reads:
/// the core operations a body reaches without a declaration (W5's inventory).
pub const GLUE_OPERATIONS: [(&str, &str); 17] = [
    ("map", "$key_hash"),
    ("map", "$key_place"),
    ("map", "$key_strong"),
    ("map", "$key_class"),
    ("map", "$key_fold"),
    ("map", "$key_equal"),
    ("map", "$candidate_equal"),
    ("order", "$compare"),
    ("order", "$lt"),
    ("order", "$le"),
    ("order", "$gt"),
    ("order", "$ge"),
    ("core", "$clone"),
    ("span", "$encode"),
    ("core", "$needs_drop"),
    ("telemetry", "$dims"),
    ("telemetry", "$dim"),
];

impl KeyOp {
    /// The glue operation instance row `key` names, if it is glue: its argument rows
    /// name the operation's type.
    pub fn of(key: &InstanceKey) -> Option<(Self, TypeId)> {
        let op = Self::named(&key.definition)?;
        Some((op, *key.arguments.first()?))
    }
    /// The operation `definition` names,.
    fn named(definition: &DefPath) -> Option<Self> {
        let d = &definition.0;
        if d.package.name != "core" || !d.name.starts_with('$') {
            return None;
        }
        Some(match (d.modules.as_slice(), d.name.as_str()) {
            ([m], "$key_hash") if m == "map" => Self::Hash,
            ([m], "$key_place") if m == "map" => Self::Place,
            ([m], "$key_strong") if m == "map" => Self::Strong,
            ([m], "$key_class") if m == "map" => Self::Class,
            ([m], "$key_fold") if m == "map" => Self::Fold,
            ([m], "$key_equal") if m == "map" => Self::Equal,
            ([m], "$candidate_equal") if m == "map" => Self::CandidateEqual,
            ([m], "$compare") if m == "order" => Self::Order,
            ([m], "$lt") if m == "order" => Self::Ordered(CompareOp::Lt),
            ([m], "$le") if m == "order" => Self::Ordered(CompareOp::Le),
            ([m], "$gt") if m == "order" => Self::Ordered(CompareOp::Gt),
            ([m], "$ge") if m == "order" => Self::Ordered(CompareOp::Ge),
            ([m], "$clone") if m == "core" => Self::Clone,
            ([m], "$encode") if m == "span" => Self::Encode,
            ([m], "$needs_drop") if m == "core" => Self::NeedsDrop,
            ([m], "$dims") if m == "telemetry" => Self::Dims,
            ([m], "$dim") if m == "telemetry" => Self::Dim,
            _ => return None,
        })
    }
}

/// Whether `definition` is a glue operation: an instance materialised from its
/// arguments' closures alone ([`crate::body::templates::materialize_glue`]), with no
/// published definition.
pub fn is_glue(definition: &DefPath) -> bool {
    KeyOp::named(definition).is_some() || crate::body::codec_glue::is_glue(definition)
}
