//! G-68 A7: check seeded workspaces by brute force, following Cargo’s `resolver-tests`.
//!
//! Each seed builds a workspace of at most six identities. An identity may be a member, may
//! have up to three published roots in the store, and may be a toolchain package (`reservation@1`
//! or `telemetry@1`, which bind only std). Members bind each other by path, published roots
//! exactly, and toolchain packages by toolchain edge. Published roots bind earlier roots
//! exactly or by floor, and the workspace may select a root. The oracle is packages.md section 5
//! step 4, written here from the spec rather than from the resolver. The brute-force enumerator
//! tries every assignment of at most one root per identity (a published root, the member, or
//! none) and keeps those that the section's binding rules accept.
//!
//! Bug law: `Resolution::resolve` accepts exactly when the enumerator finds an assignment. There
//! is never more than one, because builds never solve. An accepted resolution binds every
//! identity the closure reaches to that assignment's root and binds nothing else. A refusal is
//! of a class that the oracle finds violated. A diamond prints `hirsel update` exactly when some
//! recorded root satisfies every edge. The lock an accepted resolution writes passes
//! `--frozen` after the workspace is read again from disk.
//!
//! `HIRSEL_RESOLVER_SEEDS=N` runs N seeds starting at `HIRSEL_RESOLVER_FIRST` (default: just
//! after the PR set) as a campaign. A failure prints its seed and model, the run checks every
//! seed and then lists the failing ones; replay a seed with
//! `HIRSEL_RESOLVER_SEEDS=1 HIRSEL_RESOLVER_FIRST=<seed>`.

use crate::package_content::{Binding, Content, Id, Root, Source};
use crate::package_lock::Lock;
use crate::package_manifest::name::Version;
use crate::package_resolve::Resolution;
use crate::package_sources::PackageSources;
use crate::package_workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SMOKE: std::ops::Range<u64> = 0..500;
const TOOLCHAIN: [&str; 2] = ["reservation", "telemetry"];

/// SplitMix64: small, seeded and stable across platforms.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.next().is_multiple_of(n)
    }
}

/// A version of the identity's major: `MAJOR.minor.patch`, with `-rc.1` when `pre`.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Ver {
    minor: u32,
    patch: u32,
    pre: bool,
}

impl Ver {
    fn pick(rng: &mut Rng, major: u32) -> Self {
        let (minor, patch, pre) = if major == 0 {
            [(1, 0, false), (1, 2, false), (2, 0, false), (2, 1, true)][rng.below(4)]
        } else {
            [(0, 0, false), (1, 0, false), (2, 0, false), (3, 0, true)][rng.below(4)]
        };
        Self { minor, patch, pre }
    }

    fn text(self, major: u32) -> String {
        let pre = if self.pre { "-rc.1" } else { "" };
        format!("{major}.{}.{}{pre}", self.minor, self.patch)
    }
}

/// Where an edge to an identity lands.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Target {
    Member,
    Release(usize),
}

#[derive(Clone, Copy, Debug)]
enum Edge {
    Toolchain(usize),
    /// A member's path binding to another member.
    Path(usize),
    /// Exactly this release: a member's `Published` binding or a release's exact binding.
    Exact(usize),
    /// A release's floor binding, tested against this release and bound at its version.
    Floor(usize),
}

#[derive(Clone, Debug)]
struct Package {
    name: String,
    major: u32,
    toolchain: bool,
    member: Option<(Ver, Vec<Edge>)>,
}

#[derive(Clone, Debug)]
struct Release {
    id: usize,
    version: Ver,
    edges: Vec<Edge>,
}

