//! Canonical Draft 2020-12 JSON Schema for the Hirsel CLI v2 envelope and NDJSON stream records,
//! plus a schema-driven Draft 2020-12 validator used as the test oracle.

use crate::{RefusalCode, SCHEMA_VERSION};
use serde_json::{Value, json};

/// Shared `$defs` referenced by both `Envelope` and `StreamRecord` schemas and `--help --json`.
pub fn shared_defs() -> Value {
    let refusal_codes: Vec<&'static str> = RefusalCode::ALL.iter().map(|c| c.as_str()).collect();
    json!({
        "ExitClass": {
            "enum": [
                "ok", "negative", "invalid", "refused", "needs_flag", "transient", "trust",
                "pending", "rejected", "missing", "no_platform_host", "blocked",
                "not_a_place", "interrupted", "forwarded"
            ]
        },
        "Outcome": {
            "type": "object",
            "additionalProperties": false,
            "required": ["kind", "effect"],
            "properties": {
                "kind": { "type": "string", "minLength": 1 },
                "effect": {
                    "enum": ["none", "possible", "partial", "committed", "retired", "retiring", "awaiting_store"]
                },
                "phase": { "type": "string" }
            }
        },
        "Refusal": {
            "type": "object",
            "additionalProperties": false,
            "required": ["code", "exit_class", "message", "retry"],
            "properties": {
                "code": { "$ref": "#/$defs/RefusalCode" },
                "exit_class": { "$ref": "#/$defs/ExitClass" },
                "message": { "type": "string", "minLength": 1 },
                "retry": { "$ref": "#/$defs/RetryPolicy" },
                "field": { "type": "string" }
            }
        },
        "StreamRefusal": {
            "type": "object",
            "additionalProperties": false,
            "required": ["code", "exit_class", "message", "retry", "diagnostics"],
            "properties": {
                "code": { "$ref": "#/$defs/RefusalCode" },
                "exit_class": { "$ref": "#/$defs/ExitClass" },
                "message": { "type": "string", "minLength": 1 },
                "retry": { "$ref": "#/$defs/RetryPolicy" },
                "field": { "type": "string" },
                "diagnostics": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "$ref": "#/$defs/Diagnostic" },
                    "contains": {
                        "type": "object",
                        "required": ["severity"],
                        "properties": { "severity": { "const": "error" } }
                    }
                }
            }
        },
        "RetryPolicy": {
            "oneOf": [
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind"],
                    "properties": { "kind": { "enum": ["none", "read"] } }
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "after_seconds"],
                    "properties": {
                        "kind": { "const": "after" },
                        "after_seconds": { "type": "integer", "minimum": 0 }
                    }
                }
            ]
        },
        "RefusalCode": {
            "type": "string",
            "pattern": "^[a-z][a-z0-9_]*$",
            "enum": refusal_codes
        },
        "SiteRef": {
            "oneOf": [
                {"type":"object","additionalProperties":false,"required":["primary"],"properties":{"primary":{"const":true}}},
                {"type":"object","additionalProperties":false,"required":["secondary"],"properties":{"secondary":{"type":"integer","minimum":0}}}
            ]
        },
        "ComparisonSide": {
            "type":"object","additionalProperties":false,"required":["value","path"],
            "properties":{
                "value":{"type":"string"},
                "site":{"$ref":"#/$defs/SiteRef"},
                "path":{"type":"array","maxItems":64,"items":{
                    "type":"object","additionalProperties":false,"required":["kind"],
                    "properties":{
                        "kind":{"enum":["parameter","result","argument","tuple_field","array_element","view","anchor","anchored","ownership","effect"]},
                        "index":{"type":"integer","minimum":0},"name":{"type":"string"}
                    }
                }}
            }
        },
        "Comparison": {
            "type":"object","additionalProperties":false,"required":["kind","call","provided","expected","origin","partial"],
            "properties":{
                "kind":{"enum":["arity","parameter_mode","effect","callable_kind","type","repeated_parameter","bound","unresolved"]},
                "call":{"type":"object","additionalProperties":false,"required":["site"],"properties":{
                    "definition":{"type":"string"},"site":{"$ref":"#/$defs/SiteRef"},
                    "ordinal":{"type":"integer","minimum":0},"formal":{"type":"string"},"producer":{"type":"string"}
                }},
                "provided":{"$ref":"#/$defs/ComparisonSide"},
                "expected":{"$ref":"#/$defs/ComparisonSide"},
                "origin":{"type":"object","additionalProperties":false,"required":["kind"],"properties":{
                    "kind":{"enum":["explicit_type_argument","expected_result","declared_parameter","argument","within_argument","unknown"]},
                    "definition":{"type":"string"},"call":{"$ref":"#/$defs/SiteRef"},"formal":{"type":"integer","minimum":0},
                    "other":{"type":"integer","minimum":0},"site":{"$ref":"#/$defs/SiteRef"}
                }},
                "partial":{"type":"boolean"}
            }
        },
        "Diagnostic": {
            "type": "object",
            "additionalProperties": false,
            "required": ["severity", "kind", "code", "message"],
            "properties": {
                "severity": { "enum": ["error", "warning", "note"] },
                "kind": { "enum": ["refusal", "gap", "resource", "runtime", "authority", "input", "transport", "internal"] },
                "code": { "$ref": "#/$defs/RefusalCode" },
                "rule": { "type": "string", "minLength": 1 },
                "explain": { "$ref": "#/$defs/ExplainRef" },
                "message": { "type": "string", "minLength": 1 },
                "primary": { "$ref": "#/$defs/SourceSite" },
                "secondary": { "type": "array", "items": { "$ref": "#/$defs/SecondarySpan" } },
                "comparison": {"$ref":"#/$defs/Comparison"},
                "declared": { "type": "string" },
                "required": { "type": "string" },
                "repair": { "$ref": "#/$defs/RepairFact" },
                "fixes": { "type": "array", "items": { "$ref": "#/$defs/Fix" } },
                "cause_chain": { "type": "array", "items": { "$ref": "#/$defs/CauseLink" } },
                "available_members": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["name", "signature"],
                        "properties": {
                            "name": { "type": "string" },
                            "signature": { "type": "string" }
                        }
                    }
                },
                "missing_patterns": { "type": "array", "items": { "type": "string" } },
                "field": { "type": "string" },
                "rendered": { "type": "string" }
            }
        },
        "ExplainRef": {
            "type": "object",
            "additionalProperties": false,
            "required": ["command"],
            "properties": {
                "command": { "type": "string", "pattern": "^hirsel explain .+" },
                "shape": { "type": "string" },
                "spec_url": { "type": "string" },
                "statement": { "type": "string" }
            }
        },
        "Span": {
            "type": "object",
            "additionalProperties": false,
            "required": ["start", "end"],
            "properties": {
                "start": { "type": "integer", "minimum": 0 },
                "end": { "type": "integer", "minimum": 0 }
            }
        },
        "SourceSite": {
            "type": "object",
            "additionalProperties": false,
            "required": ["module", "span"],
            "properties": {
                "module": { "type": "string" },
                "span": { "$ref": "#/$defs/Span" },
                "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 1 },
                "end_line": { "type": "integer", "minimum": 1 },
                "end_column": { "type": "integer", "minimum": 1 },
                "line_text": { "type": "string" }
            }
        },
        "SecondarySpan": {
            "type": "object",
            "additionalProperties": false,
            "required": ["site", "role"],
            "properties": {
                "site": { "$ref": "#/$defs/SourceSite" },
                "role": {
                    "enum": [
                        "declared_here", "conflicts_here", "moved_here", "viewed_here", "lent_mut_here",
                        "reserved_here", "opened_here", "derived_here", "authority_hop", "manifest_entry",
                        "budget_knob", "related_value", "related_field", "related_key", "omitted_field",
                        "declared_default", "schema_rule"
                    ]
                },
                "label": { "type": "string" }
            }
        },
        "CauseLink": {
            "type": "object",
            "additionalProperties": false,
            "required": ["kind", "message"],
            "properties": {
                "kind": {
                    "enum": [
                        "overflow", "bounds", "division", "unwrap", "fail", "cancelled", "capacity",
                        "out_of_time", "stack", "authority_hop", "dependency_check", "startup_grant",
                        "run_stop", "install_refusal", "host_error", "validator_fault"
                    ]
                },
                "code": { "$ref": "#/$defs/RefusalCode" },
                "rule": { "type": "string" },
                "message": { "type": "string" },
                "site": { "$ref": "#/$defs/SourceSite" },
                "data": {}
            }
        },
        "RepairFact": {
            "type": "object",
            "required": ["kind"],
            "properties": {
                "kind": {
                    "enum": [
                        "missing_capability", "untyped_numeric_literal", "unwritable_place", "moved_place",
                        "unparenthesized_subject", "missing_mut_arg", "mut_in_pattern", "declared_definition",
                        "method_as_function", "opaque_member", "missing_pattern", "unresolved_name", "widen_operand",
                        "missing_arguments", "closure_parameter_types",
                        "missing_grant", "authority_exceeds_ceiling", "budget_exceeded",
                        "unknown_config_field", "needs_consent_flag", "unknown_command", "refused_flag"
                    ]
                }
            }
        },
        "Fix": {
            "type": "object",
            "additionalProperties": false,
            "required": ["applicability", "edits"],
            "properties": {
                "applicability": { "enum": ["safe", "maybe", "placeholder"] },
                "edits": { "type": "array", "minItems": 1, "items": { "$ref": "#/$defs/Edit" } },
                "signature": { "type": "string" },
                "verified": { "$ref": "#/$defs/Verified" }
            }
        },
        "Verified": {
            "type": "object",
            "additionalProperties": false,
            "required": ["answered", "introduced"],
            "properties": {
                "answered": { "type": "boolean" },
                "introduced": { "type": "array", "items": { "$ref": "#/$defs/Introduced" } }
            }
        },
        "Introduced": {
            "type": "object",
            "additionalProperties": false,
            "required": ["rule", "message", "module", "span"],
            "properties": {
                "rule": { "type": ["string", "null"] },
                "message": { "type": "string" },
                "module": { "type": ["string", "null"] },
                "span": { "anyOf": [{ "$ref": "#/$defs/Span" }, { "type": "null" }] }
            }
        },
        "Edit": {
            "type": "object",
            "additionalProperties": false,
            "required": ["module", "span", "old", "text"],
            "properties": {
                "module": { "type": "string" },
                "span": { "$ref": "#/$defs/Span" },
                "line": { "type": "integer", "minimum": 1 },
                "column": { "type": "integer", "minimum": 1 },
                "end_line": { "type": "integer", "minimum": 1 },
                "end_column": { "type": "integer", "minimum": 1 },
                "old": { "type": "string" },
                "text": { "type": "string" }
            }
        },
        "NextAction": {
            "oneOf": [
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "argv"],
                    "properties": {
                        "kind": { "const": "argv" },
                        "argv": { "type": "array", "minItems": 1, "items": { "type": "string" } },
                        "method": { "type": "string" },
                        "summary": { "type": "string" }
                    }
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "argv", "applicability"],
                    "properties": {
                        "kind": { "const": "fix" },
                        "argv": { "type": "array", "minItems": 1, "items": { "type": "string" } },
                        "applicability": { "enum": ["safe", "maybe", "placeholder"] }
                    }
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "rule", "argv"],
                    "properties": {
                        "kind": { "const": "explain" },
                        "rule": { "type": "string" },
                        "argv": { "type": "array", "minItems": 1, "items": { "type": "string" } }
                    }
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "fix"],
                    "properties": {
                        "kind": { "const": "edit" },
                        "fix": { "$ref": "#/$defs/Fix" },
                        "summary": { "type": "string" }
                    }
                },
                {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["kind", "operation", "argv"],
                    "properties": {
                        "kind": { "const": "op_decide" },
                        "operation": { "type": "string" },
                        "plan_digest": { "type": "string" },
                        "argv": { "type": "array", "minItems": 1, "items": { "type": "string" } }
                    }
                }
            ]
        },
        "StreamRecord": {
            "type": "object",
            "additionalProperties": false,
            "required": ["v", "kind", "subject", "payload"],
            "properties": {
                "v": { "const": SCHEMA_VERSION },
                "kind": { "enum": ["snapshot", "event", "gap", "refusal", "end"] },
                "subject": {},
                "operation": {},
                "cursor": { "type": ["string", "null"] },
                "observed_at": { "type": ["string", "null"] },
                "payload": {}
            },
            "allOf": [
                {
                    "if": { "properties": { "kind": { "const": "refusal" } } },
                    "then": { "properties": { "payload": { "$ref": "#/$defs/StreamRefusal" } } }
                },
                {
                    "if": { "properties": { "kind": { "const": "end" } } },
                    "then": { "properties": { "payload": { "$ref": "#" } } }
                }
            ]
        }
    })
}

