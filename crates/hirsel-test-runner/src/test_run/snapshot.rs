//! Immutable inputs for test explanation. A pass can outlive the snapshot that names it.
use super::{CheckProduct, NativeOptions, TestCache, identity::InstancePlan, session::Prepare};
use hirsel_core_driver::NativeStop;
use hirsel_core_driver::remote::verdict::Domain;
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
    pub(super) fn refused(reason: String) -> Self {
        Self {
            checked: Err(reason),
            effective: None,
        }
    }

    pub(super) fn of(
        test: &DefPath,
        product: &CheckProduct,
        options: &NativeOptions,
        prepare: &Prepare,
        leaves: &mut Leaves,
    ) -> Self {
        let recorded =
            (prepare.laws || prepare.debug.is_some()).then_some(prepare.plain_runtime.as_deref());
        let checked =
            match super::TestProduct(product).checked_test_launch(test, options, recorded, true) {
                Ok(checked) => checked,
                Err(stop) => return Self::refused(stop.to_string()),
            };
        let effective = Some(super::identity::bindings(checked.decl, &checked.options));
        let plan = checked.plan(
            product,
            test,
            &prepare.runner,
            prepare.laws,
            recorded.is_some(),
            Some(leaves),
        );
        let checked = plan
            .map(|mut planned| {
                if prepare.rebound.is_some() {
                    planned.inputs = None;
                    planned.live = Some("live rebound directory".into());
                } else if prepare.replay || prepare.corpus_requested {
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
    laws: bool,
    coverage: bool,
    timeout: Option<Duration>,
    leaves: Leaves,
    plans: Vec<TestPlan>,
    rows: Vec<(DefPath, Option<u64>, usize)>,
}

impl Snapshot {
    const DOMAIN: &'static str = "hirsel.test-snapshot.v3";
    const FORMAT: u32 = 3;

    pub(super) fn new(
        prepare: &Prepare,
        mut plan: impl FnMut(&DefPath, bool, &mut Leaves) -> TestPlan,
    ) -> Self {
        let mut leaves = Leaves::default();
        let mut plans = Vec::new();
        let mut refs = BTreeMap::new();
        let rows = prepare
            .instances
            .iter()
            .map(|(test, seed)| {
                // With one engine and fixed request inputs, only seed presence
                // changes the effective launch configuration. The key uses its value.
                let at = *refs.entry((test, seed.is_some())).or_insert_with(|| {
                    let at = plans.len();
                    plans.push(plan(test, seed.is_some(), &mut leaves));
                    at
                });
                (test.clone(), *seed, at)
            })
            .collect();
        Self {
            format: Self::FORMAT,
            owner: prepare.owner.clone(),
            laws: prepare.laws,
            coverage: prepare.coverage.is_some(),
            timeout: prepare.timeout,
            leaves,
            plans,
            rows,
        }
    }

    pub fn selection(&self) -> Vec<(String, Option<u64>)> {
        self.rows
            .iter()
            .map(|(test, seed, _)| (test.to_string(), *seed))
            .collect()
    }

    /// The digest a snapshot's canonical bytes are printed and stored under.
    fn digest(bytes: &[u8]) -> ContentHash {
        ContentHash::of_stream(Self::DOMAIN, bytes.len() as u64, |digest| {
            digest.write_all(bytes)
        })
        .expect("a snapshot's bytes hash")
    }

    /// A stored snapshot of this format. Another format's is refused.
    pub fn load(cache: &TestCache, digest: ContentHash) -> io::Result<Option<Self>> {
        let Some(bytes) = cache.snapshot(digest) else {
            return Ok(None);
        };
        if !bytes.starts_with(&Self::FORMAT.to_le_bytes()) {
            return Err(io::Error::other("unsupported test snapshot format"));
        }
        if Self::digest(&bytes) != digest {
            return Err(io::Error::other("test snapshot digest mismatch"));
        }
        hirsel_core_driver::decode(&bytes)
            .filter(|snapshot: &Self| {
                snapshot
                    .rows
                    .iter()
                    .all(|(_, _, at)| *at < snapshot.plans.len())
                    && snapshot
                        .plans
                        .iter()
                        .filter_map(|plan| plan.checked.as_ref().ok())
                        .flat_map(|plan| &plan.leaves)
                        .all(|&at| (at as usize) < snapshot.leaves.table.len())
            })
            .map(Some)
            .ok_or_else(|| io::Error::other("invalid test snapshot"))
    }

    #[cfg(test)]
    pub(super) fn only_claim(&self, compiler: CompilerIdentity) -> super::cache::Claim {
        let inst = self.plans[self.rows[0].2].checked.as_ref().unwrap();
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
        allow_empty: bool,
        rebindings: Option<&super::DirRebindings>,
    ) -> io::Result<i32> {
        if base.is_some_and(|base| base.owner != self.owner) {
            return Err(io::Error::other(
                "comparison snapshot belongs to a different package",
            ));
        }
        let mut bytes = Vec::with_capacity(encoding::fixed_size(self)? as usize);
        encoding::write_fixed(&mut bytes, self)?;
        let root = Self::digest(&bytes);
        let root = match rebindings {
            Some(bindings) => hirsel_core_driver::native::key(
                "hirsel.local-rebound-test-plan.v1",
                &(root, bindings),
            )?,
            None => root,
        };
        if rebindings.is_none()
            && let Some(cache) = cache
            && let Err(error) = cache.save_snapshot(root, &bytes)
        {
            eprintln!("hirsel: could not store test snapshot {root}: {error}");
        }
        drop(bytes);
        let prior = base.map(|base| {
            base.rows
                .iter()
                .map(|(test, seed, at)| ((test, *seed), &base.plans[*at]))
                .collect::<BTreeMap<_, _>>()
        });
        let mut rows = Vec::new();
        let mut refused = false;
        for (test, seed, at) in &self.rows {
            let seed = *seed;
            let plan = &self.plans[*at];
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
            if let (Some(base), Some(prior)) = (base, &prior) {
                let changes = match prior.get(&(test, seed)) {
                    None => vec![json!({"test": "added"})],
                    Some(prior) => changes(test, (&base.leaves, prior), (&self.leaves, plan)),
                };
                row["changes"] = json!(changes);
            }
            rows.push(row);
        }
        let mut removed = Vec::new();
        let mut profile = Vec::new();
        if let Some(base) = base {
            let current: std::collections::BTreeSet<_> = self
                .rows
                .iter()
                .map(|(test, seed, _)| (test, *seed))
                .collect();
            removed.extend(
                base.rows
                    .iter()
                    .filter(|(test, seed, _)| !current.contains(&(test, *seed)))
                    .map(|(test, seed, _)| json!({"test": test.to_string(), "seed": seed})),
            );
            if (base.laws, base.coverage) != (self.laws, self.coverage) {
                profile.push("observations");
            }
            if base.timeout != self.timeout {
                profile.push("timeout");
            }
        }
        let no_tests = self.rows.is_empty() && !allow_empty;
        let exit = if no_tests { 2 } else { i32::from(refused) };
        let mut out = hirsel_guard::output::stdout().lock();
        if json {
            let mut result = json!({
                "snapshot": root.to_string(),
                "tests": rows,
                "removed": removed,
                "profile_changes": profile,
            });
            if let Some(rebindings) = rebindings {
                result["rebindings"] = json!(rebindings);
            }
            let mut env = hirsel_envelope::Envelope::ok(
                "test",
                hirsel_envelope::ContractMode::Read,
                Some(result),
            );
            if exit == 0 {
                env.outcome =
                    hirsel_envelope::Outcome::new("Explained", hirsel_envelope::Effect::None);
            } else if no_tests {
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
            for row in removed {
                let test = row["test"].as_str().unwrap();
                if let Some(seed) = row["seed"].as_u64() {
                    writeln!(out, "removed {test} (seed {seed})")?;
                } else {
                    writeln!(out, "removed {test}")?;
                }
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
