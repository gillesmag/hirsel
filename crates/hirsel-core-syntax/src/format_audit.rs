use super::format_oracle::{differences, snapshot};
use hirsel_core_syntax::{ParseMode, Symbols, format_verified, parse_bytes};
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Clone, Copy)]
pub(crate) enum Audit {
    Original,
    Format,
    Rendered,
}

pub(crate) fn audit(mode: ParseMode, paths: &[PathBuf], action: Audit) -> io::Result<()> {
    let stride = if matches!(action, Audit::Rendered) {
        3
    } else {
        1
    };
    if !paths.len().is_multiple_of(stride) {
        return Err(io::Error::other(
            "--audit-rendered expects original, first-pass, second-pass path triples",
        ));
    }
    let mut output = io::BufWriter::new(io::stdout().lock());
    for inputs in paths.chunks_exact(stride) {
        let path = &inputs[0];
        let bytes = std::fs::read(path)?;
        let rendered = if let [_, first, second] = inputs {
            Some((std::fs::read(first)?, std::fs::read(second)?))
        } else {
            None
        };
        let (outcome, reason) = file(&bytes, mode, action, rendered.as_ref());
        output.write_all(path.as_os_str().as_encoded_bytes())?;
        output.write_all(b"\0")?;
        write!(output, "{outcome}\0{}\0", reason.replace('\0', "\\0"))?;
    }
    output.flush()
}

fn file(
    bytes: &[u8],
    mode: ParseMode,
    action: Audit,
    rendered: Option<&(Vec<u8>, Vec<u8>)>,
) -> (&'static str, String) {
    let mut symbols = Symbols::default();
    let before = parse_bytes(bytes, mode, &mut symbols);
    if let Some(reason) = before.resource_refusal {
        return ("resource-refusal", reason.to_string());
    }
    if !before.diagnostics.is_empty() {
        let reasons = before.diagnostics.iter().map(|d| {
            let (line, column) = super::position(bytes, d.primary.start as usize);
            format!("{line}:{column}: {} {}", d.rule, d.message)
        });
        return ("syntax-refusal", reasons.collect::<Vec<_>>().join("\n"));
    }
    if matches!(action, Audit::Original) {
        return ("original-only", "original bytes parse cleanly".into());
    }
    let formatted;
    let first = if let Some((first, _)) = rendered {
        first.as_slice()
    } else {
        formatted = match format_verified(&before, mode, &mut symbols) {
            Ok(Some(text)) => text,
            Ok(None) => {
                return (
                    "formatter-refusal",
                    "clean input yielded no candidate".into(),
                );
            }
            Err(error) => return ("formatter-refusal", error.to_string()),
        };
        formatted.as_bytes()
    };
    let after = parse_bytes(first, mode, &mut symbols);
    if !after.diagnostics.is_empty() || after.resource_refusal.is_some() {
        return (
            "candidate-refusal",
            format!("{:?} {:?}", after.diagnostics, after.resource_refusal),
        );
    }
    let diff = differences(&snapshot(&before.syntax), &snapshot(&after.syntax));
    if !diff.is_empty() {
        return ("oracle-mismatch", diff.join("\n"));
    }
    let repeated;
    let second = if let Some((_, second)) = rendered {
        second.as_slice()
    } else {
        repeated = match format_verified(&after, mode, &mut symbols) {
            Ok(Some(text)) => text,
            Ok(None) => return ("non-idempotent", "second pass produced no bytes".into()),
            Err(error) => return ("non-idempotent", error.to_string()),
        };
        repeated.as_bytes()
    };
    if first != second {
        (
            "non-idempotent",
            "second pass produced different bytes".into(),
        )
    } else if bytes == first {
        ("stable", String::new())
    } else {
        ("canonical-drift", String::new())
    }
}
