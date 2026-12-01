//! Immutable inputs for test explanation. A pass can outlive the snapshot that names it.
use super::{CheckProduct, NativeOptions, TestCache, identity::InstancePlan, session::Prepare};
use hirsel_core_driver::test_inputs::TestLeaf;
use hirsel_core_ids::{ContentHash, DefPath, PackageId, encoding};
use hirsel_core_ir::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct TestPlan {
    pub(super) checked: Result<InstancePlan, String>,
    effective: Option<super::identity::Bindings>,
}

impl TestPlan {
    pub(super) fn refused(_test: DefPath, reason: String) -> Self {
        Self {
            checked: Err(reason),
            effective: None,
        }
    }

    pub(super) fn of(
        test: DefPath,
        product: &CheckProduct,
        options: &NativeOptions,
        prepare: &Prepare,
        leaves: &mut HashSet<Arc<TestLeaf>>,
    ) -> Self {
        let recorded = (prepare.laws || prepare.debug).then_some(prepare.plain_runtime.as_deref());
        let checked =
            match super::TestProduct(product).checked_test_launch(&test, options, recorded, true) {
                Ok(checked) => checked,
                Err(stop) => return Self::refused(test, stop.to_string()),
            };
        let effective = Some(super::identity::bindings(checked.decl, &checked.options));
        let plan = checked.plan(
            product,
            &test,
            &prepare.runner,
            prepare.laws,
            recorded.is_some(),
            Some(leaves),
            prepare.timeout,
        );
        let checked = plan
            .map(|mut planned| {
                if prepare.replay || prepare.corpus_requested {
                    planned.inputs = None;
                    planned.live = Some("requested execution evidence".into());
                }
                planned
            })
            .map_err(|error| error.to_string());
        Self { checked, effective }
    }
}

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    format: u32,
    owner: Option<PackageId>,
    seed: Option<u64>,
    rounds: u64,
    laws: bool,
    coverage: bool,
    timeout: Option<Duration>,
    pub(super) tests: BTreeMap<DefPath, TestPlan>,
}

impl Snapshot {
    const DOMAIN: &'static str = "hirsel.test-snapshot.v1";

    pub(super) fn new(prepare: &Prepare, tests: BTreeMap<DefPath, TestPlan>) -> Self {
        Self {
            format: 1,
            owner: prepare.owner.clone(),
            seed: prepare
                .sim
                .then_some(prepare.seed.unwrap_or(prepare.seed_base)),
            rounds: prepare.seeds,
            laws: prepare.laws,
            coverage: prepare.coverage.is_some(),
            timeout: prepare.timeout,
            tests,
        }
    }

    pub(super) fn digest(bytes: &[u8]) -> ContentHash {
        ContentHash::of_parts(Self::DOMAIN, [bytes])
    }

    pub fn load(cache: &TestCache, digest: ContentHash) -> Option<Self> {
        let bytes = cache.snapshot(digest)?;
        if Self::digest(&bytes) != digest {
            return None;
        }
        let snapshot: Self = hirsel_core_driver::decode(&bytes)?;
        (snapshot.format == 1).then_some(snapshot)
    }

