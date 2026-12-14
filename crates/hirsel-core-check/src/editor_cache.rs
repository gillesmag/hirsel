#[derive(Clone)]
pub struct Callable {
    pub parameters: Vec<(String, Option<DefPath>)>,
    pub result: Option<DefPath>,
}

use crate::{ContentHash, ModuleInput, Resolution, parse_cache::ParseCache};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{NameIndex, SourceId};
use hirsel_core_syntax::{Item, Span};
use std::collections::BTreeMap;
use std::sync::Arc;

pub type FieldTypes = BTreeMap<(DefPath, String), (Arc<str>, Option<DefPath>)>;

type EditorType = (Span, String, Option<DefPath>);

const PARSE_BUDGET: usize = 32 << 20;
const TYPE_BUDGET: usize = 16 << 20;

pub struct Cache {
    pub parse: ParseCache,
    bodies: BTreeMap<(DefPath, ContentHash), Arc<[EditorType]>>,
    body_bytes: usize,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl Cache {
    pub fn body_state(&self) -> impl PartialEq + std::fmt::Debug + use<> {
        (
            self.body_bytes,
            self.bodies
                .iter()
                .map(|(key, value)| (key.clone(), Arc::clone(value)))
                .collect::<BTreeMap<_, _>>(),
        )
    }
}

impl Cache {
    pub fn parse_cache(&self) -> &ParseCache {
        &self.parse
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            parse: ParseCache::new(PARSE_BUDGET),
            bodies: BTreeMap::new(),
            body_bytes: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct Stats {
    pub parse_hits: usize,
    pub parse_misses: usize,
    pub parsed_bytes: usize,
    pub body_hits: usize,
    pub body_checks: usize,
    pub retained_bytes: usize,
}

#[derive(Default)]
pub struct Check {
    stats: Stats,
    pub resolutions: Vec<Vec<Arc<Resolution>>>,
    pub types: BTreeMap<(SourceId, u32), Arc<[EditorType]>>,
    pub callables: BTreeMap<DefPath, Callable>,
    pub declared_types: BTreeMap<DefPath, Arc<str>>,
    pub field_types: FieldTypes,
    pub rename_base: Option<Arc<NameIndex>>,
}

impl Check {
    pub(crate) fn declarations(&mut self, program: &hirsel_core_front::Program<'_>) {
        use hirsel_core_front::{ERROR, TyKind, canonical};
        let shown = |ty| Arc::<str>::from(canonical(&program.decls, &program.types, ty));
        let nominal = |ty| match program.types.kind(ty) {
            TyKind::Adt(decl, _) => Some(program.decls[decl.index()].path.clone()),
            _ => None,
        };
        for function in program.fns.iter().filter(|f| f.callable != ERROR) {
            self.callables.insert(
                function.path.clone(),
                Callable {
                    parameters: function
                        .params
                        .iter()
                        .map(|param| {
                            (
                                program.index.symbols.text(param.name).to_owned(),
                                nominal(param.ty),
                            )
                        })
                        .collect(),
                    result: nominal(function.result),
                },
            );
            self.declared_types
                .insert(function.path.clone(), shown(function.callable));
        }
        for constant in program.constants.iter().filter(|c| c.ty != ERROR) {
            self.declared_types
                .insert(constant.path.clone(), shown(constant.ty));
        }
        for decl in program.decls.iter() {
            for field in decl.fields(None).iter().filter(|f| f.ty != ERROR) {
                let nominal = nominal(field.ty);
                let name = field.name.clone();
                self.field_types
                    .insert((decl.path.clone(), name), (shown(field.ty), nominal));
            }
        }
    }

    pub(crate) fn resolutions(&mut self, resolutions: Vec<Vec<Arc<Resolution>>>) {
        self.resolutions = resolutions;
    }

    pub(crate) fn body(
        &mut self,
        cache: &Cache,
        path: &DefPath,
        key: ContentHash,
        module: &ModuleInput,
        ordinal: u32,
        item: Item<'_>,
    ) -> bool {
        let Some(rows) = cache.bodies.get(&(path.clone(), key)) else {
            return false;
        };
        // The compiler body key includes these exact significant bytes. An
        // item can move between revisions, so rebind through its current
        // occurrence and ensure every retained byte range fits that item.
        let length = item.range.end - item.file_offset;
        if rows.iter().any(|row| row.0.end > length) {
            return false;
        }
        self.types
            .insert((module.source, ordinal), Arc::clone(rows));
        self.stats.body_hits += 1;
        true
    }

    pub(crate) fn checked(
        &mut self,
        cache: &mut Cache,
        path: &DefPath,
        key: ContentHash,
        module: &ModuleInput,
        ordinal: u32,
        rows: Vec<EditorType>,
        reusable: bool,
    ) {
        self.stats.body_checks += 1;
        let bytes = rows.len() * std::mem::size_of::<EditorType>()
            + rows
                .iter()
                .map(|row| row.1.capacity() + row.2.as_ref().map_or(0, path_bytes))
                .sum::<usize>()
            + std::mem::size_of::<(DefPath, ContentHash, Arc<[EditorType]>)>()
            + path_bytes(path);
        let rows: Arc<[_]> = rows.into();
        if reusable && bytes <= TYPE_BUDGET {
            if cache.body_bytes + bytes > TYPE_BUDGET {
                cache.bodies.clear();
                cache.body_bytes = 0;
            }
            cache.bodies.insert((path.clone(), key), Arc::clone(&rows));
            cache.body_bytes += bytes;
        }
        self.types.insert((module.source, ordinal), rows);
    }

    pub fn stats(&self, cache: &Cache) -> Stats {
        Stats {
            retained_bytes: cache.body_bytes + cache.parse.retained_bytes(),
            ..self.stats
        }
    }

    pub(crate) fn parsed(&mut self, parsed: bool, bytes: usize) {
        if parsed {
            self.stats.parse_misses += 1;
            self.stats.parsed_bytes += bytes;
        } else {
            self.stats.parse_hits += 1;
        }
    }
}

fn path_bytes(path: &DefPath) -> usize {
    path.0.modules.len() * std::mem::size_of::<String>()
        + path.0.modules.iter().map(String::capacity).sum::<usize>()
        + path.0.name.capacity()
        + path.0.package.name.capacity()
        + path.0.package.version.capacity()
}