#[derive(Clone, Debug)]
struct Model {
    packages: Vec<Package>,
    releases: Vec<Release>,
    selections: BTreeMap<usize, usize>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Class {
    Clash,
    Version,
    Diamond,
    Accept,
}

fn generate(seed: u64) -> Model {
    let mut rng = Rng(seed);
    let count = 2 + rng.below(5);
    let mut names = TOOLCHAIN.iter();
    let mut packages: Vec<Package> = (0..count)
        .map(|k| {
            let toolchain = if rng.one_in(5) { names.next() } else { None };
            let (name, major) = match toolchain {
                Some(name) => (name.to_string(), 1),
                None => (format!("fixture.test/p{k}"), u32::from(!rng.one_in(3))),
            };
            Package {
                name,
                major,
                toolchain: toolchain.is_some(),
                member: None,
            }
        })
        .collect();
    let mut order = Vec::new();
    for (k, package) in packages.iter().enumerate() {
        if !package.toolchain {
            order.extend(std::iter::repeat_n(k, rng.below(4)));
        }
    }
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i + 1));
    }
    let mut releases: Vec<Release> = Vec::new();
    for id in order {
        let mut edges = Vec::new();
        for (j, package) in packages.iter().enumerate() {
            if j == id || !rng.one_in(3) {
                continue;
            }
            if package.toolchain {
                edges.push(Edge::Toolchain(j));
                continue;
            }
            let earlier: Vec<usize> = (0..releases.len())
                .filter(|r| releases[*r].id == j)
                .collect();
            if !earlier.is_empty() {
                let r = earlier[rng.below(earlier.len())];
                edges.push(if rng.one_in(3) {
                    Edge::Exact(r)
                } else {
                    Edge::Floor(r)
                });
            }
        }
        releases.push(Release {
            id,
            version: Ver::pick(&mut rng, packages[id].major),
            edges,
        });
    }
    let members: Vec<bool> = packages
        .iter()
        .map(|package| rng.one_in(if package.toolchain { 6 } else { 2 }))
        .collect();
    let members: Vec<bool> = if members.contains(&true) {
        members
    } else {
        (0..count).map(|k| k == 0).collect()
    };
    for k in 0..count {
        if !members[k] {
            continue;
        }
        let mut edges = Vec::new();
        for (j, package) in packages.iter().enumerate() {
            if j == k || !rng.one_in(2) {
                continue;
            }
            let published: Vec<usize> = (0..releases.len())
                .filter(|r| releases[*r].id == j)
                .collect();
            if package.toolchain {
                edges.push(Edge::Toolchain(j));
            } else if members[j] && j > k && (published.is_empty() || rng.one_in(2)) {
                edges.push(Edge::Path(j));
            } else if !published.is_empty() {
                edges.push(Edge::Exact(published[rng.below(published.len())]));
            }
        }
        packages[k].member = Some((Ver::pick(&mut rng, packages[k].major), edges));
    }
    let mut selections = BTreeMap::new();
    for (k, package) in packages.iter().enumerate() {
        let published: Vec<usize> = (0..releases.len())
            .filter(|r| releases[*r].id == k)
            .collect();
        if package.member.is_none() && !published.is_empty() && rng.one_in(2) {
            selections.insert(k, published[rng.below(published.len())]);
        }
    }
    Model {
        packages,
        releases,
        selections,
    }
}

impl Model {
    fn id(&self, k: usize) -> Id {
        Id {
            name: self.packages[k].name.clone(),
            major: self.packages[k].major,
        }
    }

    /// A toolchain package is bound only under its own name.
    fn alias(&self, k: usize) -> String {
        if self.packages[k].toolchain {
            self.packages[k].name.clone()
        } else {
            format!("d{k}")
        }
    }

    fn target(&self, edge: Edge) -> usize {
        match edge {
            Edge::Toolchain(k) | Edge::Path(k) => k,
            Edge::Exact(r) | Edge::Floor(r) => self.releases[r].id,
        }
    }

    fn version(&self, k: usize, target: Target) -> Ver {
        match target {
            Target::Member => self.packages[k].member.as_ref().unwrap().0,
            Target::Release(r) => self.releases[r].version,
        }
    }

