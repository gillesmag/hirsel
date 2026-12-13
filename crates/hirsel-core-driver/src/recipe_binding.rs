//! Bind recipe units' diagnostic sites to the current source map.

use super::{Hits, Unit, UnitModule};
use crate::native::{Module, NativeStop, key};
use crate::source_delta::{FilePoints, Point};
use hirsel_core_ids::{ContentHash, DefPath};
use hirsel_core_ir::{
    Identity, ItemId,
    normal::{Annex, Site},
    release_recipe::SourceRow,
    source::SourceMap,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

fn site_item(site: &Site) -> DefPath {
    crate::source_delta::site_item(&site.file, site.line, site.column)
}

/// The digest of a recipe's source bindings: the std's points, which are all
/// it gives the source map ([`bind_annexes`]), each body's and annex's hash,
/// and the recipe's source rows, which give its files' digests. Not the std's
/// key, which names the libLLVM file that lowered it: that file differs by
/// host, and this digest reaches the executable's source note
/// (docs/building.md, "Compiler identity").
pub(super) fn source_bindings<'a>(
    std: Option<&super::super::std_release::StdSide>,
    bodies: impl Iterator<Item = &'a [u8]>,
    files: &[SourceRow],
) -> Result<ContentHash, NativeStop> {
    let points = std
        .map(|std| key("hirsel.recipe-std-points.v1", &std.points))
        .transpose()?;
    let rows = key(
        "hirsel.recipe-source-rows.v1",
        &files
            .iter()
            .map(|row| (&*row.path, row.digest))
            .collect::<Vec<_>>(),
    )?;
    let mut parts: Vec<&[u8]> = points.iter().map(|p| &p.0[..]).collect();
    parts.push(&rows.0);
    parts.extend(bodies.map(|body| &body[..]));
    Ok(ContentHash::of_parts(
        "hirsel.recipe-source-bindings.v3",
        parts,
    ))
}

/// The source rows of `map`'s files, in path order.
pub(in crate::native) fn source_rows(map: &SourceMap) -> Result<Vec<SourceRow>, NativeStop> {
    let mut rows: Vec<SourceRow> = map
        .files
        .iter()
        .map(|file| SourceRow {
            path: Arc::from(file.path.as_str()),
            digest: file.digest,
        })
        .collect();
    rows.sort_unstable();
    rows.dedup();
    if rows.windows(2).any(|pair| pair[0].path == pair[1].path) {
        return Err(NativeStop::Entry(
            "conflicting contents for a source file".into(),
        ));
    }
    Ok(rows)
}

