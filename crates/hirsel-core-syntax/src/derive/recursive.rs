//! Frame-based decoders for recursive codec declarations.
use super::*;

/// A recursive group whose decode the frame loop writes: its members reach each other
/// only through a field or payload that is a member itself, a List, Option, List of
/// Option or Map value of one, or one side of a Result whose other side holds no member, at the member's own
/// parameters. Every member declares the same parameters, so each member's decode,
/// generic over them, can build every member. Anything else (a member inside a tuple, on
/// both sides of a Result, a map key or another generic type, a List of Lists, or reached
/// at other arguments: the polymorphic recursion the checker refuses) leaves the group
/// underived.
pub(super) struct Group<'a> {
    /// Each member and its type text, `D` or `D[P1, ..]`.
    members: Vec<(&'a Decl<'a>, String)>,
    /// Per member, per variant (a record is one), the live steps a decode reads.
    shapes: Vec<Vec<Shape<'a>>>,
}
struct Shape<'a> {
    /// The constructor: the record's name or the variant's.
    name: &'a str,
    removed: bool,
    steps: Vec<Step<'a>>,
}
struct Step<'a> {
    source: &'a str,
    /// The record field's name or the payload's label.
    label: Option<&'a str>,
    /// The type as written.
    text: &'a str,
    ty: &'a Ty<'a>,
    /// The member it decodes, and how.
    edge: Option<(Edge<'a>, usize)>,
}
#[derive(Clone, Copy)]
enum Edge<'a> {
    Direct,
    Option,
    List,
    ListOption,
    /// A map's value, keyed by this type.
    Map(&'a str),
    /// A Result's Ok, beside this Error type.
    Ok(&'a str),
    /// A Result's Error, beside this Ok type.
    Error(&'a str),
}
impl<'a> Group<'a> {
    pub(super) fn new(members: Vec<&'a Decl<'a>>) -> Option<Self> {
        if members.iter().any(|m| m.via.is_some())
            || members.iter().any(|m| m.generics != members[0].generics)
        {
            return None;
        }
        let members: Vec<_> = members
            .into_iter()
            .map(|m| {
                let ty = if m.generics.is_empty() {
                    m.name.to_owned()
                } else {
                    let params: Vec<_> = m.generics.iter().map(|(n, _)| *n).collect();
                    format!("{}[{}]", m.name, params.join(", "))
                };
                (m, ty)
            })
            .collect();
        let bare = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let named = |t: &str| {
            t.split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .any(|w| members.iter().any(|(m, _)| m.name == w))
        };
        // The member `t` is at its own parameters; Err when `t` names a member otherwise.
        let member = |t: &str| -> Result<Option<usize>, ()> {
            let t = bare(t);
            match members
                .iter()
                .position(|(m, _)| t.split('[').next() == Some(m.name))
            {
                None => Ok(None),
                Some(i) if t == bare(&members[i].1) => Ok(Some(i)),
                Some(_) => Err(()),
            }
        };
        let step = |label, source: &'a str, text: &'a str, ty: &'a Ty<'a>| -> Option<Step<'a>> {
            let edge = if !named(text) {
                None
            } else {
                Some(match *ty {
                    Ty::With(t) => (Edge::Direct, member(t).ok()??),
                    Ty::List(_, _, Some(e)) => (Edge::ListOption, member(e).ok()??),
                    Ty::List(e, _, None) => (Edge::List, member(e).ok()??),
                    Ty::Option(e) => (Edge::Option, member(e).ok()??),
                    Ty::Map(k, e) if !named(k) => (Edge::Map(k), member(e).ok()??),
                    Ty::Result(t, e) if !named(e) => (Edge::Ok(e), member(t).ok()??),
                    Ty::Result(t, e) if !named(t) => (Edge::Error(t), member(e).ok()??),
                    _ => return None,
                })
            };
            Some(Step {
                source,
                label,
                text,
                ty,
                edge,
            })
        };
        let mut shapes = vec![];
        for (m, _) in &members {
            shapes.push(match &m.body {
                Body::Record(entries) => vec![Shape {
                    name: m.name,
                    removed: false,
                    steps: entries
                        .iter()
                        .filter(|e| !e.removed)
                        .map(|e| step(Some(e.name), e.source, e.text, &e.ty))
                        .collect::<Option<_>>()?,
                }],
                Body::Sum(variants) => variants
                    .iter()
                    .map(|v| {
                        let steps = if v.removed {
                            vec![]
                        } else {
                            v.payload
                                .iter()
                                .map(|p| step(p.label, p.source, p.text, &p.ty))
                                .collect::<Option<_>>()?
                        };
                        Some(Shape {
                            name: v.name,
                            removed: v.removed,
                            steps,
                        })
                    })
                    .collect::<Option<_>>()?,
            });
        }
        Some(Group { members, shapes })
    }
    fn sum(&self, m: usize) -> bool {
        matches!(self.members[m].0.body, Body::Sum(_))
    }
    /// Member `m`'s LEAST when it is a constant: every step's is (OWN-2 keeps the
    /// members a member holds inline acyclic).
    fn least(&self, m: usize, depth: usize) -> Option<u64> {
        if depth > self.members.len() {
            return None;
        }
        let step = |s: &Step| match (s.edge, s.ty) {
            (Some((Edge::Direct, n)), _) => self.least(n, depth + 1),
            (Some((Edge::Option | Edge::Ok(_) | Edge::Error(_), _)), _) => Some(4),
            (Some(_), _) => Some(4),
            (None, Ty::Scalar(_, n)) => Some(*n),
            (None, Ty::List(..) | Ty::Map(..)) => Some(4),
            (None, Ty::Option(_) | Ty::Result(..)) => Some(4),
            (None, Ty::With(_)) => None,
        };
        let shape = |s: &Shape| s.steps.iter().map(step).sum::<Option<u64>>();
        let live = self.shapes[m].iter().filter(|s| !s.removed).map(shape);
        if !self.sum(m) {
            return live.sum();
        }
        let mut least: Option<u64> = None;
        for l in live {
            let l = l?;
            least = Some(least.map_or(l, |m| m.min(l)));
        }
        Some(4 + least.unwrap_or(0))
    }
}

/// A tuple of `xs`, or the one element itself.
fn tuple(xs: &[String]) -> String {
    match xs {
        [x] => x.clone(),
        _ => format!("({})", xs.join(", ")),
    }
}

/// A recursive group member's decode, never on the call stack (SEM-10): one loop that
/// starts a member's value (`next$` says which, in a group of several), and on finishing
/// one, pops the frame waiting for it and resumes there. Each resume point (a step of a
/// member's variant that decodes a member) has a stack of frames: tuples of the steps
/// read before it and the edge's state (the list or map being filled, the count left, the
/// next key). With several resume points a stack of their numbers says whose frame is on
/// top, and a frame with nothing to hold is not stored. The value finished last is
/// `done$`, or the slot `d{m}$` of its member in a group of several. No type is generated:
/// the checker reads a `$` in a type's name as a template parameter.
pub(super) struct Machine<'a> {
    g: &'a Group<'a>,
    entry: usize,
    /// Each resume point: member, variant, step.
    resumes: Vec<(usize, usize, usize)>,
}
impl<'a> Machine<'a> {
    pub(super) fn new(g: &'a Group<'a>, entry: usize) -> Self {
        let mut resumes = vec![];
        for (m, shapes) in g.shapes.iter().enumerate() {
            for (v, shape) in shapes.iter().enumerate() {
                for (k, step) in shape.steps.iter().enumerate() {
                    if step.edge.is_some() {
                        resumes.push((m, v, k));
                    }
                }
            }
        }
        Machine { g, entry, resumes }
    }
    fn tagged(&self) -> bool {
        self.resumes.len() > 1
    }
    fn multi(&self) -> bool {
        self.g.members.len() > 1
    }
    fn step(&self, r: usize) -> &'a Step<'a> {
        let (m, v, k) = self.resumes[r];
        &self.g.shapes[m][v].steps[k]
    }
    fn resume_at(&self, m: usize, v: usize, k: usize) -> usize {
        self.resumes.iter().position(|&x| x == (m, v, k)).unwrap()
    }
    /// The types a frame of resume point `r` holds.
    fn frame(&self, r: usize) -> Vec<String> {
        let (m, v, k) = self.resumes[r];
        let steps = &self.g.shapes[m][v].steps;
        let mut types: Vec<_> = steps[..k].iter().map(|s| s.text.to_owned()).collect();
        match steps[k].edge {
            Some((Edge::List | Edge::ListOption, _)) => {
                types.extend([steps[k].text.to_owned(), "u64".into()]);
            }
            Some((Edge::Map(key), _)) => {
                types.extend([steps[k].text.to_owned(), "u64".into(), key.to_owned()])
            }
            _ => {}
        }
        types
    }
    pub(super) fn decode(&self, w: &mut Gen<'a>) -> String {
        let mut s = String::new();
        if self.tagged() {
            s += "let mut ts$: List[u64] = list.new()\n";
        }
        for r in 0..self.resumes.len() {
            let types = self.frame(r);
            if !types.is_empty() {
                let _ = writeln!(s, "let mut r{r}$: List[{}] = list.new()", tuple(&types));
            }
        }
        let mut body = String::new();
        let finish = if self.multi() {
            for (i, (_, ty)) in self.g.members.iter().enumerate() {
                let _ = writeln!(s, "let mut d{i}$: Option[{ty}] = None");
            }
            let _ = writeln!(s, "let mut next$: u64 = {}", self.entry);
            let last = self.g.members.len() - 1;
            for m in 0..=last {
                let _ = match m {
                    0 => writeln!(body, "if next$ == 0 {{"),
                    _ if m == last => writeln!(body, "}} else {{"),
                    _ => writeln!(body, "}} else if next$ == {m} {{"),
                };
                body += &indent(&self.start(w, m));
            }
            body += "}\n";
            format!(
                "return match replace(mut d{}$, None) {{ Some(y$) => Ok(take y$), None => Error({}invalid_at(at$)) }}",
                self.entry, w.c
            )
        } else {
            body += &self.start(w, 0);
            "return Ok(take done$)".to_owned()
        };
        let mut unwind = String::new();
        if self.tagged() {
            let _ = writeln!(
                unwind,
                "let t$ = match list.pop(mut ts$) {{\n    Some(y$) => y$,\n    None => {finish}\n}}"
            );
            let last = self.resumes.len() - 1;
            for r in 0..=last {
                let _ = match r {
                    0 => writeln!(unwind, "if t$ == 0 {{"),
                    _ if r == last => writeln!(unwind, "}} else {{"),
                    _ => writeln!(unwind, "}} else if t$ == {r} {{"),
                };
                unwind += &indent(&self.resume(w, r, &finish));
            }
            unwind += "}\n";
        } else {
            unwind += &self.resume(w, 0, &finish);
        }
        let _ = write!(body, "loop {{\n{}}}\n", indent(&unwind));
        let _ = write!(s, "loop {{\n{}}}\n", indent(&body));
        indent(&s)
    }
    /// Member `m`'s value from its first byte, finished into `done$` or its slot.
    fn start(&self, w: &mut Gen<'a>, m: usize) -> String {
        let shapes = &self.g.shapes[m];
        if !self.g.sum(m) {
            let (s, value) = self.seg(w, m, 0, 0, "a", "continue");
            return s + &self.finished(m, value, true);
        }
        let c = w.c;
        let mut s = String::new();
        let empty: Vec<_> = shapes
            .iter()
            .map(|v| w.empty_fields(v.steps.iter().map(|s| s.ty)))
            .collect();
        if shapes.iter().any(|v| v.removed) || empty.iter().any(Option::is_some) {
            s += "let start$ = at$\n";
        }
        let _ = writeln!(s, "let tag$ = {c}take_tag(b$, mut at$, {})?", shapes.len());
        let mut branches = vec![];
        for v in 0..shapes.len() {
            branches.push(if shapes[v].removed {
                format!("return Error({c}invalid_at(start$))\n")
            } else {
                let (b, value) = self.seg(w, m, v, 0, "a", "continue");
                let check = reject_empty(c, empty[v].as_deref(), "start$");
                match (self.multi(), value) {
                    (false, Some(value)) => format!("{check}{b}{value}\n"),
                    (_, value) => check + &b + &self.finished(m, value, false),
                }
            });
        }
        let single = !self.multi();
        if branches.len() == 1 {
            let b = branches.pop().unwrap();
            if single {
                // The one variant's statements, then its value as `done$`.
                let (b, value) = b.trim_end().rsplit_once('\n').unwrap_or(("", b.trim_end()));
                let _ = write!(s, "{b}\nlet mut done$ = {value}\n");
            } else {
                s += &b;
            }
            return s;
        }
        let last = branches.len() - 1;
        s += if single { "let mut done$ = " } else { "" };
        for (v, b) in branches.iter().enumerate() {
            let _ = match v {
                0 => writeln!(s, "if tag$ == 0 {{"),
                _ if v == last => writeln!(s, "}} else {{"),
                _ => writeln!(s, "}} else if tag$ == {v} {{"),
            };
            s += &indent(b);
        }
        s += "}\n";
        s
    }
    /// The finished value of member `m`: into `done$`, declared at the start, or its slot.
    fn finished(&self, m: usize, value: Option<String>, start: bool) -> String {
        match value {
            None => String::new(),
            Some(v) if self.multi() => format!("d{m}$ = Some({v})\n"),
            Some(v) if start => format!("let mut done$ = {v}\n"),
            Some(v) => format!("done$ = {v}\n"),
        }
    }
    /// Push a frame of resume point `r` holding `values`, and start its member.
    fn push(&self, r: usize, values: Vec<String>, jump: &str) -> String {
        let mut s = String::new();
        if !self.frame(r).is_empty() {
            let _ = writeln!(s, "list.push(mut r{r}$, {})", tuple(&values));
        }
        if self.tagged() {
            let _ = writeln!(s, "list.push(mut ts$, {r}u64)");
        }
        if self.multi() {
            let _ = writeln!(s, "next$ = {}", self.step(r).edge.unwrap().1);
        }
        let _ = writeln!(s, "{jump}");
        s
    }
    /// The fewest bytes member `m` encodes to, for a count's check.
    fn least(&self, w: &mut Gen<'a>, m: usize) -> String {
        match self.g.least(m, 0) {
            Some(n) => n.to_string(),
            None => {
                let g: &'a Group<'a> = self.g;
                let o = w.of_at(&g.members[m].1, w.decl.name);
                format!("{}least({o})", w.c)
            }
        }
    }
    /// Append consecutive None entries, then suspend the list while decoding a Some payload.
    fn list_options(
        &self,
        w: &mut Gen<'a>,
        r: usize,
        items: &str,
        left: &str,
        mut saved: Vec<String>,
        jump: &str,
    ) -> String {
        let step = self.step(r);
        let (_, child) = step.edge.unwrap();
        let c = w.c;
        let inner = w.empty_codec_at(&self.g.members[child].1, step.source);
        let check = reject_empty(c, Some(&inner), "tag_at$");
        saved.extend([format!("take {items}"), left.into()]);
        let push = self.push(r, saved, jump);
        format!(
            "while {left} > 0 {{\n\
                 let tag_at$ = at$\n\
                 if {c}take_tag(b$, mut at$, 2)? != 0 {{\n{}{}}}\n\
                 list.push(mut {items}, None)\n\
                 {left} -= 1\n\
             }}\nif {left} > 0 {{\n{}}}\n",
            indent(&check),
            indent("break\n"),
            indent(&push)
        )
    }
    /// The steps of member `m`'s variant `v` from `from`, values in `{pre}{k}$`, and the
    /// value they make; None when a step started another member unconditionally.
    fn seg(
        &self,
        w: &mut Gen<'a>,
        m: usize,
        v: usize,
        from: usize,
        pre: &str,
        jump: &str,
    ) -> (String, Option<String>) {
        let c = w.c;
        let shape = &self.g.shapes[m][v];
        let saved = |k: usize| {
            (0..k)
                .map(|j| format!("take {pre}{j}$"))
                .collect::<Vec<_>>()
        };
        let mut s = String::new();
        for (k, step) in shape.steps.iter().enumerate().skip(from) {
            let text = step.text;
            let Some((edge, child)) = step.edge else {
                let code = w.take(step.ty);
                let _ = writeln!(s, "let {pre}{k}$ = {}", w.mapped.mark(step.source, code));
                continue;
            };
            let r = self.resume_at(m, v, k);
            match edge {
                Edge::Direct => {
                    s += &self.push(r, saved(k), jump);
                    return (s, None);
                }
                Edge::Option => {
                    let inner = w.empty_codec_at(&self.g.members[child].1, step.source);
                    let push = self.push(r, saved(k), jump);
                    let start = format!("{pre}start{k}$");
                    let check = reject_empty(c, Some(&inner), &start);
                    let _ = write!(
                        s,
                        "let {start} = at$\nif {c}take_tag(b$, mut at$, 2)? != 0 {{\n{}}}\nlet {pre}{k}$: {text} = None\n",
                        indent(&(check + &push))
                    );
                }
                Edge::Ok(other) | Edge::Error(other) => {
                    let push = self.push(r, saved(k), jump);
                    let (at, side) = match edge {
                        Edge::Ok(_) => ("== 0", "Error"),
                        _ => ("!= 0", "Ok"),
                    };
                    let inner = w.empty_codec_at(&self.g.members[child].1, step.source);
                    let direct = w.empty_codec(other);
                    let plain = w.take(&Ty::With(other));
                    let start = format!("{pre}start{k}$");
                    let check = reject_empty(c, Some(&inner), &start);
                    let other_check = reject_empty(c, Some(&direct), &start);
                    let _ = write!(
                        s,
                        "let {start} = at$\nif {c}take_tag(b$, mut at$, 2)? {at} {{\n{}}}\n{other_check}let {pre}{k}$: {text} = {side}({plain})\n",
                        indent(&(check + &push))
                    );
                }
                Edge::List => {
                    let least = self.least(w, child);
                    let mut values = saved(k);
                    values.extend([format!("take {pre}k{k}$"), format!("{pre}n{k}$")]);
                    let push = format!(
                        "let {pre}k{k}$: {text} = {c}room({pre}n{k}$)\n{}",
                        self.push(r, values, jump)
                    );
                    let _ = write!(
                        s,
                        "let {pre}n{k}$ = {c}take_count(b$, mut at$, {least})?\nif {pre}n{k}$ > 0 {{\n{}}}\nlet {pre}{k}$: {text} = list.new()\n",
                        indent(&push)
                    );
                }
                Edge::ListOption => {
                    let left = format!("{pre}n{k}$");
                    let items = format!("{pre}k{k}$");
                    let read = self.list_options(w, r, &items, &left, saved(k), jump);
                    let _ = write!(
                        s,
                        "let mut {left} = {c}take_count(b$, mut at$, 4)?\n\
                         let mut {items}: {text} = {c}room({left})\n\
                         {read}let {pre}{k}$ = take {items}\n"
                    );
                }
                Edge::Map(key) => {
                    let least = self.least(w, child);
                    let ck = w.of(key);
                    let mut values = saved(k);
                    values.extend([
                        format!("take {pre}m{k}$"),
                        format!("{pre}n{k}$"),
                        format!("take {pre}q{k}$"),
                    ]);
                    let push = format!(
                        "let {pre}q{k}$ = {c}take_with(b$, mut at$, {ck})?\n{}",
                        self.push(r, values, jump)
                    );
                    let _ = write!(
                        s,
                        "let {pre}n{k}$ = {c}take_count(b$, mut at$, {c}least({ck}) + {least})?\n\
                         let mut {pre}m{k}$: {text} = map.new()\n\
                         map.reserve(mut {pre}m{k}$, {pre}n{k}$)\n\
                         if {pre}n{k}$ > 0 {{\n{}}}\nlet {pre}{k}$ = take {pre}m{k}$\n",
                        indent(&push)
                    );
                }
            }
        }
        let args: Vec<_> = shape
            .steps
            .iter()
            .enumerate()
            .map(|(k, step)| match step.label {
                Some(l) => format!("{l}: take {pre}{k}$"),
                None => format!("take {pre}{k}$"),
            })
            .collect();
        let value = if !self.g.sum(m) || !args.is_empty() {
            format!("{}({})", shape.name, args.join(", "))
        } else {
            shape.name.to_owned()
        };
        (s, Some(value))
    }
    /// Resume point `r` with the value just finished: add it to the frame's list or map,
    /// or take it as the step's value; then the steps after it.
    fn resume(&self, w: &mut Gen<'a>, r: usize, finish: &str) -> String {
        let c = w.c;
        let (m, v, k) = self.resumes[r];
        let step = self.step(r);
        let (edge, child) = step.edge.unwrap();
        let mut s = String::new();
        let mut names: Vec<_> = (0..k).map(|j| format!("b{j}$")).collect();
        match edge {
            Edge::List | Edge::ListOption => names.extend(["bk$".to_owned(), "bl$".to_owned()]),
            Edge::Map(_) => names.extend(["bm$".into(), "bl$".into(), "bq$".into()]),
            _ => {}
        }
        if !names.is_empty() {
            let none = if self.tagged() {
                format!("return Error({c}invalid_at(at$))")
            } else {
                finish.to_owned()
            };
            let _ = writeln!(
                s,
                "let {} = match list.pop(mut r{r}$) {{\n    Some(f$) => take f$,\n    None => {none}\n}}",
                tuple(&names)
            );
        }
        if self.multi() {
            let _ = writeln!(
                s,
                "let x$ = match replace(mut d{child}$, None) {{\n    Some(y$) => take y$,\n    None => return Error({c}invalid_at(at$))\n}}"
            );
        } else {
            s += "let x$ = take done$\n";
        }
        let saved = || (0..k).map(|j| format!("take b{j}$")).collect::<Vec<_>>();
        match edge {
            Edge::Direct => {
                let _ = writeln!(s, "let b{k}$ = take x$");
            }
            Edge::Option => {
                let _ = writeln!(s, "let b{k}$: {} = Some(take x$)", step.text);
            }
            Edge::Ok(_) => {
                let _ = writeln!(s, "let b{k}$: {} = Ok(take x$)", step.text);
            }
            Edge::Error(_) => {
                let _ = writeln!(s, "let b{k}$: {} = Error(take x$)", step.text);
            }
            Edge::List => {
                let mut values = saved();
                values.extend(["take bx$".to_owned(), "bl$ - 1".to_owned()]);
                let push = self.push(r, values, "break");
                let _ = write!(
                    s,
                    "let mut bx$ = take bk$\nlist.push(mut bx$, take x$)\nif bl$ > 1 {{\n{}}}\nlet b{k}$ = take bx$\n",
                    indent(&push)
                );
            }
            Edge::ListOption => {
                let read = self.list_options(w, r, "bx$", "left$", saved(), "break");
                let _ = write!(
                    s,
                    "let mut bx$ = take bk$\n\
                     list.push(mut bx$, Some(take x$))\n\
                     let mut left$ = bl$ - 1\n\
                     {read}let b{k}$ = take bx$\n"
                );
            }
            Edge::Map(key) => {
                let ck = w.of(key);
                let mut values = saved();
                values.extend(["take bx$".into(), "bl$ - 1".into(), "take bn$".into()]);
                let push = format!(
                    "let key_at$ = at$\nlet bn$ = {c}take_with(b$, mut at$, {ck})?\n\
                     if map.contains(bx$, bn$) {{\n    return Error({c}duplicate_at(key_at$))\n}}\n{}",
                    self.push(r, values, "break")
                );
                let _ = write!(
                    s,
                    "let mut bx$ = take bm$\nmap.insert(mut bx$, take bq$, take x$)\nif bl$ > 1 {{\n{}}}\nlet b{k}$ = take bx$\n",
                    indent(&push)
                );
            }
        }
        let (rest, value) = self.seg(w, m, v, k + 1, "b", "break");
        s + &rest + &self.finished(m, value, false)
    }
}
