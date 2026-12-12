use super::{Id, Rebound, Resolution};
use hirsel_core_driver::reachability::authority::card::{
    Card, Cards, Verdict, carried_names, names,
};
use hirsel_pkg::package_lock::Rows;
use hirsel_pkg::package_manifest::Selections;
use hirsel_pkg_registry::package_lock::make_rows;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct RootVersion {
    version: String,
    root: String,
}

#[derive(Serialize)]
struct Change {
    id: String,
    before: Option<RootVersion>,
    after: RootVersion,
    #[serde(skip_serializing_if = "Option::is_none")]
    assets: Option<String>,
    diff: Diff,
}

/// The per-export diff of two authority cards (packages.md section 11).
#[derive(Default, Serialize)]
pub(crate) struct Diff {
    before: Option<Verdict>,
    after: Option<Verdict>,
    exports: BTreeMap<String, ExportDiff>,
}

#[derive(Default, Serialize)]
struct ExportDiff {
    change: Option<&'static str>,
    reached: Delta,
    /// The witness path of each newly reached kind.
    witness: BTreeMap<&'static str, String>,
    takes: Delta,
    returns: Delta,
    provided: Delta,
    contained: Delta<String>,
    unresolved: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    noalloc: Option<NoallocChange>,
}

#[derive(Serialize)]
struct NoallocChange {
    before: bool,
    after: bool,
    breaking: bool,
}

#[derive(Default, Serialize)]
struct Delta<T = &'static str> {
    added: Vec<T>,
    removed: Vec<T>,
}

impl Delta {
    fn carried(before: u32, after: u32) -> Self {
        Self {
            added: carried_names(after & !before),
            removed: carried_names(before & !after),
        }
    }

    fn of(before: u32, after: u32) -> Self {
        Self {
            added: names(after & !before),
            removed: names(before & !after),
        }
    }
}

impl Diff {
    pub(crate) fn between(before: Option<&Card>, after: &Card) -> Self {
        let mut diff = Self {
            before: before.map(Card::verdict),
            after: Some(after.verdict()),
            exports: BTreeMap::new(),
        };
        let empty = Card::default();
        let old = &before.unwrap_or(&empty).exports;
        let new = &after.exports;
        for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
            let left = old.get(name);
            let right = new.get(name);
            if let (Some(left), Some(right)) = (left, right)
                && left.carried == right.carried
                && left.reached.same_authority(&right.reached)
                && left.noalloc == right.noalloc
            {
                continue;
            }
            let change = match (left, right) {
                (None, Some(_)) => Some("added"),
                (Some(_), None) => Some("removed"),
                _ => None,
            };
            let empty = Default::default();
            let left = left.unwrap_or(&empty);
            let right = right.unwrap_or(&empty);
            let noalloc = left.noalloc.zip(right.noalloc).and_then(|(before, after)| {
                (before != after).then_some(NoallocChange {
                    before,
                    after,
                    breaking: before,
                })
            });
            let reached = Delta::of(left.reached.kinds, right.reached.kinds);
            let witness = right
                .reached
                .witnesses()
                .filter(|(kind, _)| reached.added.contains(kind))
                .map(|(kind, path)| (kind, path.to_owned()))
                .collect();
            diff.exports.insert(
                name.to_owned(),
                ExportDiff {
                    change,
                    reached,
                    witness,
                    takes: Delta::carried(left.carried.takes, right.carried.takes),
                    returns: Delta::carried(left.carried.returns, right.carried.returns),
                    provided: Delta::of(left.reached.provided, right.reached.provided),
                    contained: Delta {
                        added: right
                            .reached
                            .contained
                            .difference(&left.reached.contained)
                            .cloned()
                            .collect(),
                        removed: left
                            .reached
                            .contained
                            .difference(&right.reached.contained)
                            .cloned()
                            .collect(),
                    },
                    unresolved: right.reached.unresolved.clone(),
                    noalloc,
                },
            );
        }
        diff
    }

    /// Whether some export reaches a kind it did not reach before.
    pub(crate) fn widens(&self) -> bool {
        self.exports
            .values()
            .any(|delta| !delta.reached.added.is_empty())
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.exports.is_empty() && self.before == self.after
    }

    pub(crate) fn removes_noalloc(&self) -> bool {
        self.exports
            .values()
            .any(|delta| delta.noalloc.as_ref().is_some_and(|change| change.breaking))
    }

    pub(crate) fn print(&self) {
        for (name, delta) in &self.exports {
            let mut parts = Vec::new();
            parts.extend(delta.change.map(str::to_owned));
            if let Some(change) = &delta.noalloc {
                parts.push(if change.breaking {
                    "removed noalloc (breaking)".to_owned()
                } else {
                    "added noalloc (compatible)".to_owned()
                });
            }
            for (kind, values) in [
                ("", &delta.reached),
                ("takes", &delta.takes),
                ("returns", &delta.returns),
                ("provides", &delta.provided),
            ] {
                append_delta(&mut parts, kind, values);
            }
            append_delta(&mut parts, "contained", &delta.contained);
            parts.extend(delta.unresolved.clone());
            if !parts.is_empty() {
                println!("  {name}: {}", parts.join(", "));
            }
            for (kind, path) in &delta.witness {
                println!("    {kind}: {path}");
            }
        }
        if self.before != self.after {
            println!(
                "  verdict: {} -> {}",
                verdict(self.before.as_ref()),
                verdict(self.after.as_ref())
            );
        }
    }
}

