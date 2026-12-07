//! The one applier of diagnostic fixes (docs/spec/diagnostics.md, "Applying
//! fixes"). `hirsel fix` and the language server both resolve a fix here, so an
//! edit reaches a file only after its expected old text matched that file.
use super::{Applicability, Diagnostic, Edit, Fix};
use hirsel_envelope::Span;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// The most rounds of apply and recheck one run makes.
pub const ROUNDS: usize = 5;

/// Which applicabilities a run applies besides `safe`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Admit {
    pub maybe: bool,
    pub placeholder: bool,
}

impl Admit {
    pub fn admits(self, applicability: Applicability) -> bool {
        match applicability {
            Applicability::Safe => true,
            Applicability::Maybe => self.maybe,
            Applicability::Placeholder => self.placeholder,
        }
    }
}

/// Why a fix was not applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The run does not admit the fix's applicability.
    Applicability,
    /// The diagnostic has several fixes; the applier never chooses between them.
    Candidates,
    /// An edit names a file the applier may not write.
    Unavailable,
    /// The text at an edit's span is not its expected old text.
    Stale,
    /// An edit overlaps another edit of its fix or one applied earlier this round.
    Overlap,
    /// Applying the round introduced a diagnostic, so its writes were reverted.
    Regressed,
    /// [`ROUNDS`] rounds already applied fixes; the run applies no more.
    Rounds,
}

/// The current text of the file an edit's `module` names, under the caller's
/// key for that file, or why the applier may not edit it.
pub type Located<'t, K> = Result<(K, &'t [u8]), Reason>;

/// The edits of `fix` by file, in source order, once every edit's expected
/// old text matched and no two overlap.
pub fn resolve<'f, 't, K: Ord>(
    fix: &'f Fix,
    locate: impl Fn(&str) -> Located<'t, K>,
) -> Result<BTreeMap<K, Vec<&'f Edit>>, Reason> {
    let mut files = BTreeMap::<K, Vec<&Edit>>::new();
    for edit in &fix.edits {
        let (file, text) = locate(&edit.module)?;
        if text.get(edit.span.start as usize..edit.span.end as usize) != Some(edit.old.as_bytes()) {
            return Err(Reason::Stale);
        }
        files.entry(file).or_default().push(edit);
    }
    for edits in files.values_mut() {
        edits.sort_by_key(|edit| (edit.span.start, edit.span.end));
        if edits
            .windows(2)
            .any(|pair| overlap(pair[0].span, pair[1].span))
        {
            return Err(Reason::Overlap);
        }
    }
    Ok(files)
}

fn overlap(a: Span, b: Span) -> bool {
    a.start == b.start || (a.start < b.end && b.start < a.end)
}

/// `text` with `edits` applied; they are in source order and do not overlap.
pub fn splice(text: &[u8], edits: &[&Edit]) -> Vec<u8> {
    let mut out = text.to_vec();
    for edit in edits.iter().rev() {
        out.splice(
            edit.span.start as usize..edit.span.end as usize,
            edit.text.bytes(),
        );
    }
    out
}

#[derive(Debug, Serialize)]
pub struct Applied {
    pub round: usize,
    pub rule: String,
    pub module: String,
    pub span: Span,
    pub applicability: Applicability,
    pub edits: Vec<Edit>,
}

#[derive(Debug, Serialize)]
pub struct Refused {
    pub rule: String,
    pub module: String,
    pub span: Span,
    pub reason: Reason,
}

/// What one run applied, and what its last round left unapplied.
#[derive(Debug, Default, Serialize)]
pub struct Report {
    /// The rounds that applied at least one fix.
    pub rounds: usize,
    /// Whether the last round found no fix left to apply; false when the round
    /// cap ended the run with one outstanding.
    pub converged: bool,
    pub applied: Vec<Applied>,
    pub refused: Vec<Refused>,
}

