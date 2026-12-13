use crate::source::numbers_unit_sites;
use crate::{Anchor, BlockId, Body, EdgeId, FuncId, Module, Terminator};
use hirsel_core_ids::{ContentHash, DefPath, PackageId};
use std::fmt::Write as _;

pub type Scope = std::collections::BTreeSet<PackageId>;

pub type Decisions = Vec<Option<Vec<SiteRow>>>;

pub type UnitDecisions = std::collections::BTreeMap<String, Decisions>;

pub type Rebound = std::collections::BTreeMap<String, UnitDecisions>;

pub type Moved = std::collections::BTreeMap<FuncId, Vec<BlockId>>;

pub const ID_TAG: &str = "hirsel.coverage.sites.v1";
pub const RECORD_MAGIC: u32 = 0x5643_4948;
pub const RECORD_HEADER: usize = 40;
pub const SECTION: &str = "hirsel_cov";
/// The section specifier accepted by both native object writers. A dedicated
/// writable Mach-O segment keeps remapped coverage pages apart from other data.
pub fn section(format: hirsel_core_layout::ObjectFormat) -> &'static str {
    match format {
        hirsel_core_layout::ObjectFormat::Elf => SECTION,
        hirsel_core_layout::ObjectFormat::MachO => "__HIRSEL_COV,hirsel_cov,regular,no_dead_strip",
    }
}

pub fn bounds(format: hirsel_core_layout::ObjectFormat) -> [&'static str; 2] {
    match format {
        hirsel_core_layout::ObjectFormat::Elf => ["__start_hirsel_cov", "__stop_hirsel_cov"],
        hirsel_core_layout::ObjectFormat::MachO => [
            "section$start$__HIRSEL_COV$hirsel_cov",
            "section$end$__HIRSEL_COV$hirsel_cov",
        ],
    }
}

pub const KEY_TAG: &str = "coverage.v2";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mismatch {
    pub unit: String,
    pub definition: String,
    pub reason: String,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "coverage: a body of {} in unit {} {}",
            self.definition, self.unit, self.reason
        )
    }
}

impl std::error::Error for Mismatch {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Arm {
    Yes,
    No,
    Case(u32),
    Otherwise,
}

impl std::fmt::Display for Arm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Yes => f.write_str("yes"),
            Self::No => f.write_str("no"),
            Self::Case(n) => write!(f, "{n}"),
            Self::Otherwise => f.write_str("otherwise"),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    Entry,
    Arm { block: BlockId, arm: Arm },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Site {
    pub anchor: Option<Anchor>,
    pub key: String,
    pub definition: DefPath,
    pub kind: Kind,
    pub row: Option<SiteRow>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sites {
    pub sites: Vec<Site>,
    pub id: ContentHash,
    pub decisions: Vec<Option<u32>>,
}

impl Sites {
    pub fn record(&self) -> Vec<u8> {
        let n = self.sites.len();
        let mut bytes = Vec::with_capacity((RECORD_HEADER + n).next_multiple_of(8));
        bytes.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
        bytes.extend_from_slice(&(n as u32).to_le_bytes());
        bytes.extend_from_slice(&self.id.0);
        bytes.resize((RECORD_HEADER + n).next_multiple_of(8), 0);
        bytes
    }
}

pub fn in_scope(module: &Module, function: FuncId) -> bool {
    module
        .coverage
        .as_ref()
        .is_some_and(|scope| in_scope_of(module, function, scope))
}

fn in_scope_of(module: &Module, function: FuncId, scope: &Scope) -> bool {
    let row = &module.functions[function.index()];
    let Some(body) = &row.body else {
        return false;
    };
    body_in_scope(module, function, body, scope)
}

fn body_in_scope(module: &Module, function: FuncId, body: &Body, scope: &Scope) -> bool {
    let row = &module.functions[function.index()];
    let definition = &module.instances[row.instance.index()].definition;
    scope.contains(&definition.0.package)
        && (body.blocks.iter().any(|b| b.anchor.is_some())
            || body.inst_anchors.iter().any(Option::is_some)
            || rooted_unit(module, function).is_some())
}

fn rooted_unit(module: &Module, function: FuncId) -> Option<String> {
    let rebound = module.coverage_rebound.as_deref()?;
    let row = &module.functions[function.index()];
    let symbol = module.identity(row.instance).symbol();
    let definition = module.instances[row.instance.index()]
        .definition
        .to_string();
    rebound
        .get(&symbol)?
        .contains_key(&definition)
        .then_some(symbol)
}

pub fn sites(module: &Module, function: FuncId) -> Result<Option<Sites>, Mismatch> {
    match module.coverage.as_ref() {
        Some(scope) => sites_of(module, function, scope),
        None => Ok(None),
    }
}

pub fn body_sites(
    module: &Module,
    function: FuncId,
    body: &Body,
) -> Result<Option<Sites>, Mismatch> {
    match module.coverage.as_ref() {
        Some(scope) => sites_for_body(module, function, body, scope),
        None => Ok(None),
    }
}

pub fn decisions(
    module: &Module,
    function: FuncId,
    scope: &Scope,
) -> Result<Option<Decisions>, Mismatch> {
    let Some(sites) = sites_of(module, function, scope)? else {
        return Ok(None);
    };
    let Some(body) = module.functions[function.index()].body.as_ref() else {
        return Ok(None);
    };
    let blocks = body.blocks.len();
    let mut decisions: Decisions = vec![None; blocks];
    for (site, row) in sites.sites.iter().zip(rows(module, function, &sites)) {
        if let Kind::Arm { block, .. } = site.kind {
            decisions[block.index()]
                .get_or_insert_with(Vec::new)
                .push(row);
        }
    }
    Ok(Some(decisions))
}

pub fn unit_decisions(module: &Module, scope: &Scope) -> Result<UnitDecisions, Mismatch> {
    let mut unit = UnitDecisions::new();
    for (f, row) in module.functions.iter().enumerate() {
        let Some(decisions) = decisions(module, FuncId(f as u32), scope)? else {
            continue;
        };
        let definition = module.instances[row.instance.index()]
            .definition
            .to_string();
        if let Some(other) = unit.insert(definition, decisions.clone()) {
            assert!(
                other == decisions,
                "coverage: a unit holds two bodies of one definition"
            );
        }
    }
    Ok(unit)
}

fn arms(terminator: &Terminator) -> Option<Vec<Arm>> {
    match terminator {
        Terminator::Branch { .. } => Some(vec![Arm::No, Arm::Yes]),
        Terminator::Switch { arms, .. } => Some(
            (0..arms.len)
                .map(Arm::Case)
                .chain(std::iter::once(Arm::Otherwise))
                .collect(),
        ),
        _ => None,
    }
}

fn rebound_unit<'m>(module: &'m Module, body: &Body) -> Option<&'m str> {
    let blocks = body.blocks.iter().map(|block| block.anchor);
    blocks
        .chain(body.inst_anchors.iter().copied())
        .flatten()
        .map(|anchor| &module.items[anchor.item.index()])
        .find(|item| numbers_unit_sites(item))
        .map(|item| item.0.modules[1].as_str())
}

