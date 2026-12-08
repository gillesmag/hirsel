//! Indexed pretty-print documents. Cached line summaries make fit probes independent
//! of the size and depth of the pending document.
use super::{FormatAnchor, Formatted};
use crate::Span;

const WIDTH: usize = 100;
const INDENT: usize = 4;
const OVERFLOW: u8 = WIDTH as u8 + 1;

#[derive(Clone, Copy, Default)]
struct LineHead {
    width: u8,
    stops: bool,
}

impl LineHead {
    fn then(self, next: Self) -> Self {
        if self.stops {
            return self;
        }
        Self {
            width: self.width.saturating_add(next.width).min(OVERFLOW),
            stops: next.stops,
        }
    }

    fn text(text: &str) -> Self {
        let (head, stops) = text.split_once('\n').map_or((text, false), |(head, _)| {
            (head.strip_suffix('\r').unwrap_or(head), true)
        });
        Self {
            width: head.chars().take(OVERFLOW as usize).count() as u8,
            stops,
        }
    }

    fn fits(self, column: usize) -> bool {
        column + self.width as usize <= WIDTH
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Doc(usize);

#[derive(Clone, Copy)]
pub(super) struct Hug {
    pub body: Doc,
    pub opening: Doc,
    pub closing: Doc,
}

enum Layout {
    Empty,
    Source(Span),
    Generated(&'static str),
    Concat(std::ops::Range<usize>),
    Nest(Doc),
    Line {
        flat: &'static str,
        lines: u8,
        force: bool,
    },
    BreakOnly(Doc),
    Suffix(Span),
    Group {
        body: Doc,
        hug: Option<Hug>,
        prefer_later_break: bool,
    },
}

struct Entry {
    layout: Layout,
    flat: LineHead,
    broken: LineHead,
    first_break: LineHead,
}

pub(super) struct Arena<'a> {
    source: &'a str,
    entries: Vec<Entry>,
    children: Vec<Doc>,
}

impl<'a> Arena<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            entries: vec![Entry {
                layout: Layout::Empty,
                flat: LineHead::default(),
                broken: LineHead::default(),
                first_break: LineHead::default(),
            }],
            children: Vec::new(),
        }
    }

    fn push(&mut self, layout: Layout, flat: LineHead, broken: LineHead) -> Doc {
        let id = Doc(self.entries.len());
        self.entries.push(Entry {
            layout,
            flat,
            broken,
            first_break: broken,
        });
        id
    }

    fn raw(&self, span: Span) -> &'a str {
        &self.source[span.start as usize..span.end as usize]
    }

    pub fn source(&mut self, span: Span) -> Doc {
        let head = LineHead::text(self.raw(span));
        self.push(Layout::Source(span), head, head)
    }

    pub fn generated(&mut self, text: &'static str) -> Doc {
        if text.is_empty() {
            return Doc::default();
        }
        let head = LineHead::text(text);
        self.push(Layout::Generated(text), head, head)
    }

    pub fn concat(&mut self, docs: impl IntoIterator<Item = Doc>) -> Doc {
        let start = self.children.len();
        self.children
            .extend(docs.into_iter().filter(|doc| *doc != Doc::default()));
        match self.children.len() - start {
            0 => return Doc::default(),
            1 => return self.children.pop().unwrap(),
            _ => {}
        }
        let mut flat = LineHead::default();
        let mut broken = LineHead::default();
        let mut first_break = LineHead::default();
        for doc in &self.children[start..] {
            let entry = &self.entries[doc.0];
            flat = flat.then(entry.flat);
            broken = broken.then(entry.broken);
            first_break = first_break.then(entry.first_break);
        }
        let doc = self.push(Layout::Concat(start..self.children.len()), flat, broken);
        self.entries[doc.0].first_break = first_break;
        doc
    }

    pub fn nest(&mut self, doc: Doc) -> Doc {
        let entry = &self.entries[doc.0];
        let first_break = entry.first_break;
        let nest = self.push(Layout::Nest(doc), entry.flat, entry.broken);
        self.entries[nest.0].first_break = first_break;
        nest
    }

    pub fn soft(&mut self, flat: &'static str) -> Doc {
        let line = LineHead {
            width: 0,
            stops: true,
        };
        self.push(
            Layout::Line {
                flat,
                lines: 1,
                force: false,
            },
            LineHead::text(flat),
            line,
        )
    }

    pub fn hard(&mut self, lines: u8) -> Doc {
        let line = LineHead {
            width: 0,
            stops: true,
        };
        self.push(
            Layout::Line {
                flat: "",
                lines,
                force: true,
            },
            line,
            line,
        )
    }

    pub fn break_only(&mut self, doc: Doc) -> Doc {
        self.push(
            Layout::BreakOnly(doc),
            LineHead::default(),
            self.entries[doc.0].broken,
        )
    }

    pub fn suffix(&mut self, span: Span) -> Doc {
        let head = LineHead::text(" ").then(LineHead::text(self.raw(span)));
        self.push(Layout::Suffix(span), head, head)
    }

    pub fn group(&mut self, body: Doc, hug: Option<Hug>) -> Doc {
        self.choice(body, hug, false)
    }

    /// Keep a fitting prefix if a later group can legally split the suffix.
    /// Function generics use this to give parameters the first chance to wrap.
    pub fn group_before_break(&mut self, body: Doc) -> Doc {
        self.choice(body, None, true)
    }

    fn choice(&mut self, body: Doc, hug: Option<Hug>, prefer_later_break: bool) -> Doc {
        let entry = &self.entries[body.0];
        let flat = entry.flat;
        let first_break = entry.first_break;
        let doc = self.push(
            Layout::Group {
                body,
                hug,
                prefer_later_break,
            },
            flat,
            flat,
        );
        self.entries[doc.0].first_break = first_break;
        doc
    }

    pub fn render(&self, root: Doc, anchors: bool) -> Formatted {
        // Each choice costs one flat check and at most one hug check. Lowering
        // places a choice at most once in any selected layout. The limit also
        // gives a deterministic vertical fallback if a document shares choices.
        self.render_with_budget(root, anchors, self.entries.len().saturating_mul(2))
            .0
    }

    fn render_with_budget(&self, root: Doc, anchors: bool, budget: usize) -> (Formatted, Work) {
        self.render_pending([(root, 0)], anchors, budget, true)
    }

    #[cfg(feature = "formatter")]
    pub(super) fn render_range(&mut self, root: Doc, span: Span) -> Formatted {
        let start = span.start as usize;
        let line = self.source[..start].rsplit('\n').next().unwrap();
        let indent = line
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        let before = self.source(Span {
            start: 0,
            end: span.start,
        });
        let after = self.source(Span {
            start: span.end,
            end: self.source.len() as u32,
        });
        self.render_pending(
            [(after, 0), (root, indent), (before, 0)],
            true,
            self.entries.len().saturating_mul(2),
            false,
        )
        .0
    }

    fn render_pending(
        &self,
        tasks: impl IntoIterator<Item = (Doc, usize)>,
        anchors: bool,
        budget: usize,
        final_newline: bool,
    ) -> (Formatted, Work) {
        let mut renderer = Renderer {
            arena: self,
            stack: Vec::new(),
            output: Formatted {
                text: String::with_capacity(self.source.len()),
                anchors: Vec::new(),
            },
            anchors,
            column: 0,
            lines: 0,
            space: false,
            suffix: None,
            budget,
            work: Work::default(),
        };
        for (doc, indent) in tasks {
            renderer.push(doc, indent, false);
        }
        renderer.run();
        if final_newline && !renderer.output.text.is_empty() {
            renderer.output.text.push('\n');
        }
        (renderer.output, renderer.work)
    }
}

