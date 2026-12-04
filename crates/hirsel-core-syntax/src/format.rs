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
pub(crate) use verify::verify_format;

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