    /// Section 5's accept rule, for an edge to identity `k` and the root `target`. A member's
    /// root is never a release's: its source bytes differ.
    fn accepts(&self, k: usize, edge: Edge, target: Target) -> bool {
        match edge {
            Edge::Exact(r) => target == Target::Release(r),
            Edge::Floor(r) => {
                let bound = self.releases[r].version;
                let actual = self.version(k, target);
                target == Target::Release(r)
                    || (!actual.pre
                        && (actual.minor, actual.patch) >= (bound.minor, bound.patch)
                        && (self.packages[k].major != 0 || actual.minor == bound.minor))
            }
            Edge::Toolchain(_) | Edge::Path(_) => unreachable!("not a published edge"),
        }
    }

    /// Every node reached from the members when an edge to identity `k` recording release `r`
    /// lands on `land(k, r)`. None when an edge lands nowhere.
    fn walk(&self, land: impl Fn(usize, usize) -> Option<Target>) -> Option<Closure> {
        let mut closure = Closure::default();
        let mut pending: Vec<&[Edge]> = self
            .packages
            .iter()
            .filter_map(|package| package.member.as_ref().map(|(_, edges)| &edges[..]))
            .collect();
        while let Some(edges) = pending.pop() {
            for &edge in edges {
                match edge {
                    Edge::Toolchain(k) => {
                        closure.toolchain.insert(k);
                    }
                    Edge::Path(_) => {}
                    Edge::Exact(r) | Edge::Floor(r) => {
                        let k = self.releases[r].id;
                        closure.requirements.entry(k).or_default().push(edge);
                        if let Target::Release(reached) = land(k, r)?
                            && closure.releases.insert(reached)
                        {
                            pending.push(&self.releases[reached].edges);
                        }
                    }
                }
            }
        }
        Some(closure)
    }

    /// The root that section 5 fixes for identity `k`, if a member or selection fixes one.
    fn fixed(&self, k: usize) -> Option<Target> {
        if self.packages[k].member.is_some() {
            Some(Target::Member)
        } else {
            self.selections.get(&k).map(|r| Target::Release(*r))
        }
    }

    /// One root per version: distinct roots claiming identity `k` at one version.
    fn two_roots(&self, k: usize, edges: &[Edge], closure: &Closure) -> bool {
        let mut claims = Vec::new();
        if let Some(target) = self.fixed(k) {
            claims.push((self.version(k, target), target));
        }
        for &edge in edges {
            let (Edge::Exact(r) | Edge::Floor(r)) = edge else {
                unreachable!()
            };
            if let Edge::Floor(_) = edge {
                let bound = Ver {
                    pre: false,
                    ..self.releases[r].version
                };
                claims.push((bound, Target::Release(r)));
            }
            if closure.releases.contains(&r) {
                claims.push((self.releases[r].version, Target::Release(r)));
            }
        }
        let mut named = BTreeMap::new();
        claims
            .into_iter()
            .any(|(version, target)| *named.entry(version).or_insert(target) != target)
    }

    fn recorded(edges: &[Edge]) -> BTreeSet<usize> {
        edges
            .iter()
            .map(|edge| match edge {
                Edge::Exact(r) | Edge::Floor(r) => *r,
                _ => unreachable!(),
            })
            .collect()
    }

    fn clash(&self, closure: &Closure) -> bool {
        closure
            .toolchain
            .iter()
            .any(|k| self.packages[*k].member.is_some())
    }

    /// The brute-force enumerator: every assignment of at most one root per identity that
    /// section 5 step 4 accepts.
    fn enumerate(&self) -> Vec<Vec<Option<Target>>> {
        let candidates: Vec<Vec<Option<Target>>> = (0..self.packages.len())
            .map(|k| {
                let mut options = vec![None];
                if self.packages[k].member.is_some() {
                    options.push(Some(Target::Member));
                }
                options.extend(
                    (0..self.releases.len())
                        .filter(|r| self.releases[*r].id == k)
                        .map(|r| Some(Target::Release(r))),
                );
                options
            })
            .collect();
        let mut digits = vec![0; candidates.len()];
        let mut valid = Vec::new();
        loop {
            let assignment: Vec<_> = digits
                .iter()
                .zip(&candidates)
                .map(|(digit, options)| options[*digit])
                .collect();
            if self.admits(&assignment) {
                valid.push(assignment);
            }
            let Some(k) = (0..digits.len()).find(|k| digits[*k] + 1 < candidates[*k].len()) else {
                return valid;
            };
            digits[k] += 1;
            digits[..k].fill(0);
        }
    }

