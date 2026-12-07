//! The add report: the facts `hirsel add` records in its receipt and summary line.

use super::Failure;
use super::options::Options;
use hirsel_pkg_registry::registry_select;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub(super) struct ClosureRow {
    pub(super) id: String,
    pub(super) root: String,
    pub(super) new: bool,
}

#[derive(Serialize)]
pub(super) struct Report {
    #[serde(skip)]
    pub(super) result: &'static str,
    pub(super) alias: String,
    pub(super) id: String,
    pub(super) root: Option<String>,
    pub(super) source: String,
    pub(super) committed: Vec<PathBuf>,
    pub(super) pending: Vec<PathBuf>,
    pub(super) previous_root: Option<String>,
    pub(super) cache: &'static str,
    pub(super) fetched: BTreeSet<String>,
    pub(super) closure: Vec<ClosureRow>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) registry: BTreeMap<String, registry_select::Finding>,
    pub(super) chose: Option<String>,
}

impl Report {
    pub(super) fn summary(&self, options: &Options, manifest: &Path) -> String {
        let verb = match (options.plan, self.result) {
            (true, "added") => "would add",
            (true, "updated") => "would update",
            (_, result) => result,
        };
        let root = self.root.as_deref().unwrap_or(&self.source);
        let root = match &self.previous_root {
            Some(before) if self.result == "updated" => format!("{before} -> {root}"),
            _ => root.to_owned(),
        };
        let id = if options.alias.is_some() {
            format!("{} = {}", self.alias, self.id)
        } else {
            self.id.clone()
        };
        let line = format!("hirsel: {verb} {id} {root} in {}", manifest.display());
        // packages.md "Git sources": a source with no reference prints the branch HEAD chose.
        match &self.chose {
            Some(chose) => format!("{line}\n{chose}"),
            None => line,
        }
    }

    pub(super) fn with_fetches(&self, error: Failure) -> Failure {
        if self.fetched.is_empty() {
            error
        } else {
            let sources = self.fetched.iter().cloned().collect::<Vec<_>>().join(", ");
            format!("{error}\n  fetched: {sources}").into()
        }
    }
}
