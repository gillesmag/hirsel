//! A `hirsel test --laws` run's tripwire reach (`docs/laws.md`, "Tripwire
//! reach" and "Output"). Each observed test reports every site of its build
//! with `hits` and `fails`; the suite folds them by key. Reach is reported
//! only: it never changes a test's verdict or the run's exit status.
use super::LawReport;
use hirsel_core_driver::CheckProduct;
use hirsel_core_driver::native_sources::TripwireRow;
use hirsel_core_ids::PackageId;
use std::collections::BTreeMap;
use std::fmt::Write;

/// The text lists this many definitions with unreached sites, then a count.
const SHOWN_DEFINITIONS: usize = 20;

/// The suite's reach of one package, folded test by test.
pub(super) struct Suite {
    package: PackageId,
    /// Every site of the request in dense order, or why it could not be read.
    inventory: Result<Vec<TripwireRow>, String>,
    /// By key: the tests that reached the site, and its summed hits and fails.
    reached: BTreeMap<String, [u64; 3]>,
    unobserved: Option<String>,
}

impl Suite {
    pub(super) fn new(product: &CheckProduct, package: PackageId) -> Self {
        Self {
            package,
            inventory: product.tripwire_rows().map_err(|error| error.to_string()),
            reached: BTreeMap::new(),
            unobserved: None,
        }
    }

    /// The package's own production sites. A site in test source is the
    /// law's own check, and a site of another package is that package's.
    fn own(&self, row: &TripwireRow) -> bool {
        !row.test_source && row.definition.0.package == self.package
    }

    /// Fold one test's report and give the number of the package's own sites
    /// it reached, when it was observed. A failed test counts for what it
    /// evaluated; an FFI-8 test contributes nothing; any other unobserved test
    /// leaves the package's reach unobserved.
    pub(super) fn test(&mut self, test: &str, laws: Option<&LawReport>) -> Option<usize> {
        let observation = match laws {
            Some(LawReport::Observed(observation)) => observation,
            Some(LawReport::Foreign) => return None,
            Some(LawReport::Unobserved(cause)) => {
                self.unobserved
                    .get_or_insert_with(|| format!("{test} unobserved: {cause}"));
                return None;
            }
            _ => {
                self.unobserved
                    .get_or_insert_with(|| format!("{test} unobserved"));
                return None;
            }
        };
        for (key, &[hits, second]) in observation.reach.iter().filter(|(_, c)| c[0] > 0) {
            let total = self.reached.entry(key.clone()).or_default();
            total[0] += 1;
            total[1] = total[1].saturating_add(hits);
            // A loop keeps its high-water entry count, an assert its fails.
            total[2] = if is_loop(key) {
                total[2].max(second)
            } else {
                total[2].saturating_add(second)
            };
        }
        let rows = self.inventory.as_ref().ok()?;
        Some(
            rows.iter()
                .filter(|row| self.own(row))
                .filter(|row| observation.reach.get(&row.key).is_some_and(|c| c[0] > 0))
                .count(),
        )
    }

    /// The package section of a full run: its text and its JSON `reach` object.
    pub(super) fn finish(self) -> (String, serde_json::Value) {
        let empty = Vec::new();
        let (rows, unobserved) = match &self.inventory {
            Ok(rows) => (rows, self.unobserved.clone()),
            Err(error) => (&empty, Some(format!("tripwire inventory: {error}"))),
        };
        let counts = |key: &str| self.reached.get(key).copied().unwrap_or_default();
        let mut sites = Vec::new();
        let mut definitions = BTreeMap::<String, (usize, Vec<&TripwireRow>)>::new();
        let mut outside = Vec::new();
        let mut reached = 0;
        for row in rows {
            let [tests, hits, second] = counts(&row.key);
            if !self.own(row) {
                if !row.test_source && hits > 0 {
                    outside.push(row.key.clone());
                }
                continue;
            }
            let mut site = serde_json::json!({
                "site": row.key, "kind": row.kind, "definition": row.definition.to_string(),
                "file": row.file, "line": row.line, "col": row.col,
                "tests": tests, "hits": hits,
            });
            match row.kind {
                "loop" => site["high_water"] = second.into(),
                "unwrap" => {}
                _ => site["fails"] = second.into(),
            }
            sites.push(site);
            let definition = definitions.entry(row.definition.to_string()).or_default();
            definition.0 += 1;
            if hits > 0 {
                reached += 1;
            } else {
                definition.1.push(row);
            }
        }
        let total = sites.len();
        let mut unreached: Vec<_> = definitions
            .into_iter()
            .filter(|(_, (_, rows))| !rows.is_empty())
            .collect();
        unreached.sort_by(|a, b| b.1.1.len().cmp(&a.1.1.len()).then_with(|| a.0.cmp(&b.0)));
        let package = format!("{}@{}", self.package.name, self.package.version);
        let mut text = format!("reach  {package}  ");
        match &unobserved {
            Some(reason) => writeln!(text, "unobserved ({reason})").unwrap(),
            None => writeln!(
                text,
                "tripwires {reached}/{total}   {} definitions with unreached",
                unreached.len()
            )
            .unwrap(),
        }
        if unobserved.is_none() {
            for (definition, (count, rows)) in unreached.iter().take(SHOWN_DEFINITIONS) {
                writeln!(text, "  {definition}  {} of {count} unreached", rows.len()).unwrap();
                for row in rows {
                    writeln!(
                        text,
                        "    {}   {}:{}:{}",
                        row.key, row.file, row.line, row.col
                    )
                    .unwrap();
                }
            }
            if let Some(left) = unreached.len().checked_sub(SHOWN_DEFINITIONS)
                && left > 0
            {
                writeln!(text, "  {left} more definitions with unreached").unwrap();
            }
        }
        let mut document = serde_json::json!({
            "package": package,
            "tripwires": {"reached": reached, "total": total},
            "sites": sites,
            "definitions": unreached.iter().map(|(definition, (count, rows))| serde_json::json!({
                "definition": definition, "total": count,
                "unreached": rows.iter().map(|row| &row.key).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "reached_outside": outside,
        });
        if let Some(reason) = unobserved {
            document["unobserved"] = reason.into();
        }
        (text, document)
    }
}

/// A `loop` site's key, `PATH#loop<N>`.
fn is_loop(key: &str) -> bool {
    key.rsplit_once('#')
        .is_some_and(|(_, site)| site.starts_with("loop"))
}