    fn admits(&self, assignment: &[Option<Target>]) -> bool {
        let Some(closure) = self.walk(|k, _| assignment[k]) else {
            return false;
        };
        if self.clash(&closure) {
            return false;
        }
        (0..self.packages.len()).all(|k| {
            let member = self.packages[k].member.is_some();
            let Some(edges) = closure.requirements.get(&k) else {
                return assignment[k] == member.then_some(Target::Member);
            };
            let Some(target) = assignment[k] else {
                return false;
            };
            let bound = match self.fixed(k) {
                Some(fixed) => fixed == target,
                None => Self::recorded(edges)
                    .into_iter()
                    .map(Target::Release)
                    .eq([target]),
            };
            bound
                && !self.two_roots(k, edges, &closure)
                && edges.iter().all(|edge| self.accepts(k, *edge, target))
        })
    }

    /// Every selection map that `hirsel update` could leave: under its selected graph, each
    /// identity whose edges record more than one root selects the candidate of highest version
    /// that every edge accepts, no other identity is selected, and no two recorded roots of an
    /// identity claim one version. Members are never selected.
    fn fixed_points(&self) -> Vec<BTreeMap<usize, usize>> {
        let choices: Vec<(usize, Vec<Option<usize>>)> = (0..self.packages.len())
            .filter(|k| self.packages[*k].member.is_none())
            .map(|k| {
                let mut options = vec![None];
                options.extend(
                    (0..self.releases.len())
                        .filter(|r| self.releases[*r].id == k)
                        .map(Some),
                );
                (k, options)
            })
            .collect();
        let mut digits = vec![0; choices.len()];
        let mut points = Vec::new();
        loop {
            let chosen: BTreeMap<usize, usize> = digits
                .iter()
                .zip(&choices)
                .filter_map(|(digit, (k, options))| options[*digit].map(|r| (*k, r)))
                .collect();
            if self.settles(&chosen) {
                points.push(chosen);
            }
            let Some(i) = (0..digits.len()).find(|i| digits[*i] + 1 < choices[*i].1.len()) else {
                return points;
            };
            digits[i] += 1;
            digits[..i].fill(0);
        }
    }

    fn settles(&self, chosen: &BTreeMap<usize, usize>) -> bool {
        let closure = self
            .walk(|k, r| {
                Some(match (&self.packages[k].member, chosen.get(&k)) {
                    (Some(_), _) => Target::Member,
                    (None, Some(selected)) => Target::Release(*selected),
                    (None, None) => Target::Release(r),
                })
            })
            .unwrap();
        // SemVer precedence within one major: a prerelease sorts below its release.
        let precedence = |r: usize| {
            let v = self.releases[r].version;
            (v.minor, v.patch, !v.pre)
        };
        (0..self.packages.len()).all(|k| {
            if self.packages[k].member.is_some() {
                return true;
            }
            let Some(edges) = closure.requirements.get(&k) else {
                return !chosen.contains_key(&k);
            };
            let recorded = Self::recorded(edges);
            let mut claims = BTreeMap::new();
            let conflict = edges.iter().any(|edge| {
                let (Edge::Exact(r) | Edge::Floor(r)) = *edge else {
                    unreachable!()
                };
                let mut named = |version: Ver| *claims.entry(version).or_insert(r) != r;
                let bound = matches!(edge, Edge::Floor(_))
                    && named(Ver {
                        pre: false,
                        ..self.releases[r].version
                    });
                bound | named(self.releases[r].version)
            });
            if conflict {
                return false;
            }
            if recorded.len() == 1 {
                return !chosen.contains_key(&k);
            }
            let best = recorded
                .iter()
                .copied()
                .filter(|r| {
                    edges
                        .iter()
                        .all(|edge| self.accepts(k, *edge, Target::Release(*r)))
                })
                .max_by_key(|r| precedence(*r));
            best.is_some() && chosen.get(&k) == best.as_ref()
        })
    }