/// The anchor of `site` in a unit whose source items are `items`, adding its
/// item on first sight: the unit's own with a unit `symbol`, else the site's.
/// Keyed by the borrowed site, so each distinct site builds its DefPath once.
fn anchor<'a>(
    seen: &mut HashMap<(&'a str, u32, u32), ItemId>,
    added: &mut Vec<(ItemId, &'a Site)>,
    items: &mut Vec<DefPath>,
    unit: Option<&str>,
    site: Option<&'a Site>,
) -> Option<hirsel_core_ir::Anchor> {
    let site = site?;
    let index = *seen
        .entry((site.file.as_ref(), site.line, site.column))
        .or_insert_with(|| {
            let index = ItemId(items.len() as u32);
            items.push(match unit {
                Some(unit) => unit_item(unit, index),
                None => site_item(site),
            });
            added.push((index, site));
            index
        });
    Some(hirsel_core_ir::Anchor {
        item: index,
        start: 0,
        end: 0,
    })
}

/// Bind each unit's annex sites to source items, and the source map of every
/// site the units, `memos` and `extra` (a separately lowered std's sites)
/// name, with each file's digest its row in `files` (the recipe's), and with
/// each relocated unit's and memo's own items bound as their sites. Also each relocated unit's binding as its memo keeps it ([`Memo`]).
/// A memo's sites and items enter the map as its unit's binding gave them;
/// its module is bound only if it is decoded ([`Publication::memo_module`]).
/// With `remember` (the key of `extra`'s std, if any) a relocated map is
/// keyed by what it is a function of, and a resident compiler remembers it.
pub(in crate::native) fn bind_annexes(
    units: &mut BTreeMap<Identity, Unit>,
    memos: &Hits,
    extra: &FilePoints,
    files: &[SourceRow],
    relocate: bool,
    remember: Option<Option<ContentHash>>,
) -> Result<Bindings, NativeStop> {
    if !relocate && !memos.is_empty() {
        return Err(NativeStop::Entry(
            "unit memos bind only relocated units".into(),
        ));
    }
    let mut bound = BTreeMap::new();
    for (identity, unit) in units.iter_mut() {
        // Cached objects reference a unit's local site numbers. The final link
        // binds those symbols to the current recipe's absolute positions.
        match &mut unit.module {
            UnitModule::Decoded(module) => {
                let symbol = relocate.then(|| hirsel_core_ir::symbol(identity.digest()));
                let added = bind_module(module, &unit.annex, symbol.as_deref());
                if relocate {
                    bound.insert(identity.clone(), Bound::of(&unit.annex, Some(added)));
                }
            }
            UnitModule::Encoded(..) | UnitModule::Admitted(_) => {
                debug_assert!(relocate);
                bound.insert(identity.clone(), Bound::of(&unit.annex, None));
            }
        }
    }
    // A unit's sites and items are its binding's; a memo's are its stored
    // body's and annex's.
    let key = remember
        .filter(|_| relocate)
        .map(|std| {
            let prepared: Vec<_> = bound
                .iter()
                .map(|(identity, bound)| (identity, &bound.points, &bound.anchored))
                .collect();
            let remembered: Vec<_> = memos
                .iter()
                .map(|(identity, (_, memo))| (identity, memo.body.0, memo.annex.0))
                .collect();
            let rows: Vec<_> = files.iter().map(|row| (&*row.path, row.digest)).collect();
            key(
                "hirsel.recipe-source-map.v2",
                &(std, prepared, remembered, rows),
            )
        })
        .transpose()?;
    let prepare = || {
        source_plan(
            units
                .values()
                .flat_map(|unit| unit.annex.sites())
                .map(|s| (s.file.as_ref(), s.line, s.column)),
            files,
            &bound,
            memos,
            extra,
        )
    };
    let (sources, made) = if key.is_some() && crate::working_sets::serving() {
        let contributions: Vec<_> = bound
            .iter()
            .map(|(identity, bound)| (identity, None, &bound.points, &bound.anchored))
            .chain(memos.iter().map(|(identity, (_, memo))| {
                let of = Some((memo.body.0, memo.annex.0));
                (identity, of, &memo.points, &memo.anchored)
            }))
            .map(
                |(identity, of, points, anchored)| crate::source_delta::Contribution {
                    symbol: hirsel_core_ir::symbol(identity.digest()),
                    of,
                    points,
                    anchored,
                },
            )
            .collect();
        let (sources, made) = crate::source_delta::map(
            key,
            remember.flatten(),
            extra,
            files,
            &contributions,
            || Ok::<_, NativeStop>(prepare()?.finish()),
        )?;
        (Sources::Ready(sources), made)
    } else {
        (
            Sources::Pending(prepare()?),
            crate::source_delta::Made::Full,
        )
    };
    Ok(Bindings {
        sources,
        key,
        rebased: made == crate::source_delta::Made::Rebased,
        bound,
    })
}

/// Source bindings of the unrelocated std, in unit order, whose files'
/// digests are `files`.
pub(in crate::native) fn std_sources(
    annexes: &[Arc<Annex>],
    files: &[SourceRow],
) -> Result<SourceMap, NativeStop> {
    Ok(source_plan(
        annexes
            .iter()
            .flat_map(|annex| annex.sites())
            .map(|site| (site.file.as_ref(), site.line, site.column)),
        files,
        std::iter::empty(),
        &BTreeMap::new(),
        &FilePoints::new(),
    )?
    .finish())
}

/// Assemble the source map after emitting and releasing the projected bodies,
/// whose files' digests are `files`.
pub(super) fn projected_sources<'a>(
    bound: impl Iterator<Item = (&'a Identity, &'a Bound)> + Clone,
    files: &[SourceRow],
) -> Result<SourceMap, NativeStop> {
    let points = bound
        .clone()
        .flat_map(|(_, row)| row.points.iter())
        .map(|(file, line, column)| (file.as_str(), *line, *column));
    Ok(source_plan(points, files, bound, &BTreeMap::new(), &BTreeMap::new())?.finish())
}

/// The map of `bound`'s sites, for their positions only: an annex resolved
/// through it names each site's file, line and column, never a digest, so
/// its files carry none.
pub(super) fn projected_positions(
    bound: &BTreeMap<Identity, Arc<Bound>>,
) -> Result<SourceMap, NativeStop> {
    let files: BTreeSet<&str> = bound
        .values()
        .flat_map(|row| row.points.iter())
        .map(|(file, ..)| file.as_str())
        .collect();
    let rows: Vec<_> = files
        .into_iter()
        .map(|file| SourceRow {
            path: Arc::from(file),
            digest: ContentHash::default(),
        })
        .collect();
    projected_sources(bound.iter().map(|(id, row)| (id, &**row)), &rows)
}

