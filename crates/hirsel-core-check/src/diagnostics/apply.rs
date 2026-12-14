//! The one applier of diagnostic fixes (docs/spec/diagnostics.md, "Applying
//! fixes"). `hirsel fix` and the language server both resolve a fix here, so an
//! edit reaches a file only after its expected old text matched that file.
use super::{Applicability, Diagnostic, Edit, Fix};
use hirsel_envelope::Span;
use hirsel_envelope::{Introduced, Verified};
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
    /// The diagnostic has several fixes and no sole verified candidate.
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

/// The bytes one reverted round wrote to a file before its recheck.
#[derive(Debug, Serialize)]
pub struct Candidate {
    pub module: String,
    pub sha256: String,
}

/// The round a recheck rejected, kept after its writes were restored. Its
/// locations refer to the candidate sources, not to the restored files.
#[derive(Debug, Serialize)]
pub struct Reverted {
    pub round: usize,
    /// The first diagnostic the recheck introduced, in module, span and rule
    /// order. It is not attributed to any one fix of the round.
    pub introduced: Introduced,
    pub fixes: Vec<Applied>,
    pub sources: Vec<Candidate>,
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
    pub reverted: Option<Reverted>,
}

impl Report {
    /// The first diagnostic a recheck introduced, if any. Compare occurrences
    /// at the same source site, allowing surviving sites to move with the edits.
    pub fn regressed(&self, before: &[Diagnostic], after: &[Diagnostic]) -> Option<Introduced> {
        let edits = self
            .applied
            .iter()
            .rev()
            .take_while(|applied| applied.round == self.rounds)
            .flat_map(|applied| &applied.edits);
        let first = introduced(before, after, edits).min_by(|a, b| compare_rows(a, b))?;
        Some(Introduced {
            rule: first.rule.clone(),
            message: first.message.clone(),
            module: first.primary.as_ref().map(|site| site.module.clone()),
            span: first.primary.as_ref().map(|site| site.span),
        })
    }

