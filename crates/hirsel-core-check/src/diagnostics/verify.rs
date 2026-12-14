//! Recheck one proposed edit at a time against the captured request.
use super::{Applicability, Diagnostic, Fix, apply, source_name};
use crate::checked::{CheckReuse, Checked, RejectedCheck};
use crate::parse_cache::ParseCache;
use crate::{CheckProduct, CheckRequest, Driver, Meter, working_sets};
use hirsel_core_ids::{input_watch, published};
use hirsel_core_resolve::ModulePath;
use std::collections::BTreeMap;
use std::io;

pub struct Budget<'a> {
    pub probes: usize,
    pub obsolete: &'a dyn Fn() -> bool,
    pub pass: Pass,
}

#[derive(Clone, Copy)]
pub enum Pass {
    All,
    Candidates,
    Singles,
}

/// The fix command and editor compare the same diagnostic rows before and
/// after an edit. Authority refusal can retain a product on the error path.
pub fn product(checked: &io::Result<Checked>) -> Option<&CheckProduct> {
    match checked {
        Ok(Checked::Product(product, _)) => Some(product),
        Err(error) => rejected(error).map(|refusal| refusal.product.as_ref()),
        _ => None,
    }
}

fn rejected(error: &io::Error) -> Option<&RejectedCheck> {
    error.get_ref()?.downcast_ref()
}

pub fn rows(product: &CheckProduct) -> io::Result<Vec<Diagnostic>> {
    diagnostic_rows(product, true)
}

fn diagnostic_rows(product: &CheckProduct, fixes: bool) -> io::Result<Vec<Diagnostic>> {
    let mut rows = product.all_machine_diagnostics_with_fixes(fixes)?;
    rows.extend(
        product
            .authority_violations()
            .iter()
            .map(|row| row.to_diagnostic()),
    );
    Ok(rows)
}

impl Driver {
    pub fn verify(
        &mut self,
        base: &CheckRequest,
        product: &CheckProduct,
        rows: &mut [Diagnostic],
        parse: Option<&ParseCache>,
        budget: &mut Budget<'_>,
    ) -> io::Result<()> {
        let Some(store) = &product.check_store else {
            return Ok(());
        };
        let mut candidates = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                let single = row.fixes.len() == 1;
                let wanted = match budget.pass {
                    Pass::All => true,
                    Pass::Candidates => !single,
                    Pass::Singles => single,
                };
                wanted
                    && row
                        .fixes
                        .iter()
                        .any(|fix| fix.applicability == Applicability::Maybe)
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        candidates.sort_by(|&a, &b| {
            let (a, b) = (&rows[a], &rows[b]);
            (a.fixes.len() == 1)
                .cmp(&(b.fixes.len() == 1))
                .then_with(|| apply::compare_rows(a, b))
        });
        if candidates.is_empty() || budget.probes == 0 || (budget.obsolete)() {
            return Ok(());
        }
        let sources = Sources::new(base)?;
        let mut verified = Vec::new();
        'rows: for row in candidates {
            for (index, fix) in rows[row].fixes.iter().enumerate() {
                if fix.applicability != Applicability::Maybe || fix.verified.is_some() {
                    continue;
                }
                if budget.probes == 0 || (budget.obsolete)() {
                    break 'rows;
                }
                let Some(request) = sources.edited(base, fix) else {
                    continue;
                };
                budget.probes -= 1;
                let _probe = crate::meter::trace::span("fix probe");
                let overlay = store.overlay();
                let checked = working_sets::probe(|| {
                    input_watch::without(|| {
                        published::catch_io(|| {
                            self.check_inner::<false>(
                                request,
                                &mut Meter::new(false),
                                None,
                                product.authority_report,
                                &[],
                                None,
                                CheckReuse::Probe {
                                    store: overlay.clone(),
                                    prepared: product.prepared_image,
                                    parse,
                                },
                            )?
                            .product()
                        })
                    })
                });
                if overlay.overlay_damaged() || (budget.obsolete)() {
                    continue;
                }
                let product = match &checked {
                    Ok(product) => product.as_ref(),
                    Err(error) => match rejected(error) {
                        Some(refusal) if !refusal.product.authority_violations().is_empty() => {
                            refusal.product.as_ref()
                        }
                        _ => continue,
                    },
                };
                if product.comptime_resource_stop
                    || product
                        .image
                        .as_ref()
                        .is_some_and(|image| image.probe_damaged())
                {
                    continue;
                }
                if let Ok(after) = diagnostic_rows(product, false) {
                    let verdict = apply::verdict(rows, &after, &rows[row], fix);
                    verified.push((row, index, verdict));
                }
            }
        }
        if !(budget.obsolete)() {
            for (row, index, verdict) in verified {
                rows[row].fixes[index].verified = Some(verdict);
            }
        }
        Ok(())
    }
}

type File = (usize, usize);

struct Sources<'a>(BTreeMap<String, Option<(File, &'a [u8])>>);

impl<'a> Sources<'a> {
    fn new(base: &'a CheckRequest) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        for (i, package) in base.inputs.packages.iter().enumerate() {
            for (j, source) in package.sources.iter().enumerate() {
                let Some(capture) = &source.captured else {
                    return Err(io::Error::other(
                        "fix verification requires captured sources",
                    ));
                };
                let module = ModulePath {
                    package: package.package.clone(),
                    modules: source.modules.clone(),
                };
                let name = source_name(source.name(base.manifest.as_deref())?.as_deref(), &module);
                files
                    .entry(name)
                    .and_modify(|file| *file = None)
                    .or_insert(Some(((i, j), capture.bytes.as_ref())));
            }
        }
        Ok(Self(files))
    }

    fn edited(&self, base: &CheckRequest, fix: &Fix) -> Option<CheckRequest> {
        let files = apply::resolve(fix, |module| {
            self.0
                .get(module)
                .copied()
                .flatten()
                .ok_or(apply::Reason::Unavailable)
        })
        .ok()?;
        if files.is_empty() {
            return None;
        }
        let mut request = base.clone();
        for ((package, file), edits) in files {
            let capture = request.inputs.packages[package].sources[file]
                .captured
                .as_mut()?;
            capture.bytes = apply::splice(&capture.bytes, &edits).into();
        }
        Some(request)
    }
}