    /// The selected graph's rule violations, each identity's bound root when it has one, and
    /// for a diamond whether some recorded root satisfies every edge.
    fn judge(&self) -> Judgement {
        let closure = self
            .walk(|k, r| Some(self.fixed(k).unwrap_or(Target::Release(r))))
            .unwrap();
        let mut judgement = Judgement::default();
        if self.clash(&closure) {
            judgement.violations.insert(Class::Clash);
        }
        for (&k, edges) in &closure.requirements {
            if self.two_roots(k, edges, &closure) {
                judgement.violations.insert(Class::Version);
            }
            let recorded = Self::recorded(edges);
            let target = match self.fixed(k) {
                Some(target) => target,
                None if recorded.len() == 1 => Target::Release(*recorded.first().unwrap()),
                None => {
                    judgement.violations.insert(Class::Diamond);
                    judgement.hints.insert(
                        k,
                        recorded.iter().any(|r| {
                            edges
                                .iter()
                                .all(|edge| self.accepts(k, *edge, Target::Release(*r)))
                        }),
                    );
                    continue;
                }
            };
            if !edges.iter().all(|edge| self.accepts(k, *edge, target)) {
                judgement.violations.insert(Class::Accept);
            }
            judgement.bound.insert(k, target);
        }
        judgement.toolchain = closure.toolchain;
        judgement
    }
}

#[derive(Default)]
struct Closure {
    releases: BTreeSet<usize>,
    toolchain: BTreeSet<usize>,
    requirements: BTreeMap<usize, Vec<Edge>>,
}

#[derive(Default)]
struct Judgement {
    violations: BTreeSet<Class>,
    bound: BTreeMap<usize, Target>,
    hints: BTreeMap<usize, bool>,
    toolchain: BTreeSet<usize>,
}

/// The workspace on disk, with every release installed in the store.
struct Built {
    roots: Vec<Root>,
    store: PathBuf,
    member: PathBuf,
    members: Vec<String>,
}

fn build(model: &Model, dir: &Path) -> Built {
    let store_path = dir.join("store");
    let store = PackageSources::new(Some(store_path.clone())).unwrap();
    let mut roots: Vec<Root> = Vec::new();
    for (r, release) in model.releases.iter().enumerate() {
        let bindings = release
            .edges
            .iter()
            .map(|edge| {
                let binding = match *edge {
                    Edge::Toolchain(_) => Binding::Toolchain,
                    Edge::Exact(t) => Binding::Exact(roots[t]),
                    Edge::Floor(t) => Binding::Floor {
                        tested: roots[t],
                        minor: model.releases[t].version.minor,
                        patch: model.releases[t].version.patch,
                    },
                    Edge::Path(_) => unreachable!(),
                };
                let k = model.target(*edge);
                (model.alias(k), (model.id(k), binding))
            })
            .collect();
        let k = release.id;
        let content = Content {
            assets: Default::default(),
            comptime: Default::default(),
            id: model.id(k),
            version: Version::parse(&release.version.text(model.packages[k].major)).unwrap(),
            min_hirsel: crate::package_content::encoding_first_reader(),
            bindings,
            files: BTreeMap::from([(
                format!("p{k}.hirsel"),
                Source {
                    module: vec![format!("p{k}")],
                    bytes: format!("// release {r}\n").into(),
                },
            )]),
            foreign: BTreeMap::new(),
        };
        let (root, encoded) = content.inventory().unwrap().encode().unwrap();
        Content::decode_as(&bytes::Bytes::from(encoded.clone()), false).unwrap();
        store.cache.install_entry(root, &encoded).unwrap();
        roots.push(root);
    }
    let workspace = dir.join("ws");
    let mut members = Vec::new();
    for (k, package) in model.packages.iter().enumerate() {
        let Some((version, edges)) = &package.member else {
            continue;
        };
        members.push(format!("\"m{k}\""));
        let directory = workspace.join(format!("m{k}"));
        std::fs::create_dir_all(&directory).unwrap();
        let dependencies: Vec<String> = edges
            .iter()
            .map(|edge| {
                let j = model.target(*edge);
                let (name, major) = (&model.packages[j].name, model.packages[j].major);
                let binding = match *edge {
                    Edge::Toolchain(_) => "Toolchain(".to_string(),
                    Edge::Path(_) => format!("Path(path: \"../m{j}\", "),
                    Edge::Exact(r) => {
                        format!("Published(root: \"{}\", locator: Store, ", roots[r])
                    }
                    Edge::Floor(_) => unreachable!(),
                };
                format!(
                    "(\"{}\", {binding}package: \"{name}\", major: {major}, authority: []))",
                    model.alias(j)
                )
            })
            .collect();
        let minimum = if package.toolchain {
            ""
        } else {
            " min_hirsel: \"0.5.0\","
        };
        std::fs::write(
            directory.join("hirsel.hcfg"),
            format!(
                "pkg_v1.Package(name: \"{}\", version: \"{}\",{minimum} charge: ChargeV1, \
                 sources: [(\"m{k}.hirsel\", \"m{k}\")], dependencies: [{}])",
                package.name,
                version.text(package.major),
                dependencies.join(", ")
            ),
        )
        .unwrap();
        std::fs::write(
            directory.join(format!("m{k}.hirsel")),
            format!("// member {k}\n"),
        )
        .unwrap();
    }
    let member = workspace.join(members[0].trim_matches('"'));
    let built = Built {
        roots,
        store: store_path,
        member,
        members,
    };
    write_workspace(model, &built);
    built
}

