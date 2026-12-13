use super::overlay::{DependencyOverlay, DocOrigin, load_overlay};
use super::store::DocsError;
use super::{DocKind, DocsIndex, IndexRecord};
use hirsel_core_driver::reachability::authority::card::{Card, Export, names};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct PackageFacts {
    pub version: String,
    pub exports: BTreeMap<String, Authority>,
    pub dependencies: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Authority {
    pub verdict: Verdict,
    pub kinds: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Verdict {
    Pure,
    Kinds,
    Conditional,
    Unknown,
}

impl Authority {
    pub(crate) const UNKNOWN: Self = Self {
        verdict: Verdict::Unknown,
        kinds: Vec::new(),
    };

    pub(crate) fn from_export(export: &Export) -> Self {
        let kinds = export.reached.kinds;
        let verdict = if export.reached.unresolved.is_some() {
            Verdict::Unknown
        } else if kinds != 0 {
            Verdict::Kinds
        } else if export.carried.takes | export.carried.returns != 0 {
            Verdict::Conditional
        } else {
            Verdict::Pure
        };
        Self {
            verdict,
            kinds: names(kinds).into_iter().map(str::to_owned).collect(),
        }
    }

    pub(crate) fn combine<'a>(authorities: impl Iterator<Item = &'a Self>) -> Self {
        let mut kinds = 0u32;
        let mut conditional = false;
        let mut unknown = false;
        for authority in authorities {
            for kind in &authority.kinds {
                if let Some(bit) = hirsel_pkg::grant::kind(kind) {
                    kinds |= 1 << bit;
                }
            }
            unknown |= authority.verdict == Verdict::Unknown;
            conditional |= authority.verdict == Verdict::Conditional;
        }
        let verdict = if unknown {
            Verdict::Unknown
        } else if kinds != 0 {
            Verdict::Kinds
        } else if conditional {
            Verdict::Conditional
        } else {
            Verdict::Pure
        };
        Self {
            verdict,
            kinds: names(kinds).into_iter().map(str::to_owned).collect(),
        }
    }

    pub(crate) fn label(&self) -> String {
        match self.verdict {
            Verdict::Kinds => self.kinds.join("+"),
            Verdict::Pure => "pure".into(),
            Verdict::Conditional => "conditional".into(),
            Verdict::Unknown => "unknown".into(),
        }
    }
}

impl PackageFacts {
    pub(crate) fn checked(version: String, card: Option<&Card>, dependencies: Vec<String>) -> Self {
        let exports = card
            .into_iter()
            .flat_map(|card| &card.exports)
            .map(|(name, export)| (name.clone(), Authority::from_export(export)))
            .collect();
        Self {
            version,
            exports,
            dependencies,
        }
    }
}

pub(crate) struct LocalLibraries {
    pub index: Option<DocsIndex>,
    pub overlay: DependencyOverlay,
    pub sidecar_error: Option<DocsError>,
}

impl LocalLibraries {
    pub(crate) fn load(index: Result<DocsIndex, DocsError>, cwd: &Path) -> Self {
        let (index, sidecar_error) = match index {
            Ok(index) => (Some(index), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            index,
            sidecar_error,
            overlay: load_overlay(cwd, None),
        }
    }

    pub(crate) fn modules(&self) -> Vec<LocalModule<'_>> {
        let mut modules = BTreeMap::new();
        let builtin = self
            .index
            .iter()
            .flat_map(|index| &index.records)
            .filter_map(|record| Some((record, record.package.as_deref()?, None)));
        let locked = self.overlay.items.iter().filter_map(|item| {
            let DocOrigin::Dependency { alias, package, .. } = &item.origin else {
                return None;
            };
            Some((&item.record, package.as_str(), Some(alias.as_str())))
        });
        let records = || builtin.clone().chain(locked.clone());

        for (record, identity, alias) in records().filter(|(r, ..)| r.kind == DocKind::Module) {
            let package = self.index.as_ref().and_then(|i| i.libraries.get(identity));
            let prefix = format!("{}/", record.id);
            let name = record
                .title
                .split_once(if alias.is_some() { '/' } else { '@' })
                .map_or(record.title.as_str(), |(_, rest)| {
                    if alias.is_some() {
                        rest
                    } else {
                        rest.split_once('/').map_or(rest, |(_, module)| module)
                    }
                });
            modules.insert(
                prefix,
                LocalModule {
                    record,
                    identity,
                    alias,
                    name,
                    package,
                    symbols: Vec::new(),
                },
            );
        }
        for (record, identity, alias) in records().filter(|(r, ..)| r.kind == DocKind::Symbol) {
            let Some((parent, _)) = record.id.rsplit_once('/') else {
                continue;
            };
            let key = if alias.is_some() {
                format!("{parent}/")
            } else {
                let Some(relative) = parent.strip_prefix("symbol/") else {
                    continue;
                };
                if relative == identity {
                    let name = identity.split_once('@').map_or(identity, |(name, _)| name);
                    format!("module/{identity}/{name}/")
                } else {
                    format!("module/{relative}/")
                }
            };
            if let Some(module) = modules.get_mut(&key) {
                module.symbols.push(record);
            }
        }
        modules.into_values().collect()
    }
}

pub(crate) struct LocalModule<'a> {
    pub record: &'a IndexRecord,
    pub identity: &'a str,
    pub alias: Option<&'a str>,
    pub name: &'a str,
    pub package: Option<&'a PackageFacts>,
    pub symbols: Vec<&'a IndexRecord>,
}

impl LocalModule<'_> {
    pub(crate) fn authority(&self) -> Authority {
        if self.package.is_none() {
            return Authority::UNKNOWN;
        }
        Authority::combine(
            self.symbols
                .iter()
                .map(|symbol| self.symbol_authority(symbol)),
        )
    }

    pub(crate) fn symbol_authority(&self, symbol: &IndexRecord) -> &Authority {
        self.package.map_or(&UNKNOWN, |package| {
            let name = symbol
                .title
                .strip_prefix(self.identity)
                .and_then(|tail| tail.strip_prefix('/'));
            name.and_then(|name| package.exports.get(name))
                .unwrap_or(&PURE)
        })
    }

    pub(crate) fn use_hint(&self) -> String {
        let package = self
            .identity
            .split_once('@')
            .map_or(self.identity, |(name, _)| name);
        let import = self.alias.unwrap_or(package);
        if self.name == import {
            import.to_owned()
        } else {
            format!("{import}.{}", self.name.replace('/', "."))
        }
    }

    pub(crate) fn origin(&self) -> &'static str {
        if self.alias.is_some() {
            "locked"
        } else {
            "builtin"
        }
    }
}

static PURE: Authority = Authority {
    verdict: Verdict::Pure,
    kinds: Vec::new(),
};

static UNKNOWN: Authority = Authority::UNKNOWN;