fn append_delta<T: std::fmt::Display>(parts: &mut Vec<String>, label: &str, delta: &Delta<T>) {
    let label = if label.is_empty() {
        String::new()
    } else {
        format!("{label} ")
    };
    parts.extend(delta.added.iter().map(|item| format!("{label}+ {item}")));
    parts.extend(delta.removed.iter().map(|item| format!("{label}- {item}")));
}

fn verdict(value: Option<&Verdict>) -> String {
    match value {
        None => "unknown".into(),
        Some(Verdict::Status(status)) => (*status).into(),
        Some(Verdict::Kinds(kinds)) => kinds.join(", "),
    }
}

pub(super) struct Report {
    pub(super) registry: BTreeMap<String, hirsel_pkg_registry::registry_select::Finding>,
    pub(super) blocked: Vec<String>,
    changes: BTreeMap<Id, Change>,
    written: BTreeMap<String, String>,
    removed: Vec<String>,
    rebound: Vec<Rebound>,
    tested: Vec<String>,
    fetched: BTreeSet<String>,
}

impl Report {
    pub(super) fn new(
        trial: &Resolution,
        before: &Selections,
        before_rows: Option<&Rows>,
        baseline: Option<&Resolution>,
        rebound: Vec<Rebound>,
        fetched: BTreeSet<String>,
    ) -> Self {
        let old = before_rows.map_or_else(
            || Cow::Owned(baseline.map(make_rows).unwrap_or_default()),
            Cow::Borrowed,
        );
        let next = make_rows(trial);
        let changes = trial
            .published
            .keys()
            .filter_map(|id| {
                let new = &next[id];
                let root = new.root()?;
                let prior = old.get(id);
                if prior.is_some_and(|row| row.root() == Some(root)) {
                    return None;
                }
                Some((
                    id.clone(),
                    Change {
                        id: id.to_string(),
                        before: prior.and_then(|row| {
                            Some(RootVersion {
                                version: row.version()?.to_string(),
                                root: row.root()?.to_string(),
                            })
                        }),
                        after: RootVersion {
                            version: new.version()?.to_string(),
                            root: root.to_string(),
                        },
                        assets: crate::assets::note(trial, id),
                        diff: Diff::default(),
                    },
                ))
            })
            .collect();
        let after = &trial.workspace.selections;
        let written = after
            .iter()
            .filter(|(id, value)| before.get(*id) != Some(*value))
            .map(|(id, (root, _))| (id.to_string(), root.to_string()))
            .collect();
        let removed = before
            .keys()
            .filter(|id| !after.contains_key(*id))
            .map(ToString::to_string)
            .collect();
        let mut tested = Vec::new();
        for (id, root) in &trial.published {
            let Some(library) = trial.libraries.get(root) else {
                continue;
            };
            for (child, edge) in library.content.bindings.values() {
                let Some(recorded) = edge.root() else {
                    continue;
                };
                if trial.published.get(child) == Some(&recorded) {
                    continue;
                }
                let version = match edge {
                    hirsel_pkg::package_content::Binding::Floor { minor, patch, .. } => {
                        Some(format!("{}.{minor}.{patch}", child.major))
                    }
                    _ => trial
                        .libraries
                        .get(&recorded)
                        .map(|lib| lib.content.version.to_string()),
                };
                let before = version.unwrap_or_else(|| recorded.to_string());
                let after = next
                    .get(child)
                    .and_then(|row| row.version().map(ToString::to_string))
                    .unwrap_or_else(|| "unknown".into());
                tested.push(format!(
                    "{id}: published against {child} {before}, built with {after}"
                ));
            }
        }
        tested.sort();
        tested.dedup();
        Self {
            registry: Default::default(),
            blocked: Vec::new(),
            changes,
            written,
            removed,
            rebound,
            tested,
            fetched,
        }
    }

