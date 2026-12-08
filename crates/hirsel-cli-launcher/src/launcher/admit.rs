//! Streamed admission (docs/spec/launch.md "The launcher", "Publish and assemble"): each
//! attempt runs the code-admission verifier on a worker thread over a socket pair, so the
//! state loop keeps serving child ends and fences while an upload or an assembly runs.
//! The verifier, its reservations and the assembly path are those of local admission; only
//! the byte transport is the session's `AdmitData` chunks. A bounded child publishes
//! submitted source under the host's caches before admission.
use super::code_publication;
use super::objects::Records;
use super::recovery::{self, Release};
use super::session::{
    Approvals, Attempt, CodePrefix, Failure, Grants, Green, PublishChild, PublishLimits, Summary,
};
use super::{Conn, Readiness};
use hirsel_core_driver::code_admission::{
    AdmissionError, AdmissionLimits, AdmissionStore, AdmittedRelease, ControlConnection,
    NativeSemantics, ObjectKey, ObjectKind, RuntimeRelease, Verdicts, send_release_until,
};
use hirsel_core_driver::code_store::{CodeStore, PUBLISH_RECIPE_STAGE};
use hirsel_core_driver::native::recipe_build::foreign_grant_lines;
use hirsel_core_driver::native::recipe_grants::grant_units;
use hirsel_core_driver::{AssemblyRecord, NativeOptions, NativeStop, Publication};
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

/// The authority `new`'s grants give that `old`'s do not, and the authority they drop.
pub fn grant_diff(old: Option<&Recipe>, new: &Recipe) -> Grants {
    let (old, new) = (old.map(grant_units).unwrap_or_default(), grant_units(new));
    Grants {
        added: new.difference(&old).cloned().collect(),
        removed: old.difference(&new).cloned().collect(),
    }
}

/// The Foreign confirmation lines a deploy of `recipe` prints before it runs.
pub fn deploy_foreign_lines(recipe: &Recipe, root: ContentHash) -> String {
    let mut output = String::new();
    for line in foreign_grant_lines(recipe, root) {
        output.push_str(&line);
        output.push('\n');
    }
    output
}

/// How the launcher starts the compiler for submitted source: a `hirsel` command with the
/// given arguments. The launcher runs its own executable, which is `hirsel`.
pub type Compiler = Arc<dyn Fn(&[String]) -> io::Result<Command> + Send + Sync>;

fn own_compiler() -> io::Result<Compiler> {
    Ok(compiler_at(std::env::current_exe()?))
}

/// The compiler at `program`, with the compiler's environment (`crate::child_env`).
pub(super) fn compiler_at(program: PathBuf) -> Compiler {
    Arc::new(move |args| {
        let mut command = crate::child_env::command(&program, crate::child_env::Kind::Compiler);
        command.args(args);
        Ok(command)
    })
}

