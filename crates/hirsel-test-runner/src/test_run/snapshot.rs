//! Immutable inputs for test explanation. A pass can outlive the snapshot that names it.
use super::{CheckProduct, NativeOptions, TestCache, identity::InstancePlan, session::Prepare};
use hirsel_core_driver::NativeStop;
use hirsel_core_driver::store::remote::verdict::Domain;
use hirsel_core_driver::test_inputs::TestLeaf;
use hirsel_core_ids::{CompilerIdentity, ContentHash, DefPath, PackageId, encoding};
use hirsel_core_ir::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, VecDeque};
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
        leaves: &mut Leaves,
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

/// Every distinct leaf of a snapshot's closures, once. Overlapping closures
/// name a shared leaf (with its source annex and bindings) by its index.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct Leaves {
    table: Vec<Arc<TestLeaf>>,
    #[serde(skip)]
    index: HashMap<Arc<TestLeaf>, u32>,
}

impl Leaves {
    pub(super) fn intern(&mut self, leaf: TestLeaf) -> Result<u32, NativeStop> {
        if let Some(&at) = self.index.get(&leaf) {
            return Ok(at);
        }
        let at = u32::try_from(self.table.len()).map_err(|_| {
            NativeStop::Entry("a test snapshot holds more leaves than it can index".into())
        })?;
        let leaf = Arc::new(leaf);
        self.table.push(Arc::clone(&leaf));
        self.index.insert(leaf, at);
        Ok(at)
    }

    /// The leaves `plan` names, by identity.
    fn of<'a>(&'a self, plan: &InstancePlan) -> BTreeMap<&'a Identity, &'a TestLeaf> {
        plan.leaves
            .iter()
            .map(|&at| {
                let leaf = self.table[at as usize].as_ref();
                (&leaf.identity, leaf)
            })
            .collect()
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
    leaves: Leaves,
    pub(super) tests: BTreeMap<DefPath, TestPlan>,
}

impl Snapshot {
    const DOMAIN: &'static str = "hirsel.test-snapshot.v2";
    const FORMAT: u32 = 2;

    pub(super) fn new(
        prepare: &Prepare,
        leaves: Leaves,
        tests: BTreeMap<DefPath, TestPlan>,
    ) -> Self {
        Self {
            format: Self::FORMAT,
            owner: prepare.owner.clone(),
            seed: prepare
                .sim
                .then_some(prepare.seed.unwrap_or(prepare.seed_base)),
            rounds: prepare.seeds,
            laws: prepare.laws,
            coverage: prepare.coverage.is_some(),
            timeout: prepare.timeout,
            leaves,
            tests,
        }
    }

    /// The digest a snapshot's canonical bytes are printed and stored under.
    fn digest(bytes: &[u8]) -> ContentHash {
        ContentHash::of_stream(Self::DOMAIN, bytes.len() as u64, |digest| {
            digest.write_all(bytes)
        })
        .expect("a snapshot's bytes hash")
    }

    /// A stored snapshot of this format. Another format's is refused.
    pub fn load(cache: &TestCache, digest: ContentHash) -> Option<Self> {
        let bytes = cache.snapshot(digest)?;
        if Self::digest(&bytes) != digest {
            return None;
        }
        let snapshot: Self = hirsel_core_driver::decode(&bytes)?;
        (snapshot.format == Self::FORMAT).then_some(snapshot)
    }

    #[cfg(test)]
    pub(super) fn only_claim(&self, compiler: CompilerIdentity) -> super::cache::Claim {
        let inst = self
            .tests
            .values()
            .next()
            .unwrap()
            .checked
            .as_ref()
            .unwrap();
        super::cache::Claim {
            config: inst.inputs.unwrap(),
            domain: Domain::host(compiler),
            epoch: inst.epoch,
        }
    }

    /// Print the plan and store it in `cache` under the printed digest, so a
    /// later `--since DIGEST` compares against it.
    pub(super) fn write(
        &self,
        cache: Option<&TestCache>,
        compiler: CompilerIdentity,
        force: bool,
        json: bool,
        base: Option<&Self>,
    ) -> io::Result<i32> {
        if base.is_some_and(|base| base.owner != self.owner) {
            return Err(io::Error::other(
                "comparison snapshot belongs to a different package",
            ));
        }
        let mut bytes = Vec::with_capacity(encoding::fixed_size(self)? as usize);
        encoding::write_fixed(&mut bytes, self)?;
        let root = Self::digest(&bytes);
        if let Some(cache) = cache
            && let Err(error) = cache.save_snapshot(root, &bytes)
        {
            eprintln!("hirsel: could not store test snapshot {root}: {error}");
        }
        drop(bytes);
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
                                Some(cache) => {
                                    let claim = super::cache::Claim {
                                        config: plan.inputs.expect("a keyed plan carries inputs"),
                                        domain: Domain::host(compiler),
                                        epoch: plan.epoch,
                                    };
                                    match cache.lookup(key, &claim, self.laws, self.coverage) {
                                        Ok(_) => (true, "hit", "matching pass"),
                                        Err(miss @ super::cache::Miss::Disputed) => {
                                            (false, "execute", miss.reason())
                                        }
                                        Err(miss) => (true, "execute", miss.reason()),
                                    }
                                }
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
                        Some(prior) => changes(test, (&base.leaves, prior), (&self.leaves, plan)),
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
        let exit = if self.tests.is_empty() {
            2
        } else {
            i32::from(refused)
        };
        let mut out = hirsel_guard::output::stdout().lock();
        if json {
            let result = json!({
                "snapshot": root.to_string(),
                "tests": rows,
                "removed": removed,
                "profile_changes": profile,
            });
            let mut env = hirsel_envelope::Envelope::ok(
                "test",
                hirsel_envelope::ContractMode::Read,
                Some(result),
            );
            if exit == 0 {
                env.outcome =
                    hirsel_envelope::Outcome::new("Explained", hirsel_envelope::Effect::None);
            } else if self.tests.is_empty() {
                env.fail_simple(
                    hirsel_envelope::RefusalCode::NoTests,
                    hirsel_envelope::ExitClass::Invalid,
                    hirsel_envelope::DiagnosticKind::Input,
                    "no tests found",
                    hirsel_envelope::RetryPolicy::None,
                    None,
                );
            } else {
                let diagnostics: Vec<_> = rows
                    .iter()
                    .filter(|row| row["action"] == "refused")
                    .map(|row| {
                        let test = row["test"].as_str().unwrap_or("test");
                        let reason = row["reason"].as_str().unwrap_or("refused");
                        hirsel_envelope::Diagnostic::error(
                            hirsel_envelope::DiagnosticKind::Refusal,
                            hirsel_envelope::RefusalCode::TestFailed,
                            format!("{test}: {reason}"),
                        )
                    })
                    .collect();
                env.fail_with_exit(
                    exit,
                    hirsel_envelope::Refusal::new(
                        hirsel_envelope::RefusalCode::TestFailed,
                        hirsel_envelope::ExitClass::Negative,
                        "one or more tests were refused during explanation",
                        hirsel_envelope::RetryPolicy::None,
                        None,
                    ),
                    diagnostics,
                );
            }
            env.normalize();
            writeln!(out, "{}", serde_json::to_string(&env)?)?;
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
        Ok(exit)
    }
}

fn changes(
    test: &DefPath,
    (base, before): (&Leaves, &TestPlan),
    (leaves, after): (&Leaves, &TestPlan),
) -> Vec<Value> {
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
    let prior = base.of(before);
    let live = leaves.of(after);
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
