//! A recipe's source map, and a resident compiler's rebase of it after an
//! edit.
//!
//! The map is the union of its contributors' sites: each relocated unit's
//! binding, each unit memo's, and a separately lowered std's points. A site
//! is a source item named by its file, line and column, numbered by its rank
//! among its file's sites; a contributor's anchored items are named by its
//! unit and bound to their site's rank. An edit changes only the
//! contributors whose sites it moves. A resident compiler keeps each
//! contributor's sites by file, renumbers only the files whose sites
//! changed, and rebinds only the items in them. The rebased map equals the
//! full build's, item for item.
//!
//! A [`Transition`] names what a rebase changed, so the site filter and the
//! debug positions remembered for the previous map carry over to this one.

use hirsel_core_ids::{ContentHash, DefPath, ItemPath, PackageId};
use hirsel_core_ir::release_recipe::SourceRow;
use hirsel_core_ir::source::{ItemSource, SourceFile, SourceMap};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// A site: its file, line and column. Its file's digest is the recipe's
/// source row for that file, not the site's.
pub(crate) type Point = (String, u32, u32);
pub(crate) type FilePoints = BTreeMap<String, (ContentHash, Vec<(u32, u32)>)>;

pub(crate) fn file_digest(files: &[SourceRow], file: &str) -> Option<ContentHash> {
    files
        .binary_search_by(|row| (*row.path).cmp(file))
        .ok()
        .map(|index| files[index].digest)
}

pub(crate) fn extend_file_points(output: &mut FilePoints, map: SourceMap) -> Result<(), String> {
    let mut points = map.points;
    for file in map.files {
        let sites = points
            .remove(&file.path)
            .expect("source map has file positions");
        let (digest, record_sites) = output
            .entry(file.path)
            .or_insert_with(|| (file.digest, Vec::new()));
        if *digest != file.digest {
            return Err("conflicting contents in std source bindings".into());
        }
        record_sites.extend(sites);
    }
    Ok(())
}

pub(crate) fn site_item(file: &str, line: u32, column: u32) -> DefPath {
    source_item(vec![file.to_owned()], format!("{line}_{column}"))
}

pub(crate) fn unit_item(symbol: &str, name: String) -> DefPath {
    source_item(vec!["unit".into(), symbol.into()], name)
}

fn source_item(modules: Vec<String>, name: String) -> DefPath {
    DefPath::from(ItemPath {
        package: PackageId {
            name: "source".into(),
            version: "1".into(),
        },
        modules,
        name,
    })
}

pub(crate) struct Contribution<'a> {
    pub(crate) symbol: String,
    pub(crate) of: Option<(ContentHash, ContentHash)>,
    pub(crate) points: &'a [Point],
    pub(crate) anchored: &'a [(u32, u32)],
}

pub(crate) struct SourcePlan {
    files: Vec<SourceFile>,
    points: BTreeMap<String, Vec<(u32, u32)>>,
    anchors: BTreeMap<String, Vec<(u32, ItemSource)>>,
}

/// Assign files and positions in the source map's exact order. The plan holds
/// the same bindings while the compiler emits, and resolves their names at link.
pub(crate) fn prepare<'a>(
    points: BTreeMap<String, (ContentHash, BTreeSet<(u32, u32)>)>,
    bindings: impl Iterator<Item = (String, &'a [Point], &'a [(u32, u32)])>,
) -> Result<SourcePlan, String> {
    let mut plan = SourcePlan {
        files: Vec::with_capacity(points.len()),
        points: BTreeMap::new(),
        anchors: BTreeMap::new(),
    };
    for (path, (digest, points)) in points {
        u32::try_from(plan.files.len()).map_err(|_| "source file table exceeds u32".to_owned())?;
        if let Some(last) = points.len().checked_sub(1) {
            u32::try_from(last).map_err(|_| "source position table exceeds u32".to_owned())?;
        }
        plan.files.push(SourceFile {
            path: path.clone(),
            digest,
            text: String::new(),
        });
        plan.points.insert(path, points.into_iter().collect());
    }
    let files: HashMap<_, _> = plan
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| (file.path.as_str(), (index as u32, &plan.points[&file.path])))
        .collect();
    for (symbol, sites, anchored) in bindings {
        if anchored.is_empty() {
            continue;
        }
        let rows = plan.anchors.entry(symbol).or_default();
        for &(index, point) in anchored {
            let (file, line, column) = &sites[point as usize];
            let (file, points) = files[file.as_str()];
            let file_offset = points
                .binary_search(&(*line, *column))
                .expect("the unit's points were added to the source map");
            rows.push((
                index,
                ItemSource {
                    file,
                    file_offset: file_offset as u32,
                },
            ));
        }
    }
    for rows in plan.anchors.values_mut() {
        rows.sort_by_key(|&(index, _)| index);
    }
    Ok(plan)
}