/// Canonical Draft 2020-12 JSON Schema for `Envelope<R>` (`G-99`: `v: 2`, top-level `diagnostics`).
pub fn envelope_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://hirsel.ai/schemas/cli-envelope.v2.json",
        "title": "Hirsel CLI Envelope v2",
        "type": "object",
        "additionalProperties": false,
        "required": ["v", "command", "contract", "exit", "exit_class", "outcome", "result", "diagnostics", "error", "next"],
        "properties": {
            "v": { "const": SCHEMA_VERSION },
            "command": { "type": "string", "minLength": 1 },
            "contract": { "enum": ["read", "plan", "submit", "execute", "wait"] },
            "exit": { "type": "integer", "minimum": 0, "maximum": 255 },
            "exit_class": { "$ref": "#/$defs/ExitClass" },
            "target": {},
            "operation": {},
            "outcome": { "$ref": "#/$defs/Outcome" },
            "result": {},
            "diagnostics": { "type": "array", "items": { "$ref": "#/$defs/Diagnostic" } },
            "error": { "oneOf": [{ "type": "null" }, { "$ref": "#/$defs/Refusal" }] },
            "next": { "type": "array", "items": { "$ref": "#/$defs/NextAction" } }
        },
        "allOf": [
            {
                "if": { "properties": { "exit": { "const": 0 } } },
                "then": {
                    "properties": {
                        "exit_class": { "const": "ok" },
                        "error": { "type": "null" },
                        "diagnostics": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "severity": { "not": { "const": "error" } }
                                }
                            }
                        }
                    }
                }
            },
            {
                "if": { "properties": { "exit": { "not": { "const": 0 } } } },
                "then": {
                    "properties": {
                        "exit_class": { "not": { "const": "ok" } },
                        "error": { "$ref": "#/$defs/Refusal" },
                        "diagnostics": {
                            "type": "array",
                            "minItems": 1,
                            "contains": {
                                "type": "object",
                                "required": ["severity"],
                                "properties": { "severity": { "const": "error" } }
                            }
                        }
                    }
                }
            }
        ],
        "$defs": shared_defs()
    })
}