/// The admission side of the launcher's stores: the code store with its staging, and the
/// assembly records the image store shares with launches.
pub struct Admission {
    pub(super) protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
    identity: hirsel_core_ids::CompilerIdentity,
    pub(super) tree_limits: TreeLimits,
    diagnostics_bytes: u64,
    publish_limits: PublishLimits,
    store: AdmissionStore,
    passes: Mutex<Arc<Verdicts>>,
    code: CodeStore,
    records: Arc<Records>,
    state: PathBuf,
    limits: AdmissionLimits,
    compiler: Compiler,
    /// The compiler identity a green gate names; `None` reads this executable's.
    toolchain: Option<ContentHash>,
    /// Held from cache lookup or record publication until the worker tells the loop.
    /// Collection takes the same lock and drains the worker notes before removing records.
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
        // Scratch of attempts a lost launcher left behind.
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
            passes: Mutex::new(Arc::new(Verdicts::default())),
            store: AdmissionStore::open(&code, staging)?,
            code: CodeStore::new(code),
            records,
            state: state.to_owned(),
            limits,
            compiler: own_compiler()?,
            toolchain: None,
            publish: Mutex::new(()),
        })
    }

    /// This admission, compiling submitted source with `compiler`.
    #[cfg(test)]
    pub(crate) fn compile_with(mut self, compiler: Compiler) -> Self {
        self.compiler = compiler;
        self
    }

    /// This admission, naming `toolchain` as the compiler identity of a green gate.
    #[cfg(test)]
    pub fn toolchain(mut self, toolchain: ContentHash) -> Self {
        self.toolchain = Some(toolchain);
        self
    }

    /// Drop any cached verification closure and return freed allocator pages to the OS
    /// after an admission attempt finishes, so a long-lived launcher does not retain
    /// peak admission/assembly RSS while idle.
    fn release_memory(&self) {
        *self.passes.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(Verdicts::default());
        hirsel_core_driver::working_sets::release_unused_pages();
        #[cfg(target_env = "gnu")]
        // SAFETY: glibc `malloc_trim(0)` returns free heap arenas to the OS and takes no pointers.
        unsafe {
            libc::malloc_trim(0);
        }
    }

    /// Run `action` under the admission store's collection lock, with the code objects
    /// reserved by admissions in flight.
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
        hub_roots: Option<Vec<[u8; 32]>>,
    },
    Assembled {
        id: u64,
        attempt: Attempt,
        recovered: Option<Vec<u8>>,
        hub_image: Option<open_publish::Image>,
        key: [u8; 32],
        digest: Vec<u8>,
        fetch: u64,
        assembly: u64,
        publish: Option<code_publication::Publish>,
    },
    Failed(u64, Attempt, Failure),
}