    pub(super) fn write(
        &self,
        cache: Option<&TestCache>,
        force: bool,
        json: bool,
        base: Option<&Self>,
    ) -> io::Result<i32> {
        if base.is_some_and(|base| base.owner != self.owner) {
            return Err(io::Error::other(
                "comparison snapshot belongs to a different package",
            ));
        }
        let root = encoding::hash_fixed(Self::DOMAIN, self)?;
        let mut rows = Vec::new();
        let mut refused = false;
        for round in 0..self.rounds {
            if self.tests.is_empty() {
                break;
            }
            let seed = self.seed.map(|seed| seed + round);
            for (test, plan) in &self.tests {
                let mut row = json!({
                    "test": test.to_string(), "seed": seed, "bindings": plan.effective,
                });
                let (eligible, action, reason) = match &plan.checked {
                    Err(stop) => {
                        refused = true;
                        (false, "refused", stop.as_str())
                    }
                    Ok(plan) => match plan.key(seed) {
                        None => (
                            false,
                            "execute",
                            plan.live.as_deref().unwrap_or("live launch"),
                        ),
                        Some(key) => {
                            row["key"] = json!(key.to_string());
                            match cache {
                                Some(cache) if cache.disputed(key) => {
                                    (false, "execute", "disputed pass")
                                }
                                _ if force => (true, "execute", "forced execution"),
                                Some(cache) => match cache.lookup(key, self.laws, self.coverage) {
                                    Ok(_) => (true, "hit", "matching pass"),
                                    Err(miss @ super::cache::Miss::Disputed) => {
                                        (false, "execute", miss.reason())
                                    }
                                    Err(miss) => (true, "execute", miss.reason()),
                                },
                                None => (true, "execute", "shared pass store unavailable"),
                            }
                        }
                    },
                };
                row["eligible"] = json!(eligible);
                row["action"] = json!(action);
                row["reason"] = json!(reason);
                if let Some(base) = base {
                    let changes = match base.tests.get(test) {
                        None => vec![json!({"test": "added"})],
                        Some(prior) => changes(test, prior, plan),
                    };
                    row["changes"] = json!(changes);
                }
                rows.push(row);
            }
        }
        let mut removed = Vec::new();
        let mut profile = Vec::new();
        if let Some(base) = base {
            removed.extend(
                base.tests
                    .keys()
                    .filter(|test| !self.tests.contains_key(*test))
                    .map(ToString::to_string),
            );
            if (base.seed, base.rounds) != (self.seed, self.rounds) {
                profile.push("seed range");
            }
            if (base.laws, base.coverage) != (self.laws, self.coverage) {
                profile.push("observations");
            }
            if base.timeout != self.timeout {
                profile.push("timeout");
            }
        }
        let mut out = io::stdout().lock();
        if json {
            writeln!(
                out,
                "{}",
                json!({
                    "snapshot": root.to_string(), "tests": rows, "removed": removed, "profile_changes": profile,
                })
            )?;
        } else {
            writeln!(out, "snapshot {root}")?;
            for field in profile {
                writeln!(out, "profile changed: {field}")?;
            }
            for row in rows {
                let test = row["test"].as_str().unwrap();
                let seed = row["seed"]
                    .as_u64()
                    .map_or_else(String::new, |seed| format!(" (seed {seed})"));
                writeln!(
                    out,
                    "{} {test}{seed}: {}",
                    row["action"].as_str().unwrap(),
                    row["reason"].as_str().unwrap()
                )?;
                if let Some(changes) = row["changes"].as_array() {
                    for change in changes {
                        writeln!(out, "  {change}")?;
                    }
                }
            }
            for test in removed {
                writeln!(out, "removed {test}")?;
            }
        }
        Ok(if self.tests.is_empty() {
            2
        } else {
            i32::from(refused)
        })
    }
}

fn changes(test: &DefPath, before: &TestPlan, after: &TestPlan) -> Vec<Value> {
    let (Ok(before), Ok(after)) = (&before.checked, &after.checked) else {
        return if before.checked == after.checked {
            vec![]
        } else {
            vec![json!({"admission": "changed"})]
        };
    };
    let mut changes = Vec::new();
    if before.bindings != after.bindings {
        changes.push(json!({"bindings": "changed"}));
    }
    if before.launch != after.launch {
        changes.push(json!({"launch_profile": "changed"}));
    }
    if before.live != after.live {
        changes.push(json!({"eligibility": "changed"}));
    }
    let prior: BTreeMap<_, _> = before
        .leaves
        .iter()
        .map(|leaf| (&leaf.identity, leaf.as_ref()))
        .collect();
    let live: BTreeMap<_, _> = after
        .leaves
        .iter()
        .map(|leaf| (&leaf.identity, leaf.as_ref()))
        .collect();
    let entry = Identity::plain(test.clone());
    let parents = |leaves: &BTreeMap<&Identity, &TestLeaf>| {
        let mut paths = BTreeMap::from([(entry.clone(), None)]);
        let mut queue = VecDeque::from([entry.clone()]);
        while let Some(id) = queue.pop_front() {
            for child in leaves.get(&id).into_iter().flat_map(|leaf| &leaf.edges) {
                if leaves.contains_key(child) && !paths.contains_key(child) {
                    paths.insert(child.clone(), Some(id.clone()));
                    queue.push_back(child.clone());
                }
            }
        }
        paths
    };
    let live_parents = parents(&live);
    let prior_parents = parents(&prior);
    let chain = |leaf: &Identity, parents: &BTreeMap<Identity, Option<Identity>>| {
        let mut result = vec![leaf];
        while let Some(Some(parent)) = parents.get(*result.last().unwrap()) {
            result.push(parent);
        }
        result.reverse();
        result.into_iter().cloned().collect::<Vec<_>>()
    };
    for (id, new) in &live {
        let mut fields = Vec::new();
        if let Some(old) = prior.get(id) {
            if old.body != new.body {
                fields.push("body");
            }
            if old.annex != new.annex {
                fields.push("annex");
            }
            if old.values != new.values {
                fields.push("constant");
            }
            if old.edges != new.edges {
                fields.push("binding");
            }
        } else {
            fields.push("added");
        }
        if !fields.is_empty() {
            changes.push(
                json!({"instance": id, "changed": fields, "reach": chain(id, &live_parents)}),
            );
        }
    }
    for id in prior.keys().filter(|id| !live.contains_key(*id)) {
        changes.push(
            json!({"instance": id, "changed": ["removed"], "reach": chain(id, &prior_parents)}),
        );
    }
    changes
}