    /// Record the rollback of the last provisional round, which wrote
    /// `sources` and whose recheck introduced `introduced`.
    pub fn record_regression(&mut self, introduced: Introduced, sources: Vec<Candidate>) {
        let start = self
            .applied
            .partition_point(|applied| applied.round < self.rounds);
        let fixes = self.applied.split_off(start);
        self.refused.extend(fixes.iter().map(|row| Refused {
            rule: row.rule.clone(),
            module: row.module.clone(),
            span: row.span,
            reason: Reason::Regressed,
        }));
        self.reverted = Some(Reverted {
            round: self.rounds,
            introduced,
            fixes,
            sources,
        });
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
    /// text of each file that changed. Each diagnostic contributes at most one
    /// whole fix. After [`ROUNDS`] apply rounds, refuse any remaining fixes.
    pub fn round<'t, K: Ord>(
        &mut self,
        diagnostics: &[Diagnostic],
        admit: Admit,
        locate: impl Fn(&str) -> Located<'t, K>,
    ) -> BTreeMap<K, Vec<u8>> {
        self.refused.clear();
        let mut rows = diagnostics.iter().collect::<Vec<_>>();
        let deferred = |row: &Diagnostic| {
            admit.maybe
                && matches!(row.fixes.as_slice(), [fix] if fix.applicability == Applicability::Maybe
                    && fix.verified.as_ref().is_some_and(|verdict| !verdict.clean()))
        };
        rows.sort_by(|a, b| {
            deferred(a)
                .cmp(&deferred(b))
                .then_with(|| compare_rows(a, b))
        });
        let round = self.rounds + 1;
        let mut accepted = BTreeMap::<K, (&'t [u8], Vec<&Edit>)>::new();
        let mut applied = Vec::new();
        let mut applying_deferred = false;
        for row in rows {
            if deferred(row) && !applied.is_empty() && !applying_deferred {
                break;
            }
            applying_deferred = deferred(row);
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
            let picked = match row.fixes.as_slice() {
                [] => continue,
                [fix] if admit.admits(fix.applicability) => Ok(fix),
                [_] => Err(Reason::Applicability),
                fixes => admit
                    .maybe
                    .then(|| sole_clean(fixes))
                    .flatten()
                    .ok_or(Reason::Candidates),
            };
            let refusal = match picked {
                Ok(fix) => match resolve(fix, &locate) {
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
                Err(reason) => Some(reason),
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

/// A fully checked row of maybe fixes with exactly one clean candidate.
pub fn sole_clean(fixes: &[Fix]) -> Option<&Fix> {
    if fixes.len() < 2
        || fixes
            .iter()
            .any(|fix| fix.applicability != Applicability::Maybe || fix.verified.is_none())
    {
        return None;
    }
    let mut clean = fixes
        .iter()
        .filter(|fix| fix.verified.as_ref().is_some_and(Verified::clean));
    let first = clean.next()?;
    clean.next().is_none().then_some(first)
}

fn row_key(row: &Diagnostic) -> (&str, u32, u32, &str) {
    let (module, start, end) = row.primary.as_ref().map_or(("", 0, 0), |p| {
        (p.module.as_str(), p.span.start, p.span.end)
    });
    (module, start, end, row.rule.as_deref().unwrap_or(""))
}

pub(crate) fn compare_rows(a: &Diagnostic, b: &Diagnostic) -> std::cmp::Ordering {
    fn edits(fix: &Fix) -> impl Iterator<Item = (&str, u32, u32, &str, &str)> {
        fix.edits.iter().map(|e| {
            (
                e.module.as_str(),
                e.span.start,
                e.span.end,
                e.old.as_str(),
                e.text.as_str(),
            )
        })
    }
    fn fixes(a: &Fix, b: &Fix) -> std::cmp::Ordering {
        let applicability = |fix: &Fix| match fix.applicability {
            Applicability::Safe => 0,
            Applicability::Maybe => 1,
            Applicability::Placeholder => 2,
        };
        applicability(a)
            .cmp(&applicability(b))
            .then_with(|| edits(a).cmp(edits(b)))
    }
    row_key(a)
        .cmp(&row_key(b))
        .then_with(|| {
            (&a.message, &a.declared, &a.required).cmp(&(&b.message, &b.declared, &b.required))
        })
        .then_with(|| a.fixes.len().cmp(&b.fixes.len()))
        .then_with(|| {
            a.fixes
                .iter()
                .zip(&b.fixes)
                .map(|(a, b)| fixes(a, b))
                .find(|ordering| ordering.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

type Site<'a> = Option<(&'a str, Span)>;

fn site(row: &Diagnostic) -> Site<'_> {
    row.primary.as_ref().map(|p| (p.module.as_str(), p.span))
}

fn identity<'a>(row: &'a Diagnostic, site: Site<'a>) -> impl std::hash::Hash + Eq + 'a {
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

fn shifts<'a>(edits: impl IntoIterator<Item = &'a Edit>) -> BTreeMap<&'a str, Vec<&'a Edit>> {
    let mut by_module = BTreeMap::<_, Vec<_>>::new();
    for edit in edits {
        by_module
            .entry(edit.module.as_str())
            .or_default()
            .push(edit);
    }
    for edits in by_module.values_mut() {
        edits.sort_unstable_by_key(|edit| (edit.span.start, edit.span.end));
    }
    by_module
}

fn shifted_site<'a>(row: &'a Diagnostic, edits: &BTreeMap<&str, Vec<&Edit>>) -> Option<Site<'a>> {
    let Some((module, span)) = site(row) else {
        return Some(None);
    };
    let span = match edits.get(module) {
        Some(edits) => shifted(span, edits)?,
        None => span,
    };
    Some(Some((module, span)))
}

/// Diagnostic occurrences in the recheck with no matching prior occurrence
/// at the site carried forward through the edits.
pub fn introduced<'a>(
    before: &'a [Diagnostic],
    after: &'a [Diagnostic],
    edits: impl IntoIterator<Item = &'a Edit>,
) -> impl Iterator<Item = &'a Diagnostic> + 'a {
    introduced_at(before, after, &shifts(edits))
}

fn introduced_at<'a>(
    before: &'a [Diagnostic],
    after: &'a [Diagnostic],
    edits: &BTreeMap<&str, Vec<&Edit>>,
) -> impl Iterator<Item = &'a Diagnostic> + use<'a> {
    let mut prior = HashMap::<_, usize>::new();
    for row in before {
        if let Some(site) = shifted_site(row, edits) {
            *prior.entry(identity(row, site)).or_default() += 1;
        }
    }
    after.iter().filter(move |row| {
        let count = prior.entry(identity(row, site(row))).or_default();
        if *count == 0 {
            return true;
        }
        *count -= 1;
        false
    })
}

/// A replaced site (including a span strictly contained by an edit) has no
/// shifted identity. Any diagnostic newly reported there is still introduced.
pub fn verdict(
    before: &[Diagnostic],
    after: &[Diagnostic],
    row: &Diagnostic,
    fix: &Fix,
) -> Verified {
    let edits = shifts(&fix.edits);
    let answered = shifted_site(row, &edits).is_none_or(|shifted| {
        !after
            .iter()
            .any(|other| identity(row, shifted) == identity(other, site(other)))
    });
    let introduced = introduced_at(before, after, &edits)
        .map(|row| hirsel_envelope::Introduced {
            rule: row.rule.clone(),
            message: row.message.clone(),
            module: row.primary.as_ref().map(|site| site.module.clone()),
            span: row.primary.as_ref().map(|site| site.span),
        })
        .collect();
    Verified {
        answered,
        introduced,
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