impl Report {
    /// Decide whether a recheck introduced a diagnostic. Compare occurrences at
    /// the same source site, allowing surviving sites to move with the edits.
    pub fn regressed(&self, before: &[Diagnostic], after: &[Diagnostic]) -> bool {
        let mut edits = BTreeMap::<&str, Vec<&Edit>>::new();
        for applied in self
            .applied
            .iter()
            .rev()
            .take_while(|row| row.round == self.rounds)
        {
            for edit in &applied.edits {
                edits.entry(&edit.module).or_default().push(edit);
            }
        }
        for edits in edits.values_mut() {
            edits.sort_unstable_by_key(|edit| edit.span.start);
        }
        fn identity<'a>(
            row: &'a Diagnostic,
            site: Option<(&'a str, Span)>,
        ) -> impl std::hash::Hash + Eq + 'a {
            (
                row.severity,
                row.code,
                &row.rule,
                &row.declared,
                &row.required,
                &row.message,
                site,
            )
        }
        let mut prior = HashMap::<_, usize>::new();
        for row in before {
            let site = if let Some(site) = &row.primary {
                let span = match edits.get(site.module.as_str()) {
                    Some(edits) => match shifted(site.span, edits) {
                        Some(span) => span,
                        None => continue,
                    },
                    None => site.span,
                };
                Some((site.module.as_str(), span))
            } else {
                None
            };
            *prior.entry(identity(row, site)).or_default() += 1;
        }
        after.iter().any(|row| {
            let site = row
                .primary
                .as_ref()
                .map(|site| (site.module.as_str(), site.span));
            let count = prior.entry(identity(row, site)).or_default();
            if *count == 0 {
                return true;
            }
            *count -= 1;
            false
        })
    }

    /// Record the rollback of the last provisional round.
    pub fn record_regression(&mut self) {
        let start = self
            .applied
            .partition_point(|applied| applied.round < self.rounds);
        self.refused
            .extend(self.applied.drain(start..).map(|row| Refused {
                rule: row.rule,
                module: row.module,
                span: row.span,
                reason: Reason::Regressed,
            }));
        self.rounds -= 1;
        self.converged = false;
    }

    /// Run `round` until it changes no file. Each call checks the current
    /// sources, applies one [`Report::round`] and says whether a file changed;
    /// the round cap ends the run because a capped round changes nothing.
    pub fn run<E>(mut round: impl FnMut(&mut Self) -> Result<bool, E>) -> Result<Self, E> {
        let mut report = Self::default();
        while round(&mut report)? {}
        Ok(report)
    }

    /// Apply the admitted fixes of one check's `diagnostics` and return the new
    /// text of each file that changed. Each diagnostic offers at most its single
    /// fix; a fix is applied whole or not at all. Once [`ROUNDS`] rounds applied
    /// fixes, a round applies nothing and refuses what it would have applied.
    pub fn round<'t, K: Ord>(
        &mut self,
        diagnostics: &[Diagnostic],
        admit: Admit,
        locate: impl Fn(&str) -> Located<'t, K>,
    ) -> BTreeMap<K, Vec<u8>> {
        self.refused.clear();
        let mut rows = diagnostics.iter().collect::<Vec<_>>();
        rows.sort_by(|a, b| {
            fn key(row: &Diagnostic) -> (&str, u32, u32, &str) {
                let (module, start, end) = row
                    .primary
                    .as_ref()
                    .map(|p| (p.module.as_str(), p.span.start, p.span.end))
                    .unwrap_or(("", 0, 0));
                (module, start, end, row.rule.as_deref().unwrap_or(""))
            }
            key(a).cmp(&key(b))
        });
        let round = self.rounds + 1;
        let mut accepted = BTreeMap::<K, (&'t [u8], Vec<&Edit>)>::new();
        let mut applied = Vec::new();
        for row in rows {
            let primary_module = row
                .primary
                .as_ref()
                .map(|p| p.module.clone())
                .unwrap_or_default();
            let primary_span = row
                .primary
                .as_ref()
                .map(|p| p.span)
                .unwrap_or(Span { start: 0, end: 0 });
            let rule = row.rule.clone().unwrap_or_default();
            let refusal = match row.fixes.as_slice() {
                [] => continue,
                [fix] if !admit.admits(fix.applicability) => Some(Reason::Applicability),
                [fix] => match resolve(fix, &locate) {
                    Err(reason) => Some(reason),
                    Ok(files) => {
                        let clashes = files.iter().any(|(file, edits)| {
                            accepted.get(file).is_some_and(|(_, taken)| {
                                edits
                                    .iter()
                                    .any(|a| taken.iter().any(|b| overlap(a.span, b.span)))
                            })
                        });
                        if self.rounds == ROUNDS {
                            Some(Reason::Rounds)
                        } else if clashes {
                            Some(Reason::Overlap)
                        } else {
                            for edit in &fix.edits {
                                let (file, text) = locate(&edit.module)
                                    .unwrap_or_else(|_| unreachable!("the fix resolved"));
                                accepted
                                    .entry(file)
                                    .or_insert((text, Vec::new()))
                                    .1
                                    .push(edit);
                            }
                            applied.push(Applied {
                                round,
                                rule: rule.clone(),
                                module: primary_module.clone(),
                                span: primary_span,
                                applicability: fix.applicability,
                                edits: fix.edits.clone(),
                            });
                            None
                        }
                    }
                },
                _ => Some(Reason::Candidates),
            };
            if let Some(reason) = refusal {
                self.refused.push(Refused {
                    rule,
                    module: primary_module,
                    span: primary_span,
                    reason,
                });
            }
        }
        self.converged =
            applied.is_empty() && !self.refused.iter().any(|row| row.reason == Reason::Rounds);
        if !applied.is_empty() {
            self.rounds = round;
            self.applied.extend(applied);
        }
        accepted
            .into_iter()
            .map(|(file, (text, mut edits))| {
                edits.sort_by_key(|edit| (edit.span.start, edit.span.end));
                (file, splice(text, &edits))
            })
            .collect()
    }
}

fn shifted(span: Span, edits: &[&Edit]) -> Option<Span> {
    let (mut leading, mut inside) = (0_i64, 0_i64);
    for edit in edits {
        let delta =
            i64::try_from(edit.text.len()).ok()? - i64::from(edit.span.end - edit.span.start);
        if edit.span.end <= span.start {
            leading += delta;
        } else if edit.span.start >= span.end {
            break;
        } else if edit.span.start >= span.start && edit.span.end <= span.end {
            inside += delta;
        } else {
            return None;
        }
    }
    Some(Span {
        start: (i64::from(span.start) + leading).try_into().ok()?,
        end: (i64::from(span.end) + leading + inside).try_into().ok()?,
    })
}