    pub(super) fn matches_previous(&self, resolved: &Resolution) -> bool {
        self.changes.iter().all(|(id, change)| {
            change.before.as_ref().is_none_or(|before| {
                resolved
                    .published
                    .get(id)
                    .is_some_and(|root| root.to_string() == before.root)
            })
        })
    }

    pub(super) fn set_diffs(&mut self, before: &Cards, after: &Cards) {
        for (id, change) in &mut self.changes {
            let key = id.compiler_id();
            if let Some(card) = after.get(&key) {
                change.diff = Diff::between(before.get(&key), card);
            }
        }
    }

    pub(super) fn evidence(&self) -> serde_json::Value {
        serde_json::json!({
            "rebound": self.rebound,
            "selections": {"written": self.written, "removed": self.removed},
            "registry": self.registry,
            "changed": self.changes.values().collect::<Vec<_>>(),
            "tested": self.tested, "fetched": self.fetched,
            "blocked": self.blocked,
        })
    }

    pub(super) fn print(&self, result: &str) {
        for reason in &self.blocked {
            println!("{reason}");
        }
        for (id, finding) in &self.registry {
            crate::package_audit::registry::report(&finding, id);
        }
        for change in self.changes.values() {
            let old = change.before.as_ref().map_or_else(
                || "unknown".into(),
                |old| format!("{} {}", old.version, old.root),
            );
            println!(
                "{}: {old} -> {} {}",
                change.id, change.after.version, change.after.root
            );
            if let Some(note) = &change.assets {
                println!("  {note}");
            }
            change.diff.print();
        }
        for (id, root) in &self.written {
            println!("selected {id} {root}");
        }
        for id in &self.removed {
            println!("removed selection {id}");
        }
        for row in &self.rebound {
            println!("{}: {} -> {}", row.row, row.old, row.new);
        }
        for row in &self.tested {
            println!("{row}");
        }
        for source in &self.fetched {
            println!("hirsel: fetched {source}");
        }
        if result == "unchanged" {
            println!("hirsel: dependencies unchanged");
        }
    }
}

pub(super) fn cooldown(retired: hirsel_pkg_registry::registry_select::RetiredRelease) -> String {
    let hirsel_pkg_registry::registry_select::RetiredRelease {
        alias,
        previous,
        reason,
        message,
        only_replacement,
        wait_seconds,
    } = retired;
    let wait = hirsel_pkg_registry::registry_select::wait_text(wait_seconds);
    let status = format!("{alias} {previous} is retired ({reason}: {message}).");
    match only_replacement {
        Some((fix, seconds)) => {
            let age = hirsel_pkg_registry::registry_select::age_text(seconds);
            format!(
                "{status}\n{alias} {fix} was published {age} ago, inside the {wait} wait.\nTo take it now: hirsel update {alias}@{fix}"
            )
        }
        None => format!("{status} No eligible release is outside the {wait} wait."),
    }
}
