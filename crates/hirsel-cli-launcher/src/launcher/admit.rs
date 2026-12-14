use super::code_publication;
use super::objects::Records;
use super::recovery::{self, Release};
use super::session::{
    Approvals, Attempt, CodePrefix, Failure, Grants, Green, Group, PublishChild, PublishLimits,
    Summary,
};
use super::{Conn, Readiness};
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, AdmissionStore, AdmittedRelease, ControlConnection,
    NativeSemantics, ObjectKey, ObjectKind, RuntimeRelease, Verdicts, send_release_until,
};
use hirsel_core_driver::code_store::{CodeStore, PUBLISH_RECIPE_STAGE};
use hirsel_core_driver::native::recipe_build::foreign_grant_lines;
use hirsel_core_driver::native::recipe_grants::grant_units;
use hirsel_core_driver::{AssemblyRecord, NativeStop, native::NativeOptions, native::Publication};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::Recipe;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime};

pub fn grant_diff(old: Option<&Recipe>, new: &Recipe) -> Grants {
    let (old, new) = (old.map(grant_units).unwrap_or_default(), grant_units(new));
    Grants {
        added: new.difference(&old).cloned().collect(),
        removed: old.difference(&new).cloned().collect(),
    }
}

pub fn deploy_foreign_lines(recipe: &Recipe, root: ContentHash) -> String {
    let mut output = String::new();
    for line in foreign_grant_lines(recipe, root) {
        output.push_str(&line);
        output.push('\n');
    }
    output
}

pub type Compiler = Arc<dyn Fn(&[String]) -> io::Result<Command> + Send + Sync>;

fn own_compiler() -> io::Result<Compiler> {
    Ok(compiler_at(std::env::current_exe()?))
}

pub(super) fn compiler_at(program: PathBuf) -> Compiler {
    Arc::new(move |args| {
        let mut command = crate::child_env::command(&program, crate::child_env::Kind::Compiler);
        command.args(args);
        Ok(command)
    })
}

pub struct Admission {
    pub(super) protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
    identity: hirsel_core_ids::CompilerIdentity,
    pub(super) tree_limits: TreeLimits,
    diagnostics_bytes: u64,
    publish_limits: PublishLimits,
    store: AdmissionStore,
    passes: Verdicts,
    code: CodeStore,
    records: Arc<Records>,
    state: PathBuf,
    limits: AdmissionLimits,
    compiler: Compiler,
    pub(super) publish: Mutex<()>,
}

impl Admission {
    pub(super) fn recipe_limit(&self) -> usize {
        self.limits.recipe_bytes
    }

    pub(super) fn input_bound(&self) -> u64 {
        let limits = &self.limits;
        limits
            .object_bytes
            .saturating_add(41 * limits.outstanding as u64 + 1)
    }

    pub fn open(
        identity: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        records: Arc<Records>,
        limits: AdmissionLimits,
        staging: u64,
        policy: crate::launch_settings::HostPolicy,
    ) -> io::Result<Self> {
        for scratch in ["assemble", "source"] {
            let dir = state.join(scratch);
            match fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => fs::create_dir(&dir)?,
            }
        }
        let code = state.join("code");
        Ok(Self {
            protected: hirsel_rt_host::os::launcher_paths::LauncherPaths {
                state: state.into(),
                operator: state.join(hirsel_bundled::OPERATOR_SOCKET),
            },
            identity,
            tree_limits: TreeLimits::from(policy),
            diagnostics_bytes: policy.diagnostics_bytes,
            publish_limits: PublishLimits {
                cpu_seconds: policy.place_publish_cpu_seconds,
                memory_bytes: policy.place_publish_memory_bytes,
                wall_ms: policy.place_publish_wall_ms,
            },
            passes: Verdicts::new(identity),
            store: AdmissionStore::open(&code, staging)?,
            code: CodeStore::new(code),
            records,
            state: state.to_owned(),
            limits,
            compiler: own_compiler()?,
            publish: Mutex::new(()),
        })
    }

    #[cfg(test)]
    pub(crate) fn compile_with(mut self, compiler: Compiler) -> Self {
        self.compiler = compiler;
        self
    }

    fn release_memory(&self) {
        hirsel_core_driver::working_sets::release_unused_pages();
        #[cfg(target_env = "gnu")]
        // SAFETY: glibc `malloc_trim(0)` returns free heap arenas to the OS and takes no pointers.
        unsafe {
            libc::malloc_trim(0);
        }
    }

    pub(super) fn under_collection<R>(
        &self,
        action: impl FnOnce(&dyn Fn(ObjectKey) -> bool) -> R,
    ) -> R {
        self.store.under_collection(action)
    }
}