/// Validate a JSON document against the canonical `cli-envelope.v2.json` Draft 2020-12 schema.
pub fn validate_envelope(instance: &Value) -> Result<(), Vec<String>> {
    let root = envelope_schema();
    validate(&root, &root, instance)
}

/// Validate a JSON document against `#/$defs/StreamRecord` in `cli-envelope.v2.json`.
pub fn validate_stream_record(instance: &Value) -> Result<(), Vec<String>> {
    let root = envelope_schema();
    let stream_schema =
        resolve_pointer(&root, "#/$defs/StreamRecord").expect("StreamRecord definition exists");
    validate(&root, stream_schema, instance)
}

/// Validate `instance` against Draft 2020-12 `schema` (resolving `$ref` against `root`).
pub fn validate(root: &Value, schema: &Value, instance: &Value) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();
    validate_node(root, schema, instance, "$", &mut errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn resolve_pointer<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    if reference == "#" {
        return Some(root);
    }
    let path = reference.strip_prefix("#/")?;
    let mut current = root;
    for segment in path.split('/') {
        let key = segment.replace("~1", "/").replace("~0", "~");
        current = current.get(&key)?;
    }
    Some(current)
}

fn validate_node(
    root: &Value,
    schema: &Value,
    instance: &Value,
    path: &str,
    errors: &mut Vec<String>,
) {
    if let Some(allowed) = schema.as_bool() {
        if !allowed {
            errors.push(format!("{path}: disallowed by false schema"));
        }
        return;
    }
    let Some(obj) = schema.as_object() else {
        errors.push(format!("{path}: invalid schema node"));
        return;
    };

    if let Some(reference) = obj.get("$ref").and_then(Value::as_str) {
        match resolve_pointer(root, reference) {
            Some(target) => validate_node(root, target, instance, path, errors),
            None => errors.push(format!("{path}: unresolved $ref {reference}")),
        }
    }

    if let Some(type_spec) = obj.get("type") {
        let matches = match type_spec {
            Value::String(name) => matches_type(name, instance),
            Value::Array(names) => names
                .iter()
                .filter_map(Value::as_str)
                .any(|name| matches_type(name, instance)),
            _ => false,
        };
        if !matches {
            errors.push(format!("{path}: expected type {type_spec}, got {instance}"));
            return;
        }
    }

    if let Some(expected) = obj.get("const")
        && instance != expected
    {
        errors.push(format!("{path}: expected const {expected}, got {instance}"));
    }

    if let Some(allowed) = obj.get("enum").and_then(Value::as_array)
        && !allowed.contains(instance)
    {
        errors.push(format!(
            "{path}: value {instance} is not in enum {allowed:?}"
        ));
    }

    if let Some(text) = instance.as_str() {
        if let Some(min_len) = obj.get("minLength").and_then(Value::as_u64)
            && (text.chars().count() as u64) < min_len
        {
            errors.push(format!("{path}: string shorter than minLength {min_len}"));
        }
        if let Some(pattern) = obj.get("pattern").and_then(Value::as_str)
            && !matches_pattern(pattern, text)
        {
            errors.push(format!(
                "{path}: string {text:?} does not match pattern {pattern:?}"
            ));
        }
    }

    if let Some(num) = instance.as_f64() {
        if let Some(min) = obj.get("minimum").and_then(Value::as_f64)
            && num < min
        {
            errors.push(format!("{path}: number {num} < minimum {min}"));
        }
        if let Some(max) = obj.get("maximum").and_then(Value::as_f64)
            && num > max
        {
            errors.push(format!("{path}: number {num} > maximum {max}"));
        }
    }

    if let Some(items_val) = instance.as_array() {
        if let Some(min_items) = obj.get("minItems").and_then(Value::as_u64)
            && (items_val.len() as u64) < min_items
        {
            errors.push(format!(
                "{path}: array length {} < minItems {min_items}",
                items_val.len()
            ));
        }
        if let Some(item_schema) = obj.get("items") {
            for (index, item) in items_val.iter().enumerate() {
                validate_node(root, item_schema, item, &format!("{path}[{index}]"), errors);
            }
        }
        if let Some(contains_schema) = obj.get("contains") {
            let found = items_val.iter().any(|item| {
                let mut probe = Vec::new();
                validate_node(root, contains_schema, item, path, &mut probe);
                probe.is_empty()
            });
            if !found {
                errors.push(format!(
                    "{path}: array contains no item matching `contains`"
                ));
            }
        }
    }

    if let Some(map) = instance.as_object() {
        if let Some(required) = obj.get("required").and_then(Value::as_array) {
            for key in required.iter().filter_map(Value::as_str) {
                if !map.contains_key(key) {
                    errors.push(format!("{path}: missing required property `{key}`"));
                }
            }
        }
        let props = obj.get("properties").and_then(Value::as_object);
        if let Some(props) = props {
            for (key, prop_schema) in props {
                if let Some(val) = map.get(key) {
                    validate_node(root, prop_schema, val, &format!("{path}.{key}"), errors);
                }
            }
        }
        if let Some(additional) = obj.get("additionalProperties") {
            for (key, val) in map {
                if props.is_some_and(|p| p.contains_key(key)) {
                    continue;
                }
                validate_node(root, additional, val, &format!("{path}.{key}"), errors);
            }
        }
    }

    if let Some(all_of) = obj.get("allOf").and_then(Value::as_array) {
        for sub in all_of {
            validate_node(root, sub, instance, path, errors);
        }
    }

    if let Some(any_of) = obj.get("anyOf").and_then(Value::as_array) {
        let passed = any_of.iter().any(|sub| {
            let mut probe = Vec::new();
            validate_node(root, sub, instance, path, &mut probe);
            probe.is_empty()
        });
        if !passed {
            errors.push(format!("{path}: failed all `anyOf` branches"));
        }
    }

    if let Some(one_of) = obj.get("oneOf").and_then(Value::as_array) {
        let matches = one_of
            .iter()
            .filter(|sub| {
                let mut probe = Vec::new();
                validate_node(root, sub, instance, path, &mut probe);
                probe.is_empty()
            })
            .count();
        if matches != 1 {
            errors.push(format!(
                "{path}: expected exactly 1 `oneOf` match, got {matches}"
            ));
        }
    }

    if let Some(not_schema) = obj.get("not") {
        let mut probe = Vec::new();
        validate_node(root, not_schema, instance, path, &mut probe);
        if probe.is_empty() {
            errors.push(format!("{path}: matched forbidden `not` schema"));
        }
    }

    if let Some(if_schema) = obj.get("if") {
        let mut probe = Vec::new();
        validate_node(root, if_schema, instance, path, &mut probe);
        if probe.is_empty() {
            if let Some(then_schema) = obj.get("then") {
                validate_node(root, then_schema, instance, path, errors);
            }
        } else if let Some(else_schema) = obj.get("else") {
            validate_node(root, else_schema, instance, path, errors);
        }
    }
}