/// Where the worker's recipe comes from.
enum Local {
    Publication(ContentHash),
    Tree(Tree, Option<[u8; 32]>, Option<u64>),
    Recovered(crate::operator::Recovery),
}
pub(super) enum Source {
    /// The host streams the exchange; the loop holds this end of the pair.
    Attested(ContentHash, Vec<u8>),
    /// The launcher's own code store sends it.
    Recovered(crate::operator::Recovery),
    Publication(ContentHash),
    /// The worker publishes this source into the code store, which then sends it. With
    /// the tree's digest, the law gate runs on it first.
    Tree(Tree, Option<[u8; 32]>, Option<u64>),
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

/// The loop's handle on one admitting attempt. Dropping it cancels the attempt: the worker
/// sees its exchange end or its `Assemble` channel close, and drops its staging.
pub(super) struct Worker {
    pub(super) id: u64,
    /// The loop's end of an attested exchange.
    pub(super) conn: Option<Conn>,
    pub(super) received: u64,
    pub(super) ending: bool,
    pub(super) shut: bool,
    pub(super) admitted: bool,
    need: NeedReader,
    go: Option<mpsc::Sender<Option<CodePrefix>>>,
    /// Set when the loop drops the attempt; a running compile is killed.
    cancel: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// The worker's single Need on the exchange: a u64 count, then that many 33-byte keys.
#[derive(Default)]
struct NeedReader {
    left: Option<u64>,
    keys: Vec<ObjectKey>,
    done: bool,
}

/// Keys per `Need` event, well inside one session frame.
const NEED_BATCH: usize = 1 << 16;

/// The group's directory as the launcher opened it, `None` while the group has none, and its
/// path for refusals: Exec policy files are read beneath the descriptor, never by the path.
pub(super) type PolicyDir = (Option<std::os::fd::OwnedFd>, PathBuf);

impl Worker {
    /// Begin admitting `attempt` on a new worker thread.
    #[expect(clippy::too_many_arguments, reason = "one worker's whole input")]
    pub(super) fn spawn(
        admission: Arc<Admission>,
        poll: &Readiness,
        id: u64,
        attempt: Attempt,
        source: Source,
        approvals: Approvals,
        policy_dir: PolicyDir,
        deadline: Instant,
        tell: impl Fn(Note) + Send + 'static,
    ) -> io::Result<Self> {
        let (ours, theirs) = UnixStream::pair()?;
        let (go, gone) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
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
            Source::Tree(tree, gate, image_bytes) => (
                None,
                None,
                Some((Local::Tree(tree, gate, image_bytes), ours)),
            ),
        };
        let cancelled = cancel.clone();
        std::thread::Builder::new()
            .name("hirsel-admit".into())
            .spawn(move || {
                let mut green = None;
                let mut recovered = None;
                let mut hub = None;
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
                    Some((Local::Tree(tree, gate, image_bytes), ours)) => {
                        let roots = match lock_roots_allowed(&tree, &approvals.packages) {
                            Ok(roots) => roots,
                            Err(why) => return tell(Note::Failed(id, attempt, why)),
                        };
                        if let Some(image_bytes) = image_bytes {
                            hub = Some(open_publish::Hub {
                                roots,
                                image_bytes,
                                limits: approvals.publish.unwrap_or(admission.publish_limits),
                                cancel: &cancelled,
                                deadline,
                            });
                        }
                        match publish(
                            &admission,
                            &tree,
                            hub.as_ref(),
                            gate,
                            &approvals,
                            &cancelled,
                            deadline,
                        ) {
                            None => return,
                            Some(Ok((root, gated))) => {
                                green = gated;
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
                    hirsel_core_driver::exec_launch::PolicyDir {
                        dir: policy_dir.0.as_ref().map(std::os::fd::AsFd::as_fd),
                        display: &policy_dir.1,
                    },
                    &gone,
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
            cancel,
        })
    }

    /// Let the worker assemble; with a code prefix, its answer waits on the publish.
    pub(super) fn assemble(&mut self, prefix: Option<CodePrefix>) {
        if let Some(go) = self.go.take() {
            let _ = go.send(prefix);
        }
    }

    /// Move queued input to the worker, close its input after `AdmitEnd`, and read its
    /// Need; answer the `Need` parts now complete.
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

/// A verifier or upload failure inside the exchange, with its wire phase attached.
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
#[path = "protocol.rs"]
pub mod protocol;
pub(super) use open_publish::source;

#[path = "envelope.rs"]
mod envelope;
pub(crate) use envelope::launcher_envelope;
pub use envelope::read_envelope;
pub use envelope::write_envelope;

fn source_package(tree: &Tree) -> Option<hirsel_pkg::package_manifest::Package> {
    let package = Path::new(&tree.package);
    let manifest = package
        .strip_prefix(".")
        .unwrap_or(package)
        .join(hirsel_pkg::package_dir::MANIFEST);
    tree.files
        .iter()
        .find(|(name, _)| Path::new(name) == manifest)
        .and_then(|(_, bytes)| hirsel_pkg::package_manifest::Manifest::parse(bytes, &manifest).ok())
        .and_then(|manifest| manifest.package)
}

/// Publish `tree` into the launcher's code store with `hirsel build --emit recipe`, run on
/// a fresh copy of the tree under the host's compiler and package stores, and return its
/// recipe root. The recipe stays private until the compiler exits successfully and, when
/// `gate` holds the tree's digest, the law gate is green on the same scratch; the green
/// verdict is returned beside the root. Both children run under `approvals.publish` (or the
/// host policy's `host.places.publish.*` limits). `None` is a cancelled compile.
fn publish(
    ad: &Admission,
    tree: &Tree,
    hub: Option<&open_publish::Hub<'_>>,
    gate: Option<[u8; 32]>,
    approvals: &Approvals,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Option<Result<(ContentHash, Option<Green>), Failure>> {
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
    // The gate's authority check costs no compile, so it comes first.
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
        path("packages"),
        "--code-store".into(),
        path("code"),
    ];
    // Source recompiles the group's program under its current recipe allowances.
    // The verifier and host still check the resulting recipe and group memory.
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
    let package = source_package(tree);
    // A Hub checks the built recipe against the request even when its grants come
    // from the manifest.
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
    let green = match gate {
        None => None,
        Some(digest) => {
            match gate::gate(
                &ad.compiler,
                &ad.state,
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
                Ok(gate::Verdict::Green) => {
                    let toolchain = ad.toolchain.unwrap_or(ad.identity.0);
                    Some(Green {
                        tree: digest.to_vec(),
                        root: Vec::new(),
                        toolchain: toolchain.0.to_vec(),
                    })
                }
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
                (root, green)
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

fn nanos(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// One attempt, from its recipe to its assembly record. A `None` answer is a cancel.
#[expect(clippy::too_many_arguments, reason = "one worker's whole input")]
fn work(
    ad: &Admission,
    id: u64,
    attempt: Attempt,
    peer: UnixStream,
    attested: Option<ContentHash>,
    publication: Option<(ContentHash, UnixStream)>,
    recovered: Option<recovery::Verified>,
    green: Option<Green>,
    approvals: &Approvals,
    policy_dir: hirsel_core_driver::exec_launch::PolicyDir<'_>,
    go: &mpsc::Receiver<Option<CodePrefix>>,
    hub: Option<open_publish::Hub<'_>>,
    deadline: Instant,
    tell: &impl Fn(Note),
) -> Option<Note> {
    let fail = |why| Some(Note::Failed(id, attempt, why));
    let start = Instant::now();
    if start >= deadline {
        return fail(Failure::Invalid(
            "the admission deadline passed before verification".into(),
        ));
    }
    let foreign: BTreeSet<String> = approvals.foreign.iter().cloned().collect();
    let exec: BTreeSet<String> = approvals.exec.iter().cloned().collect();
    let mut connection = ControlConnection::local(peer);
    let published = publication.as_ref().map(|(root, _)| *root);
    let restored = recovered.as_ref().map(|verified| &verified.release);
    let admitted = std::thread::scope(|scope| {
        let sender = publication.map(|(root, mut local)| {
            scope.spawn(move || match restored {
                Some(Release::Archived { profile, .. }) => {
                    recovery::code::send(&mut local, Path::new(profile), root, &ad.limits, deadline)
                }
                _ => send_release_until(&mut local, &ad.code, root, &ad.limits, deadline),
            })
        });
        let passes = ad.passes.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut admitted = ad.store.admit_for_runtime(
            ad.identity,
            &mut connection,
            &ad.limits,
            deadline,
            &NativeSemantics,
            approvals.recording,
            Some(&foreign),
            Some((&exec, policy_dir)),
            attested,
            restored.and_then(Release::retained_link),
            &passes,
        );
        match &admitted {
            Err(AdmissionError::RecordingForeign(reason) | AdmissionError::Refused(reason)) => {
                let _ = connection.refuse_before_need(reason, deadline);
            }
            Ok(_) if attested.is_some() => {
                if let Err(error) = connection.finished(deadline) {
                    admitted = Err(error);
                }
            }
            _ => {}
        }
        drop(connection);
        let sent = sender.map(|sender| sender.join());
        match (admitted, sent) {
            (Err(AdmissionError::Disconnected), Some(Ok(Err(error))))
                if let Some(Release::Archived { recipe, .. }) = restored =>
            {
                let why = format!("Corrupt: {error}");
                Err(Failure::CodeMissing(recipe.0.to_vec(), why))
            }
            // The sender found no recipe for R; the receiver only saw the exchange end.
            (_, Some(Ok(Err(AdmissionError::Missing(hash))))) if Some(hash) == published => {
                Err(Failure::MissingRecipe(hash.0.to_vec()))
            }
            (Err(error), _) => Err(exchange_failure(error)),
            (Ok(_), Some(Err(_))) => Err(Failure::Invalid(
                "admission exchange: publication sender failed".into(),
            )),
            (Ok(_), Some(Ok(Err(error)))) => Err(exchange_failure(error)),
            (Ok(admitted), _) => Ok(admitted),
        }
    });
    let mut admitted = match admitted {
        Ok(admitted) => admitted,
        Err(why) => return fail(why),
    };
    let fetch = nanos(start);
    let recipe = admitted.release().recipe();
    let root = admitted.release().root();
    use hirsel_core_driver::native::recipe_build::ServingExecutor;
    let options = NativeOptions::development(
        ad.identity,
        recipe.launch.target.clone(),
        PathBuf::new(),
        hirsel_core_driver::Link::Driver(PathBuf::new()),
        PathBuf::new(),
        PathBuf::new(),
    );
    let (plan, executor) = match admitted.release().serving_plan(&options) {
        Ok(pair) => pair,
        Err(why) => return fail(Failure::Invalid(crate::toolchain::diagnostic(&why))),
    };
    if let Err(why) = ad.protected.check_plan(&plan, policy_dir.display) {
        return fail(Failure::Denied(why.to_string()));
    }
    let executor = match (&approvals.room, approvals.recording, executor) {
        (Some(crate::operator::Room::Pool(_)), true, _) => {
            return fail(Failure::Denied("recording requires room: Process".into()));
        }
        (Some(crate::operator::Room::Pool(_)), false, ServingExecutor::Dedicated(reason)) => {
            return fail(Failure::Denied(format!("{reason} requires room: Process")));
        }
        (_, true, _) => ServingExecutor::Dedicated("recording"),
        (Some(crate::operator::Room::Process), false, ServingExecutor::Packed) => {
            ServingExecutor::Dedicated("approved Room")
        }
        (_, false, executor) => executor,
    };
    let summary = match summary(ad, admitted.release(), approvals.old.as_deref()) {
        Ok(summary) => Summary {
            dedicated: match executor {
                ServingExecutor::Packed => None,
                ServingExecutor::Dedicated(reason) => Some(reason.to_owned()),
            },
            gate: green,
            ..summary
        },
        Err(why) => return fail(why),
    };
    if hub.is_some()
        && let Err(why) = open_publish::Hub::check(admitted.release(), &summary.bindings)
    {
        return fail(why);
    }
    let mut display = deploy_foreign_lines(recipe, root);
    for audit in admitted.release().foreign_audits() {
        match serde_json::to_string(audit) {
            Ok(row) => {
                display.push_str("FFI-3 ");
                display.push_str(&row);
                display.push('\n');
            }
            Err(error) => return fail(Failure::Invalid(error.to_string())),
        }
    }
    display.push_str(&std::mem::take(&mut admitted.exec_lines));
    if Instant::now() >= deadline {
        return fail(Failure::Invalid(
            "the admission deadline passed while describing the verified release".into(),
        ));
    }
    let summary_allowance = summary.n_place;
    tell(Note::Admitted {
        id,
        attempt,
        root: root.0.to_vec(),
        summary,
        display,
        hub_roots: hub.as_ref().map(|hub| hub.roots.clone()),
    });
    let prefix = match go.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(prefix) if Instant::now() < deadline => prefix,
        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        _ => {
            return fail(Failure::Invalid(
                "the admission deadline passed while awaiting Assemble".into(),
            ));
        }
    };
    let build = Instant::now();
    let publish = |record: &_| {
        code_publication::publication(&ad.records, &ad.code, prefix.as_ref(), record, deadline)
    };
    match assemble(
        ad,
        admitted,
        approvals.recording,
        executor,
        hub,
        deadline,
        recovered.as_ref(),
        |record, hub_image| {
            let recovered = recovered
                .as_ref()
                .map(|proof| {
                    recovery::confirm(
                        proof,
                        record,
                        &ad.records,
                        &ad.state.join("code"),
                        summary_allowance,
                        deadline,
                    )
                    .map_err(|e| Failure::Denied(e.to_string()))
                })
                .transpose()?;
            Ok(Note::Assembled {
                id,
                attempt,
                recovered,
                hub_image,
                key: record.identity.0,
                digest: record.digest.0.to_vec(),
                fetch,
                assembly: nanos(build),
                publish: publish(record),
            })
        },
    ) {
        Ok(note) => {
            tell(note.0);
            drop(note.1);
            ad.release_memory();
            None
        }
        Err(why) => {
            ad.release_memory();
            fail(why)
        }
    }
}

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

#[path = "admission_summary.rs"]
mod admission_summary;
use admission_summary::{old_recipe, summary};

/// The wake pipe's write end: a worker writes one byte after each note; a full pipe
/// already wakes the loop.
pub(super) fn waker(write: std::os::fd::OwnedFd) -> io::Result<Arc<File>> {
    use std::os::fd::AsRawFd;
    // SAFETY: fcntl on an owned descriptor.
    unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    Ok(Arc::new(File::from(write)))
}

pub(super) fn wake(file: &File) {
    let _ = (&*file).write(&[1]);
}
