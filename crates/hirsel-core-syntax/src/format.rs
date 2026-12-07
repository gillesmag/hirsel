//! Source-backed Wadler–Lindig layout of an owned syntax document.
mod doc;
mod lists;
mod lower;
mod trivia;
mod verify;

use crate::*;
use std::io;
#[cfg(test)]
pub(crate) use verify::same_ast;
pub use verify::verify_format;

/// A verbatim span in both the original and the formatted UTF-8 bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatAnchor {
    pub source: Span,
    pub output: std::ops::Range<usize>,
}

/// Formatted text and its ordered, non-overlapping verbatim source anchors.
/// Generated whitespace and punctuation occupy the gaps between anchors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Formatted {
    pub text: String,
    pub anchors: Vec<FormatAnchor>,
}

/// Canonical layout of a complete owned parse. Invalid or incomplete input
/// has no formatted result. Use `format_verified` when publishing changes.
pub fn format(parsed: &ParseOutput) -> Option<String> {
    render(parsed, false).map(|result| result.text)
}

/// Canonical layout with byte anchors for unchanged source fragments.
/// Invalid or incomplete input has no formatted result.
pub fn format_anchored(parsed: &ParseOutput) -> Option<Formatted> {
    render(parsed, true)
}

/// Lay out the smallest nested delimited group containing the selection. The
/// original line prefix and suffix determine fit, and bytes outside the group
/// are returned verbatim. Returns `None` if there is no such healthy group.
#[cfg(feature = "formatter")]
pub fn format_group_anchored(parsed: &ParseOutput, selection: Span) -> Option<Formatted> {
    if !parsed.diagnostics.is_empty()
        || parsed.resource_refusal.is_some()
        || selection.start > selection.end
    {
        return None;
    }
    lower::group(&parsed.syntax, selection)
}

fn render(parsed: &ParseOutput, anchors: bool) -> Option<Formatted> {
    if !parsed.diagnostics.is_empty() || parsed.resource_refusal.is_some() {
        return None;
    }
    let (arena, root) = lower::document(&parsed.syntax);
    Some(arena.render(root, anchors))
}

/// Format a complete parse and prove that the result preserves its syntax.
/// `mode` must be the mode used to parse the input. `None` means the input
/// already carried a diagnostic or resource refusal. An error means the
/// formatter produced a result it could not prove equivalent.
pub fn format_verified(
    parsed: &ParseOutput,
    mode: ParseMode,
    symbols: &mut Symbols,
) -> io::Result<Option<String>> {
    let Some(output) = format(parsed) else {
        return Ok(None);
    };
    if output != parsed.syntax.source {
        verify_format(parsed, &output, mode, symbols)?;
    }
    Ok(Some(output))
}

/// Canonical bytes of a generated source, proven before publication.
///
/// `name` identifies the file in a refusal. Generated text that does not parse,
/// or whose canonical layout cannot be proven equivalent, is an error: a
/// generator never publishes bytes its own printer has not accepted.
pub fn format_generated(name: &str, source: &str, mode: ParseMode) -> io::Result<String> {
    let mut symbols = Symbols::default();
    let parsed = parse(source, mode, &mut symbols);
    match format_verified(&parsed, mode, &mut symbols) {
        Ok(Some(text)) => Ok(text),
        Ok(None) => {
            let reason = match (&parsed.resource_refusal, parsed.diagnostics.first()) {
                (Some(refusal), _) => refusal.to_string(),
                (None, Some(diagnostic)) => diagnostic.message.clone(),
                (None, None) => "the printer refused it".to_owned(),
            };
            Err(io::Error::other(format!(
                "cannot publish generated `{name}`: {reason}"
            )))
        }
        Err(error) => Err(io::Error::other(format!(
            "cannot publish generated `{name}`: {error}"
        ))),
    }
}