fn matches_type(kind: &str, value: &Value) -> bool {
    match kind {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64()
                || value.is_u64()
                || value
                    .as_f64()
                    .is_some_and(|n| n.is_finite() && n.fract() == 0.0)
        }
        _ => false,
    }
}

/// Evaluate the small regex subset used in Draft 2020-12 `pattern` constraints:
/// anchors (`^`, `$`), literals, `.`, character classes (`[a-z0-9_]`), and `*`, `+`, `?`.
fn matches_pattern(pattern: &str, text: &str) -> bool {
    let anchored_start = pattern.starts_with('^');
    let anchored_end = pattern.ends_with('$');
    let body = pattern
        .strip_prefix('^')
        .unwrap_or(pattern)
        .strip_suffix('$')
        .unwrap_or(pattern.strip_prefix('^').unwrap_or(pattern));
    let tokens = parse_pattern(body);
    let chars: Vec<char> = text.chars().collect();
    if anchored_start {
        match_here(&tokens, &chars, 0, anchored_end)
    } else {
        (0..=chars.len()).any(|start| match_here(&tokens, &chars, start, anchored_end))
    }
}

#[derive(Clone, Debug)]
enum Atom {
    Any,
    Literal(char),
    Class(Vec<(char, char)>),
}

#[derive(Clone, Copy, Debug)]
enum Quant {
    One,
    ZeroOrOne,
    ZeroOrMore,
    OneOrMore,
}