/// The workspace manifest: its members and `model`'s selections.
fn write_workspace(model: &Model, built: &Built) {
    let selections: Vec<String> = model
        .selections
        .iter()
        .map(|(k, r)| {
            format!(
                "(\"{}\", Selection(root: \"{}\", locator: Store))",
                model.id(*k),
                built.roots[*r]
            )
        })
        .collect();
    std::fs::write(
        built.member.parent().unwrap().join("hirsel.hcfg"),
        format!(
            "pkg_v1.Workspace(members: [{}], selections: Some([{}]))",
            built.members.join(", "),
            selections.join(", ")
        ),
    )
    .unwrap();
}

fn class(refusal: &str) -> Class {
    if refusal.contains("is bound both to the toolchain") {
        Class::Clash
    } else if refusal.contains(" is two roots:\n") {
        Class::Version
    } else if refusal.contains(" is bound to more than one root:") {
        Class::Diamond
    } else if refusal.contains(", but ")
        && (refusal.contains(" requires ") || refusal.contains(" exactly"))
    {
        Class::Accept
    } else {
        panic!("an unclassified refusal: {refusal}")
    }
}

fn resolve(built: &Built) -> Result<Resolution, String> {
    let workspace = Workspace::discover(&built.member).unwrap().unwrap();
    let store = PackageSources::new(Some(built.store.clone())).unwrap();
    Resolution::resolve(workspace, store, true).map_err(|error| error.to_string())
}

/// One seed: the settle law on the generated workspace, then the select law.
fn check(seed: u64) -> (Result<(), Class>, Option<Result<(), Class>>) {
    let model = generate(seed);
    let context = format!("seed {seed}: {model:#?}");
    check_model(&model, &context)
}

fn check_model(model: &Model, context: &str) -> (Result<(), Class>, Option<Result<(), Class>>) {
    let dir = tempfile::tempdir().unwrap();
    let built = build(model, dir.path());
    let settled = settle(model, &built, context);
    (settled, select(model, &built, context))
}