impl SourcePlan {
    pub(crate) fn has_items(&self) -> bool {
        !self.anchors.is_empty() || self.points.values().any(|points| !points.is_empty())
    }

    pub(crate) fn finish(self) -> SourceMap {
        let items = self.items(|_| true);
        SourceMap {
            files: self.files,
            points: self.points,
            items,
        }
    }

    pub(crate) fn project(&self, keep: impl Fn(&DefPath) -> bool) -> SourceMap {
        SourceMap {
            files: self.files.clone(),
            points: self.points.clone(),
            items: self.items(keep),
        }
    }

    fn items(&self, keep: impl Fn(&DefPath) -> bool) -> BTreeMap<DefPath, ItemSource> {
        let mut items = BTreeMap::new();
        for (file, source) in self.files.iter().enumerate() {
            for (file_offset, &(line, column)) in self.points[&source.path].iter().enumerate() {
                let item = site_item(&source.path, line, column);
                if keep(&item) {
                    items.insert(
                        item,
                        ItemSource {
                            file: file as u32,
                            file_offset: file_offset as u32,
                        },
                    );
                }
            }
        }
        for (owner, rows) in &self.anchors {
            let keep_unit = keep(&source_item(vec!["unit".into()], owner.clone()));
            for &(index, at) in rows {
                let item = unit_item(owner, index.to_string());
                if keep_unit || keep(&item) {
                    items.insert(item, at);
                }
            }
        }
        crate::meter::trace::count("source items retained", items.len() as u64);
        items
    }
}

/// The plan as the source bindings a debug map reads.
impl SourcePlan {
    pub(crate) fn files(&self) -> &[SourceFile] {
        &self.files
    }

    pub(crate) fn points(&self, file: &str) -> Option<&[(u32, u32)]> {
        self.points.get(file).map(Vec::as_slice)
    }

    pub(crate) fn item(&self, item: &DefPath) -> Option<ItemSource> {
        let item = &item.0;
        if item.package.name != "source" || item.package.version != "1" {
            return None;
        }
        let decimal = |name: &str| {
            if matches!(name.as_bytes(), [b'0', _, ..]) || !name.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            name.parse::<u32>().ok()
        };
        match item.modules.as_slice() {
            [file] => {
                let (line, column) = item.name.split_once('_')?;
                let file_index = self.files.binary_search_by(|row| row.path.cmp(file)).ok()?;
                let file_offset = self.points[file]
                    .binary_search(&(decimal(line)?, decimal(column)?))
                    .ok()?;
                Some(ItemSource {
                    file: file_index as u32,
                    file_offset: file_offset as u32,
                })
            }
            [unit, owner] if unit == "unit" => {
                let index = decimal(&item.name)?;
                let rows = self.anchors.get(owner)?;
                let past = rows.partition_point(|&(row, _)| row <= index);
                let &(row, binding) = rows.get(past.checked_sub(1)?)?;
                (row == index).then_some(binding)
            }
            _ => None,
        }
    }
}

pub(crate) struct Transition {
    pub(crate) from: ContentHash,
    pub(crate) to: ContentHash,
    touched: HashSet<String>,
    touched_index: Vec<bool>,
    changed: HashSet<String>,
    pub(crate) removed: Vec<DefPath>,
    pub(crate) bound: Vec<DefPath>,
}