fn parse_pattern(body: &str) -> Vec<(Atom, Quant)> {
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        let atom = match chars[i] {
            '.' => {
                i += 1;
                Atom::Any
            }
            '[' => {
                i += 1;
                let mut ranges = Vec::new();
                while i < chars.len() && chars[i] != ']' {
                    let start = chars[i];
                    if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i + 2] != ']' {
                        ranges.push((start, chars[i + 2]));
                        i += 3;
                    } else {
                        ranges.push((start, start));
                        i += 1;
                    }
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                Atom::Class(ranges)
            }
            '\\' if i + 1 < chars.len() => {
                let c = chars[i + 1];
                i += 2;
                Atom::Literal(c)
            }
            c => {
                i += 1;
                Atom::Literal(c)
            }
        };
        let quant = if i < chars.len() {
            match chars[i] {
                '*' => {
                    i += 1;
                    Quant::ZeroOrMore
                }
                '+' => {
                    i += 1;
                    Quant::OneOrMore
                }
                '?' => {
                    i += 1;
                    Quant::ZeroOrOne
                }
                _ => Quant::One,
            }
        } else {
            Quant::One
        };
        out.push((atom, quant));
    }
    out
}

fn atom_matches(atom: &Atom, ch: char) -> bool {
    match atom {
        Atom::Any => ch != '\n',
        Atom::Literal(expected) => ch == *expected,
        Atom::Class(ranges) => ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi),
    }
}

fn match_here(tokens: &[(Atom, Quant)], chars: &[char], pos: usize, anchored_end: bool) -> bool {
    let Some(((atom, quant), rest)) = tokens.split_first() else {
        return !anchored_end || pos == chars.len();
    };
    match quant {
        Quant::One => {
            pos < chars.len()
                && atom_matches(atom, chars[pos])
                && match_here(rest, chars, pos + 1, anchored_end)
        }
        Quant::ZeroOrOne => {
            (pos < chars.len()
                && atom_matches(atom, chars[pos])
                && match_here(rest, chars, pos + 1, anchored_end))
                || match_here(rest, chars, pos, anchored_end)
        }
        Quant::ZeroOrMore => {
            let mut end = pos;
            while end < chars.len() && atom_matches(atom, chars[end]) {
                end += 1;
            }
            (pos..=end)
                .rev()
                .any(|next| match_here(rest, chars, next, anchored_end))
        }
        Quant::OneOrMore => {
            let mut end = pos;
            while end < chars.len() && atom_matches(atom, chars[end]) {
                end += 1;
            }
            end > pos
                && ((pos + 1)..=end)
                    .rev()
                    .any(|next| match_here(rest, chars, next, anchored_end))
        }
    }
}