/// `hirsel update`'s choice (packages.md section 12, update step 2) against every fixed point:
/// `select` accepts exactly when one exists, an accepted selection is one, and resolving with it
/// again agrees with the oracle. None when `select` refuses.
fn select(model: &Model, built: &Built, context: &str) -> Option<Result<(), Class>> {
    let workspace = Workspace::discover(&built.member).unwrap().unwrap();
    let store = PackageSources::new(Some(built.store.clone())).unwrap();
    let mut registry = crate::registry_select::Registry::new(&store).unwrap();
    let trial = (BTreeMap::new(), Default::default());
    let mut fetched = BTreeSet::new();
    let points = model.fixed_points();
    let chosen = crate::package_resolve::select(
        &workspace,
        &store,
        trial,
        None,
        &mut fetched,
        &mut registry,
        |_| false,
    );
    let (selections, _, _) = match chosen {
        Ok(chosen) => chosen,
        Err(refusal) => {
            assert!(
                points.is_empty(),
                "{context}\nselect refused, but {points:?} settle: {refusal}"
            );
            return None;
        }
    };
    let chosen: BTreeMap<usize, usize> = selections
        .iter()
        .map(|(id, (root, _))| {
            let k = (0..model.packages.len())
                .find(|k| model.id(*k) == *id)
                .unwrap();
            let r = built.roots.iter().position(|r| r == root).unwrap();
            (k, r)
        })
        .collect();
    assert!(
        points.contains(&chosen),
        "{context}
select chose {chosen:?}, but the fixed points are {points:?}"
    );
    let selected = Model {
        selections: chosen,
        ..model.clone()
    };
    write_workspace(&selected, built);
    Some(settle(
        &selected,
        built,
        &format!(
            "{context}
with the selections {:?}",
            selected.selections
        ),
    ))
}

/// The settle law: the outcome of resolving, accepted or refused with the resolver's class.
fn settle(model: &Model, built: &Built, context: &str) -> Result<(), Class> {
    let valid = model.enumerate();
    assert!(valid.len() <= 1, "{context}\nbuilds never solve: {valid:?}");
    let judgement = model.judge();
    assert_eq!(
        valid.is_empty(),
        !judgement.violations.is_empty(),
        "{context}\nthe enumerator and the judgement disagree"
    );
    match resolve(&built) {
        Ok(resolution) => {
            assert!(
                judgement.violations.is_empty(),
                "{context}\naccepted, but the oracle finds {:?}",
                judgement.violations
            );
            let assignment = &valid[0];
            for (k, target) in assignment.iter().enumerate() {
                let bound = resolution.published.get(&model.id(k));
                match (target, judgement.bound.get(&k)) {
                    (Some(Target::Release(r)), Some(_)) => assert_eq!(
                        bound,
                        Some(&built.roots[*r]),
                        "{context}\n{} is bound to the wrong root",
                        model.id(k)
                    ),
                    (Some(Target::Member), Some(_)) => assert!(bound.is_some(), "{context}"),
                    _ => assert_eq!(
                        bound,
                        None,
                        "{context}\n{} is bound but unreached",
                        model.id(k)
                    ),
                }
            }
            let toolchain: BTreeSet<Id> =
                judgement.toolchain.iter().map(|k| model.id(*k)).collect();
            assert_eq!(resolution.toolchain, toolchain, "{context}");
            Lock::compare(&resolution, hirsel_pkg::package_lock::Mode::UPDATE)
                .unwrap()
                .commit(&resolution.workspace)
                .unwrap();
            let again = resolve(&built).unwrap_or_else(|error| panic!("{context}\n{error}"));
            if let Err(error) = Lock::compare(&again, hirsel_pkg::package_lock::Mode::FROZEN) {
                panic!("{context}\nthe lock does not re-resolve byte-identically: {error}");
            }
            Ok(())
        }
        Err(refusal) => {
            let class = class(&refusal);
            assert!(
                judgement.violations.contains(&class),
                "{context}\nrefused as {class:?}, but the oracle finds {:?}: {refusal}",
                judgement.violations
            );
            if class == Class::Diamond {
                let (&k, &hint) = judgement
                    .hints
                    .iter()
                    .find(|(k, _)| refusal.starts_with(&format!("{} is bound", model.id(**k))))
                    .unwrap_or_else(|| panic!("{context}\nno diamond on that identity: {refusal}"));
                assert_eq!(
                    refusal.contains("hirsel update"),
                    hint,
                    "{context}\n{} diamond repair hint: {refusal}",
                    model.id(k)
                );
            }
            Err(class)
        }
    }
}

