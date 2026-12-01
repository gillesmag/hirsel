//! What the retained native closure and its concrete launch can replay.
use super::{CheckedLaunch, Runner, SEED_ENV};
use hirsel_core_driver::native::EntryDecl;
use hirsel_core_driver::test_inputs::{TestLeaf, retained_test_closure, test_launch_inputs};
use hirsel_core_driver::{CheckProduct, NativeOptions, NativeStop, Reachable};
use hirsel_core_ids::{ContentHash, DefPath};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Bindings {
    parameters: Vec<(String, String)>,
    mask: u64,
    root_limit: u64,
    directories: Vec<String>,
    env: Option<String>,
    foreign: std::collections::BTreeSet<String>,
}

pub(super) fn bindings(decl: &EntryDecl, options: &NativeOptions) -> Bindings {
    Bindings {
        parameters: decl
            .parameters
            .iter()
            .map(|parameter| (parameter.name.clone(), parameter.ty.clone()))
            .collect(),
        mask: options.grant_mask,
        root_limit: options.root_limit,
        directories: options
            .directories
            .iter()
            .map(|directory| {
                let read_only = hirsel_core_ids::launch::read_only_dir_path(directory);
                if std::path::Path::new(read_only.unwrap_or(directory)).is_absolute() {
                    if read_only.is_some() {
                        return "<inherited read-only directory>".into();
                    }
                    "<inherited directory>".into()
                } else {
                    directory.clone()
                }
            })
            .collect(),
        env: options
            .env_patterns
            .as_ref()
            .map(|patterns| patterns.text()),
        foreign: options.foreign_grants.clone(),
    }
}

pub(super) fn live_reason(
    product: &CheckProduct,
    decl: &EntryDecl,
    reached: &Reachable<'_>,
    options: &NativeOptions,
    runner: &Runner,
    recorded: bool,
) -> Option<&'static str> {
    if !matches!(runner, Runner::Native) {
        return Some("external runner");
    }
    if options.replay.is_some()
        || options.logical_charge_report.is_some()
        || options.recording && !recorded
    {
        return Some("requested execution evidence");
    }
    if reached.native_foreign_functions(product).next().is_some() {
        return Some("native foreign reach");
    }
    for parameter in &decl.parameters {
        match parameter.foreign_interface() {
            Some(interface) if product.contains_foreign_module(interface) => {
                continue;
            }
            Some(_) => return Some("native foreign grant"),
            None => (),
        }
        let kind = parameter.ty.strip_prefix("core@1/core/").unwrap_or("");
        match kind {
            "Args" => (),
            "Tasks" if granted(options, kind) => (),
            "Stdout" | "Stderr" if granted(options, kind) => {
                return Some("host output stream");
            }
            "Env" if granted(options, kind) => {
                if !options.env_patterns.as_ref().is_some_and(|patterns| {
                    patterns
                        .text()
                        .split(',')
                        .all(|pattern| pattern == SEED_ENV)
                }) {
                    return Some("caller environment grant");
                }
            }
            "Tasks" | "Stdout" | "Stderr" | "Env" => return Some("unbound entry provider"),
            _ => return Some("live entry provider"),
        }
    }
    if std::env::vars_os().any(|(name, _)| {
        let name = name.to_string_lossy();
        name.starts_with("LD_")
            || name.starts_with("DYLD_")
            || matches!(
                name.as_ref(),
                "HIRSEL_UNTIED"
                    | "HIRSEL_OPERATOR_FD"
                    | "HIRSEL_LAUNCH_IMAGE"
                    | "HIRSEL_PROFILE"
                    | "HIRSEL_PROFILE_MEM"
                    | "HIRSEL_UNIT_OBSERVE"
                    | "HIRSEL_TAPE_ORDER_ONLY"
                    | "HIRSEL_CAPTURE_OUTPUTS_V1"
                    | "HIRSEL_RT_RANDOM_TEST"
                    | "HIRSEL_ALLOC"
                    | "HIRSEL_UDP_MEASURE_CLOCK"
                    | "HIRSEL_TEST_METER_OUT"
                    | "HIRSEL_COVERAGE_WARM"
            )
    }) {
        return Some("ambient runtime override");
    }
    None
}

