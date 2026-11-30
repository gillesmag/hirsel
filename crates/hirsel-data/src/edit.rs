use super::*;
use read::Index;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathPart {
    Field(String),
    Index(usize),
    Key(String),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub span: Span,
    pub replacement: String,
}
impl Edit {
    pub fn apply(&self, source: &str) -> String {
        let mut out = source.to_owned();
        out.replace_range(
            self.span.start as usize..self.span.end as usize,
            &self.replacement,
        );
        out
    }
}
fn members<'a>(index: &Index, value: &'a Value) -> &'a Value {
    if index.tagged {
        &value["fields"]
    } else {
        value
    }
}
fn lookup<'a, 's>(
    mut index: &'a Index<'s>,
    mut value: &'a Value,
    path: &[PathPart],
) -> Option<(&'a Index<'s>, &'a Value)> {
    for part in path {
        value = members(index, value);
        let pos = match part {
            PathPart::Field(key) => index
                .children
                .iter()
                .position(|child| child.field == Some(key))?,
            PathPart::Index(i) => *i,
            PathPart::Key(_) if !index.map => return None,
            PathPart::Key(key) => value
                .as_array()?
                .iter()
                .position(|pair| pair.get(0).and_then(Value::as_str) == Some(key))?,
        };
        value = match part {
            PathPart::Field(key) => value.get(key)?,
            _ if index.map => value.get(pos)?.get(1)?,
            _ => value.get(pos)?,
        };
        index = index.children.get(pos)?;
    }
    Some((index, value))
}
impl Document<'_> {
    pub fn at(&self, path: &[PathPart]) -> Option<&Value> {
        lookup(&self.index, &self.value, path).map(|(_, v)| v)
    }
    pub fn origin(&self, path: &[PathPart]) -> Option<Origin> {
        Some(lookup(&self.index, &self.value, path)?.0.origin)
    }
    pub fn key_origin(&self, path: &[PathPart]) -> Option<Origin> {
        lookup(&self.index, &self.value, path)?.0.key
    }
    pub fn literal_span(&self, path: &[PathPart]) -> Option<Span> {
        let index = lookup(&self.index, &self.value, path)?.0;
        index.written().then_some(index.origin.span)
    }
    pub fn literal(&self, path: &[PathPart]) -> Option<&str> {
        let span = self.literal_span(path)?;
        self.syntax
            .source
            .get(span.start as usize..span.end as usize)
    }

    /// Remove one pair and its separator. Refuse when comments between the
    /// adjacent pairs make ownership ambiguous.
    pub fn remove_key(
        &self,
        path: &[PathPart],
        key: &str,
        limits: Limits,
    ) -> Result<Option<Edit>, Report> {
        let (index, values) = lookup(&self.index, &self.value, path)
            .filter(|(i, _)| i.map)
            .ok_or_else(|| error(ErrorKind::Invalid("expected map"), Span::default()))?;
        let Some(pos) = values
            .as_array()
            .unwrap()
            .iter()
            .position(|pair| pair[0].as_str() == Some(key))
        else {
            return Ok(None);
        };
        let span = index.origin.span;
        let item = self.syntax.item(0);
        let array = item
            .range
            .nodes
            .clone()
            .map(|i| Site(item, NodeId(i)))
            .find(|n| n.span() == span && n.kind() == NodeKind::Array)
            .ok_or_else(|| error(ErrorKind::Invalid("expected map literal"), span))?;
        let pairs: Vec<_> = array.kids().map(|n| n.span()).collect();
        let current = pairs[pos];
        let left = pos.checked_sub(1).map_or(span.start + 1, |i| pairs[i].end);
        let right = pairs.get(pos + 1).map_or(span.end - 1, |s| s.start);
        if self.has_comment(left, right) {
            return Err(array.error("ambiguous comment attachment").into());
        }
        let source = &self.syntax.source;
        let comma = source[current.end as usize..right as usize].find(',');
        let removed = match comma {
            Some(i) => Span {
                start: current.start,
                end: current.end + i as u32 + 1,
            },
            None if pos > 0 => Span {
                start: left,
                end: current.end,
            },
            None => current,
        };
        let edit = Edit {
            span: removed,
            replacement: String::new(),
        };
        let candidate = decode(edit.apply(source).as_bytes(), &[self.schema], limits)?;
        let mut expected = values.clone();
        expected.as_array_mut().unwrap().remove(pos);
        if candidate.at(path) != Some(&expected) {
            return Err(array.error("removal changed siblings").into());
        }
        Ok(Some(edit))
    }

    /// Parse the splice and check that only the selected value changed. Return
    /// no edit when the written value already has the requested meaning.
    pub fn replace(
        &self,
        path: &[PathPart],
        literal: &str,
        limits: Limits,
    ) -> Result<Option<Edit>, Report> {
        let (index, old) = lookup(&self.index, &self.value, path)
            .ok_or_else(|| error(ErrorKind::Invalid("unknown edit path"), Span::default()))?;
        let span = index.origin.span;
        if !index.written() {
            return Err(error(ErrorKind::Invalid("expected written literal"), span).into());
        }
        let edit = Edit {
            span,
            replacement: literal.into(),
        };
        let candidate = decode(
            edit.apply(&self.syntax.source).as_bytes(),
            &[self.schema],
            limits,
        )?;
        let (changed, new) = lookup(&candidate.index, &candidate.value, path)
            .ok_or_else(|| error(ErrorKind::Invalid("edit changed path"), span))?;
        let supplied = Span {
            start: span.start,
            end: span.start
                + u32::try_from(literal.len())
                    .map_err(|_| error(ErrorKind::Limit("input bytes"), span))?,
        };
        if changed.origin.span != supplied {
            return Err(error(
                ErrorKind::Invalid("expected one complete replacement literal"),
                span,
            )
            .into());
        }
        if old == new {
            return Ok(None);
        }
        if self
            .syntax
            .tree
            .tokens
            .iter()
            .any(|t| t.kind.is_trivia() && t.span.start >= span.start && t.span.end <= span.end)
        {
            return Err(error(
                ErrorKind::Invalid("replacement would remove comments"),
                span,
            )
            .into());
        }
        Ok(Some(edit))
    }

    /// Add an absent optional/default field or a map entry. Sorted maps stay
    /// sorted. In other collections append after the final written sibling.
    pub fn insert(
        &self,
        path: &[PathPart],
        part: PathPart,
        literal: &str,
        limits: Limits,
    ) -> Result<Option<Edit>, Report> {
        let (index, value) = lookup(&self.index, &self.value, path)
            .ok_or_else(|| error(ErrorKind::Invalid("unknown edit path"), Span::default()))?;
        let span = index.origin.span;
        if lookup(index, value, std::slice::from_ref(&part))
            .is_some_and(|(child, _)| child.written())
        {
            let mut target = path.to_vec();
            target.push(part);
            return self.replace(&target, literal, limits);
        }
        let item = self.syntax.item(0);
        let node = item
            .range
            .nodes
            .clone()
            .map(|i| Site(item, NodeId(i)))
            .find(|s| s.span() == span && matches!(s.kind(), NodeKind::Array | NodeKind::Call))
            .ok_or_else(|| error(ErrorKind::Invalid("expected editable collection"), span))?;
        let mut entries = node.kids();
        if node.kind() == NodeKind::Call {
            entries.next();
        }
        let siblings: Vec<_> = entries.collect();
        let (entry, position) = match &part {
            PathPart::Key(key) if index.map => {
                let keys: Vec<_> = value
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|pair| pair[0].as_str().unwrap())
                    .collect();
                let pos = if keys.is_sorted() {
                    keys.partition_point(|k| *k < key.as_str())
                } else {
                    keys.len()
                };
                let quoted = quote(key);
                (format!("({quoted}, {literal})"), pos)
            }
            PathPart::Field(name)
                if index.record && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
            {
                (format!("{name}: {literal}"), siblings.len())
            }
            _ => return Err(node.error("invalid insertion path").into()),
        };
        let source = &self.syntax.source;
        let close = span.end - 1;
        let (at, replacement) = if let Some(next) = siblings.get(position) {
            let at = next.span().start;
            let prev = position
                .checked_sub(1)
                .map_or(span.start, |i| siblings[i].span().end);
            // Whole-line comments immediately preceding a pair stay with it.
            // An inline comment may belong to the previous pair.
            let at = if let Some(comment) = self
                .syntax
                .tree
                .tokens
                .iter()
                .find(|t| t.kind.is_trivia() && t.span.start >= prev && t.span.end <= at)
            {
                let line = source[..comment.span.start as usize]
                    .rsplit('\n')
                    .next()
                    .unwrap();
                if !line.trim().is_empty() {
                    return Err(node.error("ambiguous comment attachment").into());
                }
                comment.span.start
            } else {
                at
            };
            let indent = source[..at as usize]
                .rsplit_once('\n')
                .map(|(_, s)| s)
                .filter(|s| s.trim().is_empty());
            (
                at,
                match indent {
                    Some(indent) => format!("{entry},\n{indent}"),
                    None => format!("{entry}, "),
                },
            )
        } else {
            let last = siblings.last().map(|n| n.span().end);
            let prev = last.unwrap_or(span.start);
            if self.has_comment(prev, close) {
                return Err(node.error("ambiguous comment attachment").into());
            }
            let at = last.unwrap_or(close);
            let multiline = source[prev as usize..close as usize].contains('\n');
            let indent = siblings
                .last()
                .and_then(|n| source[..n.span().start as usize].rsplit_once('\n'))
                .map(|(_, s)| s)
                .filter(|s| s.trim().is_empty())
                .unwrap_or("");
            let separator = if last.is_none() {
                String::new()
            } else if multiline {
                format!(",\n{indent}")
            } else {
                ", ".into()
            };
            // The existing trailing comma follows the inserted entry, unchanged.
            (at, format!("{separator}{entry}"))
        };
        let edit = Edit {
            span: Span { start: at, end: at },
            replacement,
        };
        let candidate = decode(edit.apply(source).as_bytes(), &[self.schema], limits)?;
        let (parent, after) = lookup(&candidate.index, &candidate.value, path)
            .ok_or_else(|| node.error("invalid insertion"))?;
        if index.map {
            let mut keys: Vec<_> = value
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| &pair[0])
                .cloned()
                .collect();
            let PathPart::Key(key) = &part else {
                unreachable!()
            };
            keys.insert(position, Value::String(key.clone()));
            if !after
                .as_array()
                .unwrap()
                .iter()
                .map(|pair| &pair[0])
                .eq(&keys)
            {
                return Err(node.error("insertion changed siblings").into());
            }
        }
        let (inserted, _) = lookup(parent, after, std::slice::from_ref(&part))
            .ok_or_else(|| node.error("invalid insertion"))?;
        let inner = inserted.origin.span;
        if &candidate.syntax.source[inner.start as usize..inner.end as usize] != literal {
            return Err(node.error("expected one complete inserted literal").into());
        }
        if let PathPart::Field(name) = part {
            let (_, before) = lookup(&self.index, &self.value, path).unwrap();
            let (_, after) = lookup(&candidate.index, &candidate.value, path).unwrap();
            let mut expected = members(index, before).clone();
            expected[&name] = members(parent, after)[&name].clone();
            if expected != *members(parent, after) {
                return Err(node.error("insertion changed siblings").into());
            }
            if before == after && members(index, before).get(&name).is_some() {
                return Ok(None);
            }
        }
        Ok(Some(edit))
    }
    fn has_comment(&self, start: u32, end: u32) -> bool {
        self.syntax
            .tree
            .tokens
            .iter()
            .any(|t| t.kind.is_trivia() && t.span.start >= start && t.span.end <= end)
    }
}
pub fn quote(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch)
            }
            c if c.is_control()
                || matches!(c,'\u{61c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') =>
            {
                write!(out, "\\u{{{:x}}}", c as u32).unwrap()
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