#[derive(Default)]
struct Work {
    #[cfg(test)]
    visits: usize,
    #[cfg(test)]
    probes: usize,
}

#[derive(Clone, Copy)]
struct Task {
    doc: Doc,
    indent: usize,
    flat: bool,
    head: LineHead,
    first_break: LineHead,
}

struct Renderer<'a> {
    arena: &'a Arena<'a>,
    stack: Vec<Task>,
    output: Formatted,
    anchors: bool,
    column: usize,
    lines: u8,
    space: bool,
    suffix: Option<Span>,
    budget: usize,
    work: Work,
}

impl Renderer<'_> {
    fn push(&mut self, doc: Doc, indent: usize, flat: bool) {
        let entry = &self.arena.entries[doc.0];
        let (head, first_break) = if flat {
            (entry.flat, entry.flat)
        } else {
            (entry.broken, entry.first_break)
        };
        let head = head.then(self.suffix_head(false));
        let first_break = first_break.then(self.suffix_head(true));
        self.stack.push(Task {
            doc,
            indent,
            flat,
            head,
            first_break,
        });
    }

    fn suffix_head(&self, first_break: bool) -> LineHead {
        self.stack.last().map_or_else(LineHead::default, |task| {
            if first_break {
                task.first_break
            } else {
                task.head
            }
        })
    }

    fn probe(&mut self) -> bool {
        let Some(remaining) = self.budget.checked_sub(1) else {
            return false;
        };
        self.budget = remaining;
        #[cfg(test)]
        {
            self.work.probes += 1;
        }
        true
    }

    fn run(&mut self) {
        while let Some(Task {
            doc, indent, flat, ..
        }) = self.stack.pop()
        {
            #[cfg(test)]
            {
                self.work.visits += 1;
            }
            let entry = &self.arena.entries[doc.0];
            match &entry.layout {
                Layout::Empty => {}
                Layout::Source(span) => self.write(indent, self.arena.raw(*span), Some(*span)),
                Layout::Generated(" ") => self.space = true,
                Layout::Generated(text) => self.write(indent, text, None),
                Layout::Concat(range) => {
                    for &child in self.arena.children[range.clone()].iter().rev() {
                        self.push(child, indent, flat);
                    }
                }
                Layout::Nest(body) => self.push(*body, indent + INDENT, flat),
                Layout::Line {
                    flat: text,
                    lines,
                    force,
                } => {
                    if flat && !force {
                        self.space |= !text.is_empty();
                    } else {
                        self.break_line(*lines);
                    }
                }
                Layout::BreakOnly(body) => {
                    if !flat {
                        self.push(*body, indent, flat);
                    }
                }
                Layout::Suffix(span) => {
                    debug_assert!(self.suffix.is_none());
                    self.suffix = Some(*span);
                }
                Layout::Group {
                    body,
                    hug,
                    prefer_later_break,
                } => {
                    if flat {
                        self.push(*body, indent, true);
                        continue;
                    }
                    let column = if self.lines != 0 || self.output.text.is_empty() {
                        indent
                    } else {
                        self.column + usize::from(self.space)
                    };
                    let suffix = self.suffix_head(*prefer_later_break);
                    let head = self.arena.entries[body.0].flat;
                    if !head.stops && self.probe() && head.then(suffix).fits(column) {
                        self.push(*body, indent, true);
                    } else if let Some(hug) = hug
                        && self.probe()
                        && !self.arena.entries[hug.opening.0].flat.stops
                        && self.arena.entries[hug.opening.0].flat.fits(column)
                        && self.arena.entries[hug.closing.0]
                            .flat
                            .then(suffix)
                            .fits(indent)
                    {
                        self.push(hug.body, indent, false);
                    } else {
                        self.push(*body, indent, false);
                    }
                }
            }
        }
        self.break_line(1);
    }

    fn break_line(&mut self, lines: u8) {
        if let Some(span) = self.suffix.take() {
            self.space = true;
            self.write(0, self.arena.raw(span), Some(span));
        }
        self.lines = self.lines.max(lines);
        self.space = false;
    }

    fn write(&mut self, indent: usize, text: &str, source: Option<Span>) {
        if self.lines != 0 || self.output.text.is_empty() {
            if !self.output.text.is_empty() {
                self.output
                    .text
                    .extend(std::iter::repeat_n('\n', self.lines as usize));
            }
            self.output.text.extend(std::iter::repeat_n(' ', indent));
            self.column = indent;
        } else if self.space {
            self.output.text.push(' ');
            self.column += 1;
        }
        self.lines = 0;
        self.space = false;
        let start = self.output.text.len();
        self.output.text.push_str(text);
        if self.anchors
            && let Some(source) = source
        {
            self.output.anchors.push(FormatAnchor {
                source,
                output: start..self.output.text.len(),
            });
        }
        self.column = match text.rsplit_once('\n') {
            Some((_, tail)) => LineHead::text(tail).width as usize,
            None => (self.column + LineHead::text(text).width as usize).min(OVERFLOW as usize),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_includes_pending_closers_and_line_suffix() {
        let source = "a".repeat(98);
        let mut arena = Arena::new(&source);
        let text = arena.source(Span { start: 0, end: 98 });
        let soft = arena.soft("");
        let open = arena.generated("(");
        let close = arena.generated(")");
        let body = arena.concat([open, soft, text, close]);
        let group = arena.group(body, None);
        let extra = arena.generated(";");
        assert_eq!(arena.render(group, false).text, format!("({source})\n"));
        let root = arena.concat([group, extra]);
        assert_eq!(arena.render(root, false).text, format!("(\n{source});\n"));

        let mut arena = Arena::new("// a");
        let head = arena.generated("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        let soft = arena.soft(" ");
        let body = arena.concat([head, soft, head]);
        let group = arena.group(body, None);
        let suffix = arena.suffix(Span { start: 0, end: 4 });
        let root = arena.concat([group, suffix]);
        assert!(arena.render(root, false).text.ends_with("a // a\n"));
    }

    #[test]
    fn fit_budget_falls_back_to_vertical_and_visits_are_linear() {
        let mut arena = Arena::new("");
        let token = arena.generated("x");
        let soft = arena.soft(" ");
        let body = arena.concat([token, soft, token]);
        let group = arena.group(body, None);
        let (output, work) = arena.render_with_budget(group, false, 0);
        assert_eq!(output.text, "x\nx\n");
        assert_eq!(work.probes, 0);

        let line = arena.hard(1);
        let root = arena.concat((0..16_000).flat_map(|_| [group, line]));
        let (output, work) = arena.render_with_budget(root, false, 32_000);
        assert_eq!(output.text.len(), 16_000 * 4);
        assert_eq!(work.probes, 16_000);
        assert_eq!(work.visits, 1 + 16_000 * 6);
    }
}