fn sites_of(module: &Module, function: FuncId, scope: &Scope) -> Result<Option<Sites>, Mismatch> {
    let Some(body) = module.functions[function.index()].body.as_ref() else {
        return Ok(None);
    };
    sites_for_body(module, function, body, scope)
}

fn sites_for_body(
    module: &Module,
    function: FuncId,
    body: &Body,
    scope: &Scope,
) -> Result<Option<Sites>, Mismatch> {
    if !body_in_scope(module, function, body, scope) {
        return Ok(None);
    }
    let row = &module.functions[function.index()];
    let definition = module.instances[row.instance.index()].definition.clone();
    let mut sites = vec![Site {
        anchor: None,
        key: format!("{definition}#e"),
        definition,
        kind: Kind::Entry,
        row: None,
    }];
    let mut decisions = vec![None; body.blocks.len()];
    let unit = rebound_unit(module, body)
        .map(str::to_owned)
        .or_else(|| rooted_unit(module, function));
    if let Some(symbol) = unit.as_deref() {
        let definition = module.instances[row.instance.index()]
            .definition
            .to_string();
        let mismatch = |reason: String| Mismatch {
            unit: symbol.to_owned(),
            definition: definition.clone(),
            reason,
        };
        let unit = (module.coverage_rebound.as_deref())
            .and_then(|rebound| rebound.get(symbol)?.get(&definition))
            .ok_or_else(|| mismatch("has no decisions".into()))?;
        let moved = module.coverage_moved.get(&function);
        let blocks = moved.map_or(body.blocks.len(), Vec::len);
        if unit.len() != blocks {
            return Err(mismatch(format!(
                "has {blocks} blocks and its source {}",
                unit.len()
            )));
        }
        for (source, rows) in unit.iter().enumerate() {
            let Some(rows) = rows else {
                continue;
            };
            let index = moved.map_or(source, |moved| moved[source].index());
            if index >= body.blocks.len() {
                return Err(mismatch(format!(
                    "moves block {source} to {index}, past its {} blocks",
                    body.blocks.len()
                )));
            }
            let arms = arms(&body.terminators[index]).filter(|arms| arms.len() == rows.len());
            let arms = arms.ok_or_else(|| {
                mismatch(format!(
                    "does not end block {index} with its source's {}-arm decision",
                    rows.len()
                ))
            })?;
            decisions[index] = Some(sites.len() as u32);
            for (arm, row) in arms.into_iter().zip(rows) {
                sites.push(Site {
                    anchor: body.blocks[index].anchor,
                    key: row.key.clone(),
                    definition: row.decision.as_ref().unwrap().definition.clone(),
                    kind: Kind::Arm {
                        block: BlockId(index as u32),
                        arm,
                    },
                    row: Some(row.clone()),
                });
            }
        }
    } else {
        let mut shared = std::collections::HashMap::<(u32, u32, u32), u32>::new();
        for (index, block) in body.blocks.iter().enumerate() {
            let anchor = block.anchor.filter(|_| block.decision);
            let (Some(anchor), Some(arms)) = (anchor, arms(&body.terminators[index])) else {
                continue;
            };
            let item = &module.items[anchor.item.index()];
            decisions[index] = Some(sites.len() as u32);
            let n = shared
                .entry((anchor.item.0, anchor.start, anchor.end))
                .or_default();
            for arm in arms {
                let mut key = String::new();
                write!(key, "{item}@{}-{}.{n}:{arm}", anchor.start, anchor.end).unwrap();
                sites.push(Site {
                    anchor: Some(anchor),
                    key,
                    definition: item.clone(),
                    kind: Kind::Arm {
                        block: BlockId(index as u32),
                        arm,
                    },
                    row: None,
                });
            }
            *n += 1;
        }
    }
    let id = ContentHash::of_parts(ID_TAG, sites.iter().map(|s| s.key.as_bytes()));
    Ok(Some(Sites {
        sites,
        id,
        decisions,
    }))
}

