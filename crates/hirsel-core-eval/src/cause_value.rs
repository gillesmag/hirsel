use super::*;

/// One cause of a chain: its `CauseKind` case and, for `Fail`, the message's
/// `String` carrier `{data, length, capacity}`, which the cause owns (FAIL-10).
#[derive(Clone, Copy, Debug)]
pub(super) struct Cause {
    pub(super) kind: &'static str,
    pub(super) message: [u64; 3],
    pub(super) site: Option<Anchor>,
    /// PROG-3 detail kept out of band: an unwrap's error or a failed `assert`'s
    /// operands. Only an unwrap's reaches its delivered cell.
    pub(super) detail: hirsel_core_layout::show::AbortDetail,
}
/// `CauseKind` in declaration order, its case ordinals.
pub(super) const CAUSE_KINDS: [&str; 9] = [
    "Overflow",
    "Bounds",
    "Division",
    "Unwrap",
    "Fail",
    "Cancelled",
    "Capacity",
    "OutOfTime",
    "Stack",
];
/// A cause cell: core's `Cause` (32 bytes: the `Fail` carrier at 0, `Site` at 24),
/// then the next cell's pointer. `CauseKind` is the carrier's capacity niche (FORM
/// #75): another kind `k` is the capacity `CAUSE_KIND_START + k`.
pub(super) const CELL_NEXT: u64 = 32;
pub(super) const CAUSE_CAPACITY: u64 = 16;
pub(super) const CAUSE_SITE: u64 = 24;

pub(super) const CAUSE_KIND_START: u64 = 1 << 63;

pub(super) fn details(chain: &[Cause]) -> Vec<Option<String>> {
    chain
        .iter()
        .map(|cause| {
            let detail = cause.detail.as_str();
            (!detail.is_empty()).then(|| detail.to_owned())
        })
        .collect()
}

/// What a raise's text program shows: an unwrap's error, or an `assert`
/// operand's type.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(super) enum Shown {
    Unwrap(Option<TypeId>),
    Operand(PlaceTy),
}

pub(super) fn show_programs(m: &Module, recipes: &[RecipeRow]) -> HashMap<Shown, Vec<u8>> {
    let physical = hirsel_core_layout::PhysicalLayout::Native64;
    let mut programs = HashMap::new();
    for body in m.functions.iter().filter_map(|f| f.body.as_ref()) {
        for terminator in &body.terminators {
            match *terminator {
                Terminator::Raise {
                    cause: RaiseCause::Unwrap(address),
                    ..
                } => {
                    let ty = address.map(|address| unwrap_result_type(body, address));
                    programs.entry(Shown::Unwrap(ty)).or_insert_with(|| {
                        unwrap_program(address, body, &m.types, recipes, physical)
                    });
                }
                Terminator::Raise {
                    cause: RaiseCause::Assert { left, .. },
                    ..
                } => {
                    let ty = body.addresses[left.index()].ty;
                    programs
                        .entry(Shown::Operand(ty))
                        .or_insert_with(|| assert_program(left, body, &m.types, recipes, physical));
                }
                _ => {}
            }
        }
    }
    programs
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn fail_text(&self, cause: &Cause) -> std::borrow::Cow<'_, str> {
        let [data, len, _] = cause.message;
        if len == 0 {
            return "".into();
        }
        String::from_utf8_lossy(self.get(data, len as usize))
    }

    /// `cause`'s PROG-3 head, as the native renderer prints it (`format_cause_at`).
    pub(super) fn cause_head(&self, cause: &Cause) -> String {
        match cause.kind {
            "Fail" => format!("Fail({:?})", self.fail_text(cause)),
            "Capacity" => format!(
                "Capacity(requested: {}, available: {})",
                cause.message[0], cause.message[1]
            ),
            "OutOfTime" => format!("OutOfTime(steps: {})", cause.message[0]),
            kind => kind.to_owned(),
        }
    }

    /// A chain as the run time delivers it, a `Causes` owning `cells`: one cell per
    /// cause, each a `Cause` in core's layout then the next cell (crate docs,
    /// "Causes"). The head cell.
    pub(super) fn deliver(&mut self, chain: Vec<Cause>, cells: Vec<(Limit, u64)>) -> u64 {
        let mut head = 0;
        for c in chain.iter().rev() {
            let detail = c.detail.as_str().as_bytes();
            let payload = CELL_NEXT + 8;
            let cell = self.block(payload + detail.len() as u64, None, 0, None);
            let tag = CAUSE_KINDS.iter().position(|k| *k == c.kind).unwrap();
            if c.kind == "Fail" {
                for (j, w) in c.message.into_iter().enumerate() {
                    self.store(cell + 8 * j as u64, 8, w);
                }
            } else {
                if c.kind == "Unwrap" && !detail.is_empty() {
                    // The native cell owns the diagnostic through delivery and drop.
                    self.put(cell + payload, detail);
                    self.store(cell, 8, cell + payload);
                    self.store(cell + 8, 8, detail.len() as u64);
                } else if c.kind == "OutOfTime" {
                    self.store(cell, 8, c.message[0]);
                } else if c.kind == "Capacity" {
                    // `Capacity(c)`: requested at 0, available at 8.
                    self.store(cell, 8, c.message[0]);
                    self.store(cell + 8, 8, c.message[1]);
                }
                self.store(cell + CAUSE_CAPACITY, 8, CAUSE_KIND_START + tag as u64);
            }
            let site = self.site_word(c.site);
            self.store(cell + CAUSE_SITE, 8, site);
            self.store(cell + CELL_NEXT, 8, head);
            head = cell;
        }
        self.causes.insert(head, cells);
        head
    }
}