/// A program's bound source map, and its key when it is remembered
/// ([`bind_annexes`]); and each relocated unit's binding.
pub(in crate::native) struct Bindings {
    pub(in crate::native) sources: Sources,
    pub(super) key: Option<ContentHash>,
    /// Whether a resident compiler rebased its last map to make `sources`.
    pub(super) rebased: bool,
    pub(super) bound: BTreeMap<Identity, Bound>,
}

pub(in crate::native) enum Sources {
    Ready(Arc<SourceMap>),
    Pending(crate::source_delta::SourcePlan),
}

impl Sources {
    pub(in crate::native) fn debug(&self) -> &dyn hirsel_native_link::native_debug::SourceBindings {
        match self {
            Self::Ready(sources) => sources.as_ref(),
            Self::Pending(plan) => plan,
        }
    }

    pub(in crate::native) fn runtime<B: AsRef<[u8]>>(
        &self,
        key: Option<ContentHash>,
        members: &[(ContentHash, u64)],
        read: impl FnMut(usize) -> std::io::Result<B>,
    ) -> std::io::Result<(Arc<SourceMap>, crate::native_entry::RuntimeUses)> {
        match self {
            Self::Ready(map) => {
                crate::native_entry::runtime_sources_checked(map, key, members, read)
            }
            Self::Pending(plan) => {
                crate::native_entry::runtime_sources_planned(plan, key, members, read)
            }
        }
    }

    pub(in crate::native) fn finish(self) -> Arc<SourceMap> {
        match self {
            Self::Ready(sources) => sources,
            Self::Pending(plan) => Arc::new(plan.finish()),
        }
    }
}

/// The source map of every site `units`, `memos` and `extra` name, with the
/// items of each unit's binding in `bound` and of each memo bound as their
/// sites. A file's digest is its row in `files`, or `extra`'s; a site whose
/// file has neither is refused.
fn source_plan<'a, 'b>(
    sites: impl Iterator<Item = (&'a str, u32, u32)>,
    files: &[SourceRow],
    bound: impl IntoIterator<Item = (&'b Identity, &'b Bound)>,
    memos: &Hits,
    extra: &FilePoints,
) -> Result<crate::source_delta::SourcePlan, NativeStop> {
    let mut points = BTreeMap::new();
    for (file, (digest, at)) in extra {
        points.insert(
            file.clone(),
            (*digest, at.iter().copied().collect::<BTreeSet<_>>()),
        );
    }
    for (file, (digest, _)) in &points {
        if crate::source_delta::file_digest(files, file).is_some_and(|row| row != *digest) {
            return Err(NativeStop::Entry(format!(
                "conflicting contents for source {file}"
            )));
        }
    }
    let mut add = |file: &str, at: (u32, u32)| {
        match points.get_mut(file) {
            Some((_, points)) => {
                points.insert(at);
            }
            None => {
                let digest = crate::source_delta::file_digest(files, file).ok_or_else(|| {
                    NativeStop::Entry(format!("no source row for an annex site's file {file}"))
                })?;
                points.insert(file.to_owned(), (digest, BTreeSet::from([at])));
            }
        }
        Ok::<_, NativeStop>(())
    };
    for (file, line, column) in sites {
        add(file, (line, column))?;
    }
    for (_, memo) in memos.values() {
        for (file, line, column) in &memo.points {
            add(file, (*line, *column))?;
        }
    }
    let bindings = bound
        .into_iter()
        .map(|(identity, bound)| (identity, &bound.points[..], &bound.anchored[..]))
        .chain(
            memos
                .iter()
                .map(|(identity, (_, memo))| (identity, &memo.points[..], &memo.anchored[..])),
        )
        .map(|(identity, points, anchored)| {
            (hirsel_core_ir::symbol(identity.digest()), points, anchored)
        });
    crate::source_delta::prepare(points, bindings).map_err(NativeStop::Entry)
}

/// The source item of a relocated unit's item `index`, named by the unit's
/// `symbol`.
fn unit_item(symbol: &str, index: ItemId) -> DefPath {
    crate::source_delta::unit_item(symbol, index.0.to_string())
}

/// Anchor `module`'s sites to source items and apply its annex's hints; with
/// a unit `symbol`, each site's item is the unit's own. The items added, by
/// index, with their sites.
pub(super) fn bind_module<'a>(
    module: &mut Module,
    annex: &'a Annex,
    symbol: Option<&str>,
) -> Vec<(ItemId, &'a Site)> {
    let mut items = HashMap::new();
    let mut added = Vec::new();
    for (function, hints) in module.functions.iter_mut().zip(&annex.0) {
        let (Some(body), Some(hints)) = (function.body.as_mut(), hints) else {
            continue;
        };
        for (at, site) in body.inst_anchors.iter_mut().zip(&hints.instructions) {
            *at = anchor(
                &mut items,
                &mut added,
                &mut module.items,
                symbol,
                site.as_ref(),
            );
        }
        for ((block, site), &decision) in body
            .blocks
            .iter_mut()
            .zip(&hints.terminators)
            .zip(&hints.decisions)
        {
            block.decision = decision;
            block.anchor = anchor(
                &mut items,
                &mut added,
                &mut module.items,
                symbol,
                site.as_ref(),
            );
        }
        for (call, &cold) in body.calls.iter_mut().zip(&hints.cold_calls) {
            call.cold = cold;
        }
        for (edge, &cold) in body.edges.iter_mut().zip(&hints.cold_edges) {
            edge.cold = cold;
        }
        body.callable_parameters = hints
            .callable_parameters
            .iter()
            .copied()
            .map(hirsel_core_ir::ValueId)
            .collect();
    }
    added
}