pub fn edge(body: &Body, block: BlockId, arm: Arm) -> EdgeId {
    match (&body.terminators[block.index()], arm) {
        (Terminator::Branch { yes, .. }, Arm::Yes) => *yes,
        (Terminator::Branch { no, .. }, Arm::No) => *no,
        (Terminator::Switch { arms, .. }, Arm::Case(n)) => {
            arms.get(&body.pools.arms).unwrap()[n as usize].edge
        }
        (Terminator::Switch { otherwise, .. }, Arm::Otherwise) => *otherwise,
        _ => unreachable!("an arm of a block that does not decide it"),
    }
}

pub(crate) fn arm_position(body: &Body, edge: EdgeId) -> Option<Anchor> {
    let index = body.edges[edge.index()].target.index();
    let target = &body.blocks[index];
    let (start, len) = (target.insts.start as usize, target.insts.len as usize);
    let first = (start..start + len).find_map(|i| body.inst_anchors.get(i).copied().flatten());
    let empty = first.is_none() && matches!(body.terminators[index], Terminator::Jump(_));
    first.or(target.anchor).filter(|_| !empty)
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Position {
    pub definition: DefPath,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SiteRow {
    pub key: String,
    pub arm: Option<String>,
    pub decision: Option<Position>,
    pub target: Option<Position>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Record {
    pub id: ContentHash,
    pub function: DefPath,
    pub sites: Vec<SiteRow>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Fragment {
    pub records: Vec<Record>,
}

impl Fragment {
    pub fn add(&mut self, module: &Module, function: FuncId, sites: &Sites) {
        if self.records.iter().any(|r| r.id == sites.id) {
            return;
        }
        let row = &module.functions[function.index()];
        self.records.push(Record {
            id: sites.id,
            function: module.instances[row.instance.index()].definition.clone(),
            sites: rows(module, function, sites),
        });
    }
}

fn rows(module: &Module, function: FuncId, sites: &Sites) -> Vec<SiteRow> {
    let body = module.functions[function.index()].body.as_ref().unwrap();
    let position = |anchor: Anchor| Position {
        definition: module.items[anchor.item.index()].clone(),
        start: anchor.start,
        end: anchor.end,
    };
    sites
        .sites
        .iter()
        .map(|site| match (&site.row, &site.kind) {
            (Some(row), _) => row.clone(),
            (None, Kind::Entry) => SiteRow {
                key: site.key.clone(),
                arm: None,
                decision: None,
                target: None,
            },
            (&None, &Kind::Arm { block, arm }) => SiteRow {
                key: site.key.clone(),
                arm: Some(arm.to_string()),
                decision: site.anchor.map(position),
                target: arm_position(body, edge(body, block, arm)).map(position),
            },
        })
        .collect()
}

pub fn fragment(module: &Module) -> Result<Option<Fragment>, Mismatch> {
    if module.coverage.is_none() {
        return Ok(None);
    }
    let mut fragment = Fragment::default();
    for f in 0..module.functions.len() {
        let function = FuncId(f as u32);
        if let Some(sites) = sites(module, function)? {
            fragment.add(module, function, &sites);
        }
    }
    Ok(Some(fragment))
}