impl Transition {
    pub(crate) fn keeps(&self, uses: &Uses) -> bool {
        !uses.opaque
            && !uses
                .files
                .iter()
                .any(|&file| self.touched_index[file as usize])
            && !uses.paths.iter().any(|path| self.touched.contains(path))
            && !uses
                .symbols
                .iter()
                .any(|symbol| self.changed.contains(symbol))
    }
}

/// What lookups in a source map read: the files their positions landed in,
/// and the bindings of the items they looked up, as the contributors and
/// site files that make those bindings. An item that is neither a unit's nor
/// a site's is opaque: no rebase keeps it.
#[derive(Default)]
pub(crate) struct Uses {
    files: BTreeSet<u32>,
    paths: BTreeSet<String>,
    symbols: BTreeSet<String>,
    opaque: bool,
}

impl Uses {
    pub(crate) fn landed(&mut self, file: u32) {
        self.files.insert(file);
    }
    pub(crate) fn looked_up(&mut self, item: &DefPath) {
        let path = &item.0;
        if path.package.name != "source" || path.package.version != "1" {
            self.opaque = true;
            return;
        }
        match path.modules.as_slice() {
            [unit, symbol] if unit == "unit" => {
                if !self.symbols.contains(symbol) {
                    self.symbols.insert(symbol.clone());
                }
            }
            [file] => {
                if !self.paths.contains(file) {
                    self.paths.insert(file.clone());
                }
            }
            _ => self.opaque = true,
        }
    }
    pub(crate) fn extend(&mut self, other: &Uses) {
        self.files.extend(&other.files);
        self.paths.extend(other.paths.iter().cloned());
        self.symbols.extend(other.symbols.iter().cloned());
        self.opaque |= other.opaque;
    }
}

struct Held {
    of: Option<(ContentHash, ContentHash)>,
    points: Vec<Point>,
    anchored: Vec<(u32, u32)>,
    files: BTreeMap<String, Vec<(u32, u32)>>,
}

impl Held {
    fn of(contribution: &Contribution<'_>) -> Self {
        let mut files = BTreeMap::<String, Vec<(u32, u32)>>::new();
        for (file, line, column) in contribution.points {
            files
                .entry(file.clone())
                .or_default()
                .push((*line, *column));
        }
        for points in files.values_mut() {
            points.sort_unstable();
            points.dedup();
        }
        Self {
            of: contribution.of,
            points: contribution.points.to_vec(),
            anchored: contribution.anchored.to_vec(),
            files,
        }
    }
    fn holds(&self, contribution: &Contribution<'_>) -> bool {
        match (self.of, contribution.of) {
            (Some(held), Some(now)) => held == now,
            _ => self.points == contribution.points && self.anchored == contribution.anchored,
        }
    }
}

pub(crate) struct State {
    key: ContentHash,
    std: Option<ContentHash>,
    map: Arc<SourceMap>,
    extra: FilePoints,
    held: HashMap<String, Held>,
    by_file: HashMap<String, HashSet<String>>,
    transition: Option<Arc<Transition>>,
}