pub(super) enum Note {
    Admitted {
        id: u64,
        attempt: Attempt,
        root: Vec<u8>,
        summary: Summary,
        display: String,
        hub_evidence: Option<hirsel_pkg::root_evidence::RootEvidence>,
    },
    Assembled {
        id: u64,
        attempt: Attempt,
        recovered: Option<Vec<u8>>,
        hub_image: Option<open_publish::Image>,
        description: Option<Vec<u8>>,
        key: [u8; 32],
        digest: Vec<u8>,
        fetch: u64,
        assembly: u64,
        publish: Option<code_publication::Publish>,
    },
    Failed(u64, Attempt, Failure),
}

pub(super) struct HubSource {
    pub image_bytes: u64,
    pub supplied: Vec<[u8; 32]>,
}

enum Local {
    Publication(ContentHash),
    Tree(Tree, Option<[u8; 32]>, Option<HubSource>),
    Recovered(crate::operator::Recovery),
}
pub(super) enum Source {
    Attested(ContentHash, Vec<u8>),
    Recovered(crate::operator::Recovery),
    Publication(ContentHash),
    Tree(Tree, Option<[u8; 32]>, Option<HubSource>),
}

#[cfg(test)]
pub(super) fn fixture_deadline_ms() -> u64 {
    let expiry = std::time::SystemTime::now() + Duration::from_secs(600);
    u64::try_from(
        expiry
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

pub(super) struct Worker {
    pub(super) id: u64,
    pub(super) conn: Option<Conn>,
    pub(super) received: u64,
    pub(super) ending: bool,
    pub(super) shut: bool,
    pub(super) admitted: bool,
    need: NeedReader,
    go: Option<mpsc::Sender<Order>>,
    approval: Option<(Group, ContentHash, Approvals)>,
    pub(super) held: bool,
    pub(super) deadline: Instant,
    cancel: Arc<AtomicBool>,
}

enum Order {
    Assemble(Option<CodePrefix>, bool),
    Resume(Attempt, PolicyDir, Instant),
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct NeedReader {
    left: Option<u64>,
    keys: Vec<ObjectKey>,
    done: bool,
}

const NEED_BATCH: usize = 1 << 16;

pub(super) type PolicyDir = (Option<std::os::fd::OwnedFd>, PathBuf);

impl Worker {
    #[expect(clippy::too_many_arguments, reason = "one worker's whole input")]
    pub(super) fn spawn(
        admission: Arc<Admission>,
        poll: &Readiness,
        id: u64,
        attempt: Attempt,
        group: Group,
        source: Source,
        approvals: Approvals,
        policy_dir: PolicyDir,
        deadline: Instant,
        tell: impl Fn(Note) + Send + 'static,
    ) -> io::Result<Self> {
        let (ours, theirs) = UnixStream::pair()?;
        let (go, gone) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let approval = match &source {
            Source::Attested(root, _) | Source::Publication(root) => {
                Some((group, *root, approvals.clone()))
            }
            _ => None,
        };
        let (conn, attested, local) = match source {
            Source::Attested(root, recipe) => {
                let mut conn = Conn::new(poll, ours)?;
                conn.output.extend_from_slice(&root.0);
                conn.output
                    .extend_from_slice(&(recipe.len() as u64).to_le_bytes());
                conn.output.extend_from_slice(&recipe);
                (Some(conn), Some(root), None)
            }
            Source::Publication(root) => (None, None, Some((Local::Publication(root), ours))),
            Source::Recovered(plan) => (None, None, Some((Local::Recovered(plan), ours))),
            Source::Tree(tree, gate, hub_source) => (
                None,
                None,
                Some((Local::Tree(tree, gate, hub_source), ours)),
            ),
        };
        let cancelled = cancel.clone();
        std::thread::Builder::new()
            .name("hirsel-admit".into())
            .spawn(move || {
                let mut green = None;
                let mut recovered = None;
                let mut hub = None;
                if !matches!(local, Some((Local::Recovered(_), _)))
                    && let Err(why) =
                        crate::toolchain::check_registered_runtime(approvals.recording)
                {
                    return tell(Note::Failed(id, attempt, Failure::Denied(why.to_string())));
                }
                let publication = match local {
                    None => None,
                    Some((Local::Recovered(plan), ours)) => {
                        match recovery::inspect(&plan, &admission.records, policy_dir.0.as_ref()) {
                            Ok(found) => {
                                let root = found.recipe();
                                recovered = Some(found);
                                Some((root, ours))
                            }
                            Err(e) => {
                                return tell(Note::Failed(
                                    id,
                                    attempt,
                                    Failure::Denied(e.to_string()),
                                ));
                            }
                        }
                    }
                    Some((Local::Publication(root), ours)) => Some((root, ours)),
                    Some((Local::Tree(tree, gate, hub_source), ours)) => {
                        if hub_source.is_none()
                            && let Err(why) = lock_roots_allowed(&tree, &approvals.packages)
                        {
                            return tell(Note::Failed(id, attempt, why));
                        }
                        match publish(
                            &admission, &tree, hub_source, gate, &approvals, &cancelled, deadline,
                        ) {
                            None => return,
                            Some(Ok((root, gated, held))) => {
                                green = gated;
                                hub = held;
                                Some((root, ours))
                            }
                            Some(Err(why)) => return tell(Note::Failed(id, attempt, why)),
                        }
                    }
                };
                let trace = hirsel_meter::trace::enabled();
                if trace {
                    hirsel_meter::trace::begin();
                }
                let note = work(
                    &admission,
                    id,
                    attempt,
                    theirs,
                    attested,
                    publication,
                    recovered,
                    green,
                    &approvals,
                    policy_dir,
                    &gone,
                    &cancelled,
                    hub,
                    deadline,
                    &tell,
                );
                if trace {
                    hirsel_meter::trace::finish();
                }
                if let Some(note) = note {
                    tell(note);
                }
            })?;
        Ok(Self {
            id,
            conn,
            received: 0,
            ending: false,
            shut: false,
            admitted: false,
            need: NeedReader::default(),
            go: Some(go),
            approval,
            held: false,
            deadline,
            cancel,
        })
    }

    pub(super) fn hold(&mut self) -> bool {
        self.held = self.admitted && self.approval.is_some() && self.go.is_some();
        self.held
    }

    pub(super) fn matches_approval(
        &self,
        group: &Group,
        root: ContentHash,
        approvals: &Approvals,
    ) -> bool {
        self.held
            && self
                .approval
                .as_ref()
                .is_some_and(|(owner, recipe, approved)| {
                    owner == group && *recipe == root && approved == approvals
                })
    }

    pub(super) fn resume(
        &mut self,
        attempt: Attempt,
        policy_dir: PolicyDir,
        deadline: Instant,
    ) -> bool {
        if self.go.as_ref().is_none_or(|go| {
            go.send(Order::Resume(attempt, policy_dir, deadline))
                .is_err()
        }) {
            return false;
        }
        self.conn = None;
        self.admitted = false;
        self.held = false;
        self.deadline = deadline;
        true
    }

    pub(super) fn assemble(&mut self, prefix: Option<CodePrefix>, describe: bool) {
        if let Some(go) = self.go.take() {
            let _ = go.send(Order::Assemble(prefix, describe));
        }
    }

    pub(super) fn pump(&mut self) -> Vec<(Vec<ObjectKey>, bool)> {
        let Some(conn) = &mut self.conn else {
            return Vec::new();
        };
        conn.flush();
        if self.ending && conn.output.is_empty() && !self.shut {
            let _ = conn.stream.shutdown(std::net::Shutdown::Write);
            self.shut = true;
        }
        conn.fill();
        let mut parts = Vec::new();
        let need = &mut self.need;
        while !need.done {
            let input = &mut conn.input;
            match need.left {
                None => {
                    let Some(count) = input.get(..8) else { break };
                    let count = u64::from_le_bytes(count.try_into().unwrap());
                    input.drain(..8);
                    // u64::MAX is a refusal before Need; the worker's note carries it.
                    need.done = count == u64::MAX;
                    need.left = Some(count);
                }
                Some(0) => {
                    parts.push((std::mem::take(&mut need.keys), true));
                    need.done = true;
                }
                Some(left) => {
                    let Some(frame) = input.get(..33) else { break };
                    let kind = match frame[0] {
                        1 => ObjectKind::Group,
                        2 => ObjectKind::Body,
                        3 => ObjectKind::Annex,
                        4 => ObjectKind::ForeignArchive,
                        5 => ObjectKind::Value,
                        _ => {
                            need.done = true;
                            break;
                        }
                    };
                    let hash = ContentHash(frame[1..].try_into().unwrap());
                    input.drain(..33);
                    need.keys.push(ObjectKey { kind, hash });
                    need.left = Some(left - 1);
                    if left > 1 && need.keys.len() == NEED_BATCH {
                        parts.push((std::mem::take(&mut need.keys), false));
                    }
                }
            }
        }
        if need.done {
            conn.input.clear();
        }
        parts
    }
}

pub(super) fn deadline_from_wall_ms(deadline_ms: u64) -> Option<Instant> {
    let now = Instant::now();
    let wall = SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(deadline_ms))?;
    let left = wall.duration_since(SystemTime::now()).ok()?;
    now.checked_add(left).filter(|deadline| *deadline > now)
}

fn failure(error: AdmissionError) -> Failure {
    match error {
        AdmissionError::RecordingForeign(reason) | AdmissionError::Refused(reason) => {
            Failure::Denied(reason)
        }
        error => Failure::Invalid(error.to_string()),
    }
}

fn exchange_failure(error: AdmissionError) -> Failure {
    match failure(error) {
        Failure::Invalid(text) => Failure::Invalid(format!("admission exchange: {text}")),
        denied => denied,
    }
}

#[path = "tree.rs"]
mod submitted;
pub use submitted::Tree;
#[cfg(test)]
pub(super) use submitted::tree;
pub(super) use submitted::{TreeLimits, lock_roots_allowed};

#[path = "assemble.rs"]
mod assemble;
use assemble::assemble;
#[path = "bounded.rs"]
pub(super) mod bounded;
#[path = "gate.rs"]
pub mod gate;
#[path = "open_publish.rs"]
mod open_publish;
#[path = "published_source.rs"]
mod published_source;
use published_source::View;
#[path = "protocol.rs"]
pub mod protocol;
pub(super) use open_publish::source;

#[path = "envelope.rs"]
mod envelope;
pub(crate) use envelope::launcher_envelope;
pub use envelope::read_envelope;
pub use envelope::write_envelope;

#[expect(
    clippy::type_complexity,
    reason = "the recipe, its gate verdict and a Hub"
)]
fn publish<'a>(
    ad: &Admission,
    tree: &Tree,
    hub: Option<HubSource>,
    gate: Option<[u8; 32]>,
    approvals: &Approvals,
    cancel: &'a AtomicBool,
    deadline: Instant,
) -> Option<Result<(ContentHash, Option<Green>, Option<open_publish::Hub<'a>>), Failure>> {
    let unrun =
        |e: &dyn std::fmt::Display| Some(Err(Failure::Invalid(format!("publish source: {e}"))));
    let limits = match bounded::validate(approvals.publish.unwrap_or(ad.publish_limits)) {
        Ok(limits) => limits,
        Err(why) => return Some(Err(why)),
    };
    if Instant::now() >= deadline {
        return unrun(&"the admission deadline passed");
    }
    let old = approvals.old.as_deref();
    if gate.is_some()
        && let Err(denied) = gate::authority(tree)
    {
        return Some(Err(denied));
    }
    let dir = match gate::scratch(&ad.state, tree) {
        Ok(dir) => dir,
        Err(e) => return unrun(&e),
    };
    let source = dir.path().join("tree");
    let view = match View::open(hub.as_ref(), tree, ad, approvals, dir.path()) {
        Ok(view) => view,
        Err(why) => return Some(Err(why)),
    };
    let packages = view.packages();
    let path = |name: &str| ad.state.join(name).to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        "build".into(),
        "--emit".into(),
        "recipe".into(),
        tree.package.clone(),
        hirsel_pkg::package_lock::FROZEN_FLAG.into(),
        "--store".into(),
        path("compiler"),
        "--package-store".into(),
        packages.to_string_lossy().into_owned(),
        "--code-store".into(),
        path("code"),
    ];
    if let Some(old) = old {
        let old = match old_recipe(ad, old) {
            Ok(recipe) => recipe,
            Err(why) => return Some(Err(why)),
        };
        if let Err(e) = crate::launch_settings::forward_approved(
            &source.join(&tree.package),
            &old.launch,
            &mut args,
        ) {
            return unrun(&e);
        }
    }
    let package = tree.source_package();
    if hub.is_none() || !package.as_ref().is_some_and(|p| p.program.is_some()) {
        for grant in &tree.grants {
            args.extend(["--grant".into(), grant.clone()]);
        }
    }
    for directory in &tree.dirs {
        args.extend(["--dir".into(), directory.clone()]);
    }
    let mut command = match (ad.compiler)(&args) {
        Ok(command) => command,
        Err(e) => return unrun(&e),
    };
    let stage = dir.path().join("code");
    command
        .env(PUBLISH_RECIPE_STAGE, &stage)
        .current_dir(&source);
    view.receipt(&mut command);
    let unit = package.map_or_else(
        || format!("package at {:?}", tree.package),
        |package| package.entry.to_string(),
    );
    let label = format!("publish source {unit}");
    let built = match bounded::run(
        &mut command,
        PublishChild::Build,
        limits,
        cancel,
        deadline,
        Some(65),
        ad.diagnostics_bytes as usize,
        &label,
    )? {
        Ok(run) => run,
        Err(why) => return Some(Err(why)),
    };
    let stderr = String::from_utf8_lossy(&built.stderr);
    let diagnostic = |mut text: String| {
        bounded::truncate_diagnostic(&mut text, ad.diagnostics_bytes as usize);
        text
    };
    match built.status.code() {
        Some(0) => {}
        Some(_) => return Some(Err(Failure::Uncompiled(diagnostic(stderr.into_owned())))),
        None => {
            return Some(Err(Failure::Uncompiled(diagnostic(format!(
                "the compiler ended by {}\n{stderr}",
                built.status
            )))));
        }
    }
    let root = built
        .stdout
        .strip_suffix(b"\n")
        .and_then(|line| std::str::from_utf8(line).ok())
        .and_then(|line| hirsel_core_driver::native::recipe_build::parse_root(line).ok());
    let Some(root) = root else {
        return Some(Err(Failure::Invalid(
            "publish source printed no recipe".into(),
        )));
    };
    let held = match view.hub(root, ad, approvals, cancel, deadline) {
        Ok(held) => held,
        Err(why) => return Some(Err(why)),
    };
    let green = match gate {
        None => None,
        Some(digest) => {
            match gate::gate(
                &ad.compiler,
                &ad.state,
                packages,
                tree,
                &source,
                limits,
                cancel,
                deadline,
                ad.diagnostics_bytes as usize,
            )? {
                Err(why) => return Some(Err(why)),
                Ok(gate::Verdict::Red(rows)) => return Some(Err(Failure::Red(rows))),
                Ok(gate::Verdict::Lost) => {
                    return Some(Err(Failure::GateLost(
                        "the compiler's session was lost while the law gate ran".into(),
                    )));
                }
                Ok(gate::Verdict::Green) => Some(Green {
                    tree: digest.to_vec(),
                    root: Vec::new(),
                    toolchain: ad.identity.0.0.to_vec(),
                }),
            }
        }
    };
    Some(
        store_source_recipe(ad, stage, root)
            .map_err(|e| Failure::Invalid(format!("publish source: {e}")))
            .map(|root| {
                let green = green.map(|green| Green {
                    root: root.0.to_vec(),
                    ..green
                });
                (root, green, held)
            }),
    )
}

