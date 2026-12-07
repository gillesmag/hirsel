use super::documents::{Encoding, Text};
use super::{QueryKind, QueryRange};
use hirsel_core_syntax::{
    Formatted, ParseMode, Span, Symbols, SyntaxFile, format_anchored, format_group_anchored,
    parse_bytes, verify_format,
};
use serde_json::{Value, json};
use std::ops::Range;

impl QueryKind {
    pub(super) fn format_range(&self) -> Option<QueryRange> {
        match self {
            Self::RangeFormat(range) => Some(*range),
            _ => None,
        }
    }
}

pub(super) fn edits(
    text: &Text,
    mode: ParseMode,
    encoding: Encoding,
    range: Option<QueryRange>,
) -> Value {
    publish(text, mode, encoding, range).unwrap_or_else(|| json!([]))
}

fn publish(
    text: &Text,
    mode: ParseMode,
    encoding: Encoding,
    range: Option<QueryRange>,
) -> Option<Value> {
    let mut symbols = Symbols::default();
    let parsed = parse_bytes(&text.bytes, mode, &mut symbols);
    let source = &parsed.syntax.source;
    let (edits, candidate) = if let Some(range) = range {
        let start = u32::try_from(text.offset(range.start, encoding)?).ok()?;
        let end = u32::try_from(text.offset(range.end, encoding)?).ok()?;
        if start > end {
            return None;
        }
        let selection = Span { start, end };
        let edits = if let Some(formatted) = format_group_anchored(&parsed, selection) {
            project(source, &formatted, None)
        } else {
            let owned = expansion(&parsed.syntax, selection)?;
            project(source, &format_anchored(&parsed)?, Some(owned))
        };
        let candidate = splice(source, &edits);
        (edits, candidate)
    } else {
        let formatted = format_anchored(&parsed)?;
        let edits = project(source, &formatted, None);
        (edits, formatted.text)
    };
    if candidate != *source
        && let Err(error) = verify_format(&parsed, &candidate, mode, &mut symbols)
    {
        eprintln!("hirsel lsp: {error}");
        return None;
    }
    values(text, encoding, edits)
}

struct Edit {
    start: usize,
    end: usize,
    text: String,
}

fn project(before: &str, formatted: &Formatted, owned: Option<Range<usize>>) -> Vec<Edit> {
    let after = &formatted.text;
    let mut edits = Vec::new();
    let (mut old_end, mut new_end) = (0, 0);
    let gaps = formatted
        .anchors
        .iter()
        .map(|anchor| {
            (
                anchor.source.start as usize,
                anchor.output.start,
                anchor.source.end as usize,
                anchor.output.end,
            )
        })
        .chain([(before.len(), after.len(), before.len(), after.len())]);
    for (old_start, new_start, next_old, next_new) in gaps {
        let old = &before[old_end..old_start];
        let new = &after[new_end..new_start];
        // At an item seam the first line break belongs to the preceding item.
        // Match it separately so edits on either side can be selected independently.
        if let Some(owned) = &owned
            && let Some(old_break) = old.find('\n').map(|at| at + 1)
            && (owned.start == old_end + old_break || owned.end == old_end + old_break)
            && let Some(new_break) = new.find('\n').map(|at| at + 1)
        {
            push_gap(&mut edits, old_end, &old[..old_break], &new[..new_break]);
            push_gap(
                &mut edits,
                old_end + old_break,
                &old[old_break..],
                &new[new_break..],
            );
        } else {
            push_gap(&mut edits, old_end, old, new);
        }
        old_end = next_old;
        new_end = next_new;
    }
    if let Some(owned) = owned {
        edits.retain(|edit| owned.start <= edit.start && edit.end <= owned.end);
    }
    edits
}

fn push_gap(edits: &mut Vec<Edit>, start: usize, old: &str, new: &str) {
    if old == new {
        return;
    }
    let boundary = |s: &str, at: usize| {
        s.is_char_boundary(at) && !(at > 0 && s.as_bytes().get(at - 1..at + 1) == Some(b"\r\n"))
    };
    let mut prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !boundary(old, prefix) || !boundary(new, prefix) {
        prefix -= 1;
    }
    let mut suffix = old[prefix..]
        .bytes()
        .rev()
        .zip(new[prefix..].bytes().rev())
        .take_while(|(a, b)| a == b)
        .count();
    while !boundary(old, old.len() - suffix) || !boundary(new, new.len() - suffix) {
        suffix -= 1;
    }
    edits.push(Edit {
        start: start + prefix,
        end: start + old.len() - suffix,
        text: new[prefix..new.len() - suffix].to_owned(),
    });
}

fn expansion(file: &SyntaxFile, selection: Span) -> Option<Range<usize>> {
    let tail = file.trailing_start..file.source.len() as u32;
    let groups = file
        .items
        .iter()
        .map(|item| item.owned.clone())
        .chain([tail]);
    let hits = |group: &Range<u32>| {
        group.start <= selection.start && selection.start < group.end
            || selection.start < group.start && group.start < selection.end
    };
    let mut groups = groups.filter(hits);
    let first = groups.next()?;
    let end = groups.last().map_or(first.end, |last| last.end);
    Some(first.start as usize..end as usize)
}

fn splice(source: &str, edits: &[Edit]) -> String {
    let mut result = String::with_capacity(source.len());
    let mut previous_end = 0;
    for edit in edits {
        result.push_str(&source[previous_end..edit.start]);
        result.push_str(&edit.text);
        previous_end = edit.end;
    }
    result.push_str(&source[previous_end..]);
    result
}

fn values(text: &Text, encoding: Encoding, edits: Vec<Edit>) -> Option<Value> {
    let mut position = text.positions(encoding);
    edits
        .into_iter()
        .map(|edit| {
            Some(json!({
                "range": {
                    "start": position(u32::try_from(edit.start).ok()?)?,
                    "end": position(u32::try_from(edit.end).ok()?)?,
                },
                "newText": edit.text,
            }))
        })
        .collect::<Option<Vec<_>>>()
        .map(Value::Array)
}