fn granted(options: &NativeOptions, kind: &str) -> bool {
    hirsel_pkg::grant::kind(kind).is_some_and(|bit| options.grant_mask & (1 << bit) != 0)
}

pub(super) fn test_key(
    test: &DefPath,
    decl: &EntryDecl,
    address: ContentHash,
    leaves: &[TestLeaf],
    foreign: &[ContentHash],
    launch: ContentHash,
    options: &NativeOptions,
    laws: bool,
    timeout: Option<Duration>,
) -> Result<ContentHash, NativeStop> {
    Ok(hirsel_core_driver::native::key(
        "hirsel.test-fixed-inputs.v1",
        &(
            test,
            decl,
            address,
            leaves,
            foreign,
            launch,
            hirsel_core_driver::native_entry::policy(options),
            hirsel_core_ids::launch::TEST_SCHEDULE_ENV,
            laws,
            timeout,
        ),
    )?)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct InstancePlan {
    pub inputs: Option<ContentHash>,
    pub live: Option<String>,
    pub leaves: Vec<Arc<TestLeaf>>,
    pub bindings: ContentHash,
    pub launch: ContentHash,
}

impl InstancePlan {
    pub(super) fn key(&self, seed: Option<u64>) -> Option<ContentHash> {
        let inputs = self.inputs?;
        let seed = seed.map(u64::to_le_bytes);
        Some(ContentHash::of_parts(
            "hirsel.test-pass.v2",
            [
                inputs.0.as_slice(),
                seed.as_ref().map_or(&[][..], |bytes| bytes.as_slice()),
            ],
        ))
    }
}

impl CheckedLaunch<'_> {
    pub(super) fn plan(
        &self,
        product: &CheckProduct,
        test: &DefPath,
        runner: &Runner,
        laws: bool,
        recorded: bool,
        shared: Option<&mut HashSet<Arc<TestLeaf>>>,
        timeout: Option<Duration>,
    ) -> Result<InstancePlan, NativeStop> {
        let explain = shared.is_some();
        let (decl, options, reached) = (self.decl, &self.options, &self.reached);
        let mut live =
            live_reason(product, decl, reached, options, runner, recorded).map(str::to_owned);
        let (leaves, outside) = if explain || live.is_none() {
            retained_test_closure(product, reached)?
        } else {
            (Vec::new(), None)
        };
        live = live.or(outside);
        let bindings = hirsel_core_driver::native::key(
            "hirsel.test-bindings.v1",
            &hirsel_core_driver::native_entry::policy(options),
        )?;
        let launch = if explain || live.is_none() {
            let (launch, hirsel_launcher) = test_launch_inputs(product, reached, options)?;
            if !hirsel_launcher && live.is_none() {
                live = Some("unverified executable startup".into());
            }
            launch
        } else {
            ContentHash::default()
        };
        let foreign = if explain || live.is_none() {
            product.admit_test_foreign(reached, options)?
        } else {
            Vec::new()
        };
        let inputs = if live.is_none() {
            Some(test_key(
                test,
                decl,
                reached.address(test)?,
                &leaves,
                &foreign,
                launch,
                options,
                laws,
                timeout,
            )?)
        } else {
            None
        };
        // A snapshot needs each closure in order, but overlapping closures can
        // share the complete leaf (including its source annex and bindings).
        let leaves = shared.map_or_else(Vec::new, |shared| {
            leaves
                .into_iter()
                .map(|leaf| {
                    if let Some(existing) = shared.get(&leaf) {
                        return Arc::clone(existing);
                    }
                    let leaf = Arc::new(leaf);
                    shared.insert(Arc::clone(&leaf));
                    leaf
                })
                .collect()
        });
        Ok(InstancePlan {
            inputs,
            live,
            leaves,
            bindings,
            launch,
        })
    }
}