fn store_source_recipe(
    ad: &Admission,
    stage: PathBuf,
    root: ContentHash,
) -> io::Result<ContentHash> {
    let mut bytes = Vec::new();
    let limit = ad.limits.recipe_bytes;
    CodeStore::new(stage)
        .open(ObjectKind::Recipe, root)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "recipe exceeds its byte limit",
        ));
    }
    Ok(ad.code.put(ObjectKind::Recipe, &bytes)?.hash)
}

#[path = "admit_work.rs"]
mod worker;
use worker::work;

impl Admission {
    pub(super) fn recording_source(&self, assembly: &[u8]) -> Result<ContentHash, Failure> {
        let key = assembly
            .try_into()
            .map(ContentHash)
            .map_err(|_| Failure::Invalid("invalid capture assembly".into()))?;
        let ordinary = self
            .records
            .assembly(key)
            .map_err(|e| Failure::Invalid(e.to_string()))?;
        if ordinary.recording {
            return Err(Failure::Denied("the selection already records".into()));
        }
        let recipe = ordinary
            .read_recipe(&self.code)
            .map_err(|e| Failure::Invalid(e.to_string()))?;
        if !super::sealed::Entry::recipe(&recipe.launch.grants).is_empty() {
            return Err(Failure::Denied(
                "recorded starts cannot receive secret rights".into(),
            ));
        }
        crate::tape_cli::portable::check_key().map_err(|e| Failure::Denied(e.to_string()))?;
        Ok(ordinary.recipe)
    }
}

#[cfg(test)]
#[path = "test_installation.rs"]
pub(in crate::launcher) mod test_installation;

#[cfg(test)]
#[path = "publication_receipt_law.rs"]
mod receipt_law;

#[path = "admission_summary.rs"]
mod admission_summary;
use admission_summary::{old_recipe, summary};

pub(super) fn waker(write: std::os::fd::OwnedFd) -> io::Result<Arc<File>> {
    use std::os::fd::AsRawFd;
    // SAFETY: fcntl on an owned descriptor.
    unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    Ok(Arc::new(File::from(write)))
}

pub(super) fn wake(file: &File) {
    let _ = (&*file).write(&[1]);
}