/// What a relocated unit's object takes from its annex: the hints, and which
/// anchors share a site. Files, positions and file contents reach only the
/// recipe's source map, so an edit elsewhere in a file keeps the object.
pub(super) fn emission_shape(annex: &Annex) -> Result<ContentHash, NativeStop> {
    fn ordinals<'a>(
        seen: &mut HashMap<(&'a str, u32, u32), u32>,
        sites: &'a [Option<Site>],
    ) -> Vec<Option<u32>> {
        let mut out = Vec::with_capacity(sites.len());
        for site in sites {
            out.push(site.as_ref().map(|site| {
                let next = seen.len() as u32;
                *seen
                    .entry((site.file.as_ref(), site.line, site.column))
                    .or_insert(next)
            }));
        }
        out
    }
    let mut seen = HashMap::new();
    let mut functions = Vec::with_capacity(annex.0.len());
    for function in &annex.0 {
        functions.push(match function {
            Some(f) => {
                let instructions = ordinals(&mut seen, &f.instructions);
                let terminators = ordinals(&mut seen, &f.terminators);
                Some((
                    instructions,
                    terminators,
                    &f.decisions,
                    &f.cold_calls,
                    &f.cold_edges,
                    &f.callable_parameters,
                ))
            }
            None => None,
        });
    }
    Ok(key("hirsel.place-annex-shape.v1", &functions)?)
}

/// A prepared unit's binding as its memo keeps it.
#[derive(PartialEq)]
pub(in crate::native) struct Bound {
    pub(super) points: Vec<Point>,
    pub(super) anchored: Vec<(u32, u32)>,
}

impl Bound {
    pub(super) fn of(annex: &Annex, added: Option<Vec<(ItemId, &Site)>>) -> Self {
        let mut index = HashMap::new();
        let mut points = Vec::new();
        for site in annex.sites() {
            index
                .entry((site.file.as_ref(), site.line, site.column))
                .or_insert_with(|| {
                    points.push((site.file.to_string(), site.line, site.column));
                    points.len() as u32 - 1
                });
        }
        let anchored = match added {
            Some(added) => added
                .into_iter()
                .map(|(item, site)| (item.0, index[&(site.file.as_ref(), site.line, site.column)]))
                .collect(),
            // A normal body has no source items. Binding adds one per distinct
            // site in annex order, the same order as `points`.
            None => (0..points.len() as u32).map(|site| (site, site)).collect(),
        };
        Self { points, anchored }
    }

    /// This binding with the sites of `annex`, whose emission shape is the
    /// same: the items keep their site ordinals.
    pub(super) fn at(&self, annex: &Annex) -> Self {
        Self::with(annex, self.anchored.clone())
    }

    /// The binding whose added items are `anchored`, at the sites of `annex`.
    pub(super) fn with(annex: &Annex, anchored: Vec<(u32, u32)>) -> Self {
        Self {
            points: Self::of(annex, None).points,
            anchored,
        }
    }
}