#[test]
fn resolution_agrees_with_the_brute_force_oracle() {
    let read = |name: &str| std::env::var(name).ok().map(|v| v.parse::<u64>().unwrap());
    let seeds = match read("HIRSEL_RESOLVER_SEEDS") {
        None => SMOKE,
        Some(count) => {
            let first = read("HIRSEL_RESOLVER_FIRST").unwrap_or(SMOKE.end);
            first..first + count
        }
    };
    let smoke = seeds == SMOKE;
    let mut seen = BTreeMap::<Option<Class>, usize>::new();
    let mut selected = BTreeMap::<Option<Option<Class>>, usize>::new();
    let mut failed = Vec::new();
    for seed in seeds {
        // A failing seed has already printed its seed and model; the campaign goes on so the
        // final report names every failing seed in the window.
        match std::panic::catch_unwind(|| check(seed)) {
            Ok((settled, chosen)) => {
                *seen.entry(settled.err()).or_default() += 1;
                *selected.entry(chosen.map(Result::err)).or_default() += 1;
            }
            Err(_) => failed.push(seed),
        }
    }
    eprintln!("outcomes: {seen:?}\nselect outcomes: {selected:?}");
    assert!(
        failed.is_empty(),
        "{} failing seed(s):\n{}",
        failed.len(),
        failed
            .iter()
            .map(|seed| format!("seed {seed}: failed"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    if smoke {
        for class in [
            None,
            Some(Class::Clash),
            Some(Class::Version),
            Some(Class::Diamond),
            Some(Class::Accept),
        ] {
            assert!(
                seen.contains_key(&class),
                "no seed reaches {class:?}: {seen:?}"
            );
        }
        assert!(
            selected.contains_key(&Some(None)),
            "no selection resolves: {selected:?}"
        );
    }
}

#[test]
fn select_settles_displaced_diamonds_and_conflicts() {
    let ver = |minor, patch| Ver {
        minor,
        patch,
        pre: false,
    };
    let pkg = |k: usize, major, member| Package {
        name: format!("fixture.test/p{k}"),
        major,
        toolchain: false,
        member,
    };
    let rel = |id, minor, patch, edges| Release {
        id,
        version: ver(minor, patch),
        edges,
    };
    let mem = |edges| Some((ver(1, 0), edges));
    let chain = |r0_patch| Model {
        packages: vec![
            pkg(0, 1, mem(vec![Edge::Exact(3)])),
            pkg(1, 0, None),
            pkg(2, 1, None),
        ],
        releases: vec![
            rel(1, 1, r0_patch, vec![]),
            rel(2, 1, 0, vec![Edge::Floor(0)]),
            rel(1, 1, 0, vec![Edge::Floor(1)]),
            rel(2, 2, 0, vec![Edge::Floor(2)]),
        ],
        selections: BTreeMap::from([(2, 1)]),
    };
    let displaced_conflict = Model {
        packages: vec![
            pkg(0, 1, mem(vec![Edge::Exact(4)])),
            pkg(1, 1, mem(vec![Edge::Exact(3)])),
            pkg(2, 1, None),
            pkg(3, 1, None),
            pkg(4, 1, None),
        ],
        releases: vec![
            rel(2, 0, 0, vec![]),
            rel(3, 0, 0, vec![Edge::Exact(0)]),
            rel(2, 1, 0, vec![Edge::Exact(1)]),
            rel(2, 2, 0, vec![]),
            rel(4, 0, 0, vec![Edge::Floor(2)]),
        ],
        selections: BTreeMap::new(),
    };
    // Minimized seed 127015 (r0 and r2 collide at 0.1.0), non-collision oscillation (0.1.2 > 0.1.0),
    // and an exact conflict hidden behind a displaced candidate.
    for (name, model) in [
        ("seed 127015 minimized", chain(0)),
        ("oscillating displacement", chain(2)),
        ("conflict behind displaced candidate", displaced_conflict),
    ] {
        let (_, chosen) = check_model(&model, name);
        assert_eq!(chosen, Some(Ok(())), "{name}: expected selection to settle");
    }
}