impl State {
    /// The state of `map`, keyed `key`, made from `contributions` over the
    /// std keyed `std` and its points `extra`; none if two contributions
    /// name the same unit, whose later binding a rebase cannot order.
    pub(crate) fn new(
        key: ContentHash,
        std: Option<ContentHash>,
        extra: &FilePoints,
        contributions: &[Contribution<'_>],
        map: Arc<SourceMap>,
    ) -> Option<Self> {
        let mut held = HashMap::with_capacity(contributions.len());
        let mut by_file = HashMap::<String, HashSet<String>>::new();
        for contribution in contributions {
            let contributor = Held::of(contribution);
            for file in contributor.files.keys() {
                by_file
                    .entry(file.clone())
                    .or_default()
                    .insert(contribution.symbol.clone());
            }
            if held
                .insert(contribution.symbol.clone(), contributor)
                .is_some()
            {
                return None;
            }
        }
        Some(Self {
            key,
            std,
            map,
            extra: extra.clone(),
            held,
            by_file,
            transition: None,
        })
    }

    pub(crate) fn map(&self) -> &Arc<SourceMap> {
        &self.map
    }

    /// Rebase this state's map onto `contributions`, the map keyed `key`,
    /// whose files' digests are `files` (and the std's). None, with this
    /// state unchanged, when the files would change (a file comes or goes,
    /// and every later file's index with it), a file has no digest or two,
    /// or two contributions name the same unit.
    pub(crate) fn rebase(
        &mut self,
        key: ContentHash,
        files: &[SourceRow],
        contributions: &[Contribution<'_>],
    ) -> Option<()> {
        let mut now = HashMap::with_capacity(contributions.len());
        for contribution in contributions {
            if now
                .insert(contribution.symbol.as_str(), contribution)
                .is_some()
            {
                return None;
            }
        }
        let mut fresh = HashMap::new();
        for contribution in contributions {
            if !self
                .held
                .get(&contribution.symbol)
                .is_some_and(|held| held.holds(contribution))
            {
                fresh.insert(contribution.symbol.clone(), Held::of(contribution));
            }
        }
        let gone: Vec<String> = self
            .held
            .keys()
            .filter(|symbol| !now.contains_key(symbol.as_str()))
            .cloned()
            .collect();
        let changed: HashSet<String> = fresh.keys().chain(&gone).cloned().collect();
        let none = BTreeMap::new();
        let mut touched = BTreeSet::new();
        for symbol in &changed {
            let old = self.held.get(symbol).map_or(&none, |held| &held.files);
            let new = fresh.get(symbol).map_or(&none, |held| &held.files);
            for (file, points) in old.iter().chain(new) {
                if old.get(file) != Some(points) || new.get(file) != Some(points) {
                    touched.insert(file.clone());
                }
            }
        }
        let mut renumbered = Vec::with_capacity(touched.len());
        for file in &touched {
            if !self.map.points.contains_key(file) {
                return None;
            }
            let mut contributors = self.by_file.get(file).cloned().unwrap_or_default();
            for symbol in &changed {
                if fresh
                    .get(symbol)
                    .is_some_and(|held| held.files.contains_key(file))
                {
                    contributors.insert(symbol.clone());
                } else {
                    contributors.remove(symbol);
                }
            }
            let mut points = BTreeSet::new();
            if let Some((_, extra)) = self.extra.get(file) {
                points.extend(extra.iter().copied());
            }
            for symbol in &contributors {
                let held = fresh.get(symbol).or_else(|| self.held.get(symbol))?;
                points.extend(held.files.get(file)?.iter().copied());
            }
            if points.is_empty() {
                return None;
            }
            let points: Vec<_> = points.into_iter().collect();
            if points.len() > u32::MAX as usize {
                return None;
            }
            renumbered.push((file.clone(), points, contributors));
        }
        let mut digests = Vec::with_capacity(self.map.files.len());
        for file in &self.map.files {
            let row = file_digest(files, &file.path);
            let std = self.extra.get(&file.path).map(|(digest, _)| *digest);
            digests.push(match (row, std) {
                (Some(row), Some(std)) if row != std => return None,
                (Some(digest), _) | (None, Some(digest)) => digest,
                (None, None) => return None,
            });
        }
        // Nothing below refuses: the state changes as a whole.
        let index: HashMap<String, u32> = self
            .map
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.path.clone(), index as u32))
            .collect();
        let map = Arc::make_mut(&mut self.map);
        let mut removed = Vec::new();
        let mut bound = Vec::new();
        let mut bind = |map: &mut SourceMap, item: DefPath, at: ItemSource| {
            if map.items.get(&item) != Some(&at) {
                map.items.insert(item.clone(), at);
                bound.push(item);
            }
        };
        for (file, digest) in map.files.iter_mut().zip(digests) {
            file.digest = digest;
        }
        for (file, points, _) in &renumbered {
            let old = std::mem::replace(
                map.points.get_mut(file).expect("a touched file is mapped"),
                points.clone(),
            );
            for &(line, column) in &old {
                if points.binary_search(&(line, column)).is_err() {
                    let item = site_item(file, line, column);
                    map.items.remove(&item);
                    removed.push(item);
                }
            }
            for (rank, &(line, column)) in points.iter().enumerate() {
                let at = ItemSource {
                    file: index[file],
                    file_offset: rank as u32,
                };
                bind(map, site_item(file, line, column), at);
            }
        }
        let site = |map: &SourceMap, (file, line, column): &Point| ItemSource {
            file: index[file],
            file_offset: map.points[file]
                .binary_search(&(*line, *column))
                .expect("the unit's points were added to the source map")
                as u32,
        };
        for symbol in &changed {
            let mut kept = HashSet::new();
            if let Some(held) = fresh.get(symbol) {
                for &(item, point) in &held.anchored {
                    kept.insert(item);
                    let at = site(map, &held.points[point as usize]);
                    bind(map, unit_item(symbol, item.to_string()), at);
                }
            }
            for &(item, _) in self.held.get(symbol).map_or(&[][..], |held| &held.anchored) {
                if !kept.contains(&item) {
                    let item = unit_item(symbol, item.to_string());
                    map.items.remove(&item);
                    removed.push(item);
                }
            }
        }
        for (file, _, contributors) in &renumbered {
            for symbol in contributors.iter().filter(|s| !changed.contains(*s)) {
                let held = &self.held[symbol];
                for &(item, point) in &held.anchored {
                    let point = &held.points[point as usize];
                    if point.0 == *file {
                        let at = site(map, point);
                        bind(map, unit_item(symbol, item.to_string()), at);
                    }
                }
            }
        }
        let mut touched_index = vec![false; map.files.len()];
        for (file, _, contributors) in renumbered {
            touched_index[index[&file] as usize] = true;
            self.by_file.insert(file, contributors);
        }
        for symbol in &gone {
            self.held.remove(symbol);
        }
        self.held.extend(fresh);
        self.transition = Some(Arc::new(Transition {
            from: self.key,
            to: key,
            touched: touched.into_iter().collect(),
            touched_index,
            changed,
            removed,
            bound,
        }));
        self.key = key;
        Some(())
    }
}

