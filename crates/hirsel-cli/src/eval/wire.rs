//! Wire request/reply types, receipt accounting, and CLI/LSP rendering for `hirsel eval`.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) const DEFAULT_STEPS: u64 = 50_000_000;
pub(crate) const DEFAULT_BYTES: u64 = 64 << 20;
pub(crate) const DEFAULT_ROWS: u64 = 100_000;
pub(crate) const DEFAULT_READ_BYTES: u64 = 64 << 20;
pub(crate) const DEFAULT_ACTIVATIONS: usize = 64;

/// Serialized eval request shared by CLI, `dev_control`, `--dev-build-worker`, and LSP.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalWireRequest {
    pub(crate) source: String,
    pub(crate) is_module: bool,
    pub(crate) in_package: Option<String>,
    pub(crate) dev_dir: Option<String>,
    pub(crate) at_selector: Option<String>,
    pub(crate) step_limit: u64,
    pub(crate) byte_limit: u64,
    pub(crate) row_limit: u64,
    pub(crate) read_limit: u64,
    pub(crate) trace: bool,
    #[serde(default)]
    pub(crate) what_if: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) replay: Option<super::replay::EvalReplaySpec>,
    pub(crate) libraries: Option<String>,
}

impl Default for EvalWireRequest {
    fn default() -> Self {
        Self {
            source: String::new(),
            is_module: false,
            in_package: None,
            dev_dir: None,
            at_selector: None,
            step_limit: DEFAULT_STEPS,
            byte_limit: DEFAULT_BYTES,
            row_limit: DEFAULT_ROWS,
            read_limit: DEFAULT_READ_BYTES,
            trace: false,
            what_if: false,
            replay: None,
            libraries: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalDiagnostic {
    pub(crate) rule: String,
    pub(crate) message: String,
    pub(crate) file: Option<String>,
    pub(crate) line: Option<usize>,
    pub(crate) column: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OverlayDiffEntry {
    pub(crate) collection: String,
    pub(crate) kind: String,
    pub(crate) key_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) before_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) after_hex: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalReceipt {
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cap: Option<String>,
    pub(crate) steps: u64,
    pub(crate) peak_bytes: u64,
    pub(crate) rows_read: u64,
    pub(crate) bytes_read: u64,
    pub(crate) exchanges: u64,
    pub(crate) check_ms: f64,
    pub(crate) eval_ms: f64,
    pub(crate) warm: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct EvalWireReply {
    pub(crate) exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) json: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) diagnostics: Vec<EvalDiagnostic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) causes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) trace: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) diff: Vec<OverlayDiffEntry>,
    pub(crate) receipt: EvalReceipt,
}

impl EvalWireReply {
    pub(crate) fn error_reply(exit_code: i32, message: impl Into<String>, rule: &str) -> Self {
        Self {
            exit_code,
            value: None,
            json: None,
            diagnostics: vec![EvalDiagnostic {
                rule: rule.into(),
                message: message.into(),
                file: None,
                line: None,
                column: None,
            }],
            causes: Vec::new(),
            trace: Vec::new(),
            diff: Vec::new(),
            receipt: EvalReceipt {
                status: "diagnostics".into(),
                cap: None,
                steps: 0,
                peak_bytes: 0,
                rows_read: 0,
                bytes_read: 0,
                exchanges: 0,
                check_ms: 0.0,
                eval_ms: 0.0,
                warm: false,
                notes: Vec::new(),
            },
        }
    }
}

pub(crate) fn render_cli_reply(reply: &EvalWireReply, json_output: bool) {
    if json_output {
        println!(
            "{}",
            serde_json::to_string(reply).expect("eval reply serializes")
        );
        return;
    }
    if !reply.diagnostics.is_empty() {
        for diag in &reply.diagnostics {
            let loc = match (&diag.file, diag.line, diag.column) {
                (Some(f), Some(l), Some(c)) => format!("{f}:{l}:{c}: "),
                (Some(f), Some(l), None) => format!("{f}:{l}: "),
                (Some(f), None, None) => format!("{f}: "),
                _ => String::new(),
            };
            if diag.rule.is_empty() {
                eprintln!("error: {loc}{}", diag.message);
            } else {
                eprintln!("error[{}]: {loc}{}", diag.rule, diag.message);
            }
        }
        return;
    }
    if let Some(val) = &reply.value {
        println!("{val}");
    }
    for entry in &reply.diff {
        match entry.kind.as_str() {
            "added" => println!(
                "+ {} {} {}",
                entry.collection,
                entry.key_hex,
                entry.after_hex.as_deref().unwrap_or("")
            ),
            "changed" => println!(
                "~ {} {} {} -> {}",
                entry.collection,
                entry.key_hex,
                entry.before_hex.as_deref().unwrap_or(""),
                entry.after_hex.as_deref().unwrap_or("")
            ),
            "removed" => println!(
                "- {} {} {}",
                entry.collection,
                entry.key_hex,
                entry.before_hex.as_deref().unwrap_or("")
            ),
            _ => {}
        }
    }
    for line in &reply.trace {
        eprintln!("trace: {line}");
    }
    if !reply.causes.is_empty() {
        eprintln!("failed: {}", reply.causes.join(" -> "));
    }
    if let Some(cap) = &reply.receipt.cap {
        eprintln!(
            "capped {cap} ({} steps, {} rows, {} bytes)",
            reply.receipt.steps, reply.receipt.rows_read, reply.receipt.bytes_read
        );
    }
}

/// JSON helper for LSP `hirsel/eval` responses.
pub(crate) fn reply_to_lsp_json(reply: &EvalWireReply) -> Value {
    json!({
        "status": reply.receipt.status,
        "exitCode": reply.exit_code,
        "value": reply.value,
        "json": reply.json,
        "diagnostics": reply.diagnostics,
        "causes": reply.causes,
        "trace": reply.trace,
        "diff": reply.diff,
        "receipt": reply.receipt,
    })
}
