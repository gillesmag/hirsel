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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatAnchor {
    pub source: Span,
    pub output: std::ops::Range<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Formatted {
    pub text: String,
    pub anchors: Vec<FormatAnchor>,
}

pub fn format(parsed: &ParseOutput) -> Option<String> {
    render(parsed, false).map(|result| result.text)
}

pub fn format_anchored(parsed: &ParseOutput) -> Option<Formatted> {
    render(parsed, true)
}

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

/// `mode` must match the parse mode. `Ok(None)` means the input had diagnostics; `Err` means verification failed.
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

/// Refuses unparseable or unverified output so generators never publish unaccepted bytes.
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