pub(super) static STATE: crate::working_sets::WorkingMemo<(), Arc<Mutex<Option<State>>>> =
    crate::working_sets::WorkingMemo::new().shed(crate::working_sets::Shed::FRONTEND_AND_RECIPES);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Made {
    Full,
    Remembered,
    Rebased,
}

pub(crate) fn map<E>(
    key: Option<ContentHash>,
    std: Option<ContentHash>,
    extra: &FilePoints,
    files: &[SourceRow],
    contributions: &[Contribution<'_>],
    full: impl FnOnce() -> Result<SourceMap, E>,
) -> Result<(Arc<SourceMap>, Made), E> {
    let Some(key) = key.filter(|_| crate::working_sets::serving()) else {
        return Ok((Arc::new(full()?), Made::Full));
    };
    let slot = STATE.previous_or_default();
    let mut slot = slot.lock().unwrap();
    if let Some(state) = slot.as_mut().filter(|state| state.std == std) {
        if state.key == key {
            return Ok((Arc::clone(state.map()), Made::Remembered));
        }
        if state.rebase(key, files, contributions).is_some() {
            return Ok((Arc::clone(state.map()), Made::Rebased));
        }
    }
    *slot = None;
    let map = Arc::new(full()?);
    *slot = State::new(key, std, extra, contributions, Arc::clone(&map));
    Ok((map, Made::Full))
}

pub(crate) fn transition(to: ContentHash) -> Option<Arc<Transition>> {
    let slot = STATE.previous()?;
    let slot = slot.lock().unwrap();
    let transition = slot.as_ref()?.transition.as_ref()?;
    (transition.to == to).then(|| Arc::clone(transition))
}

#[cfg(test)]
mod tests;
