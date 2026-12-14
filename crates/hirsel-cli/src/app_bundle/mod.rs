//! APP-5 target bundles: `hirsel build` over the compiler's checked plan.
//!
//! [`write`] takes the [`CheckedPlan`] of a `Build` selection, revalidates its capture before
//! any effect, and writes one installation per selected member: plain entries, hosted Places
//! and jobs. The std projection already applied `--member` and kept dev-only members out of a
//! default build; this module never widens `plan.selected`.
//!
//! Each installation is staged beside the output and published whole. Bundled helpers are
//! built first, and the install record pins the SHA-256 of their final bytes after
//! [`Builder::finish`] (signing). The Exec policy at the installation root binds those pins
//! to the owner's declared profiles, and the owner is then built with an `InstalledExec`
//! grant of that policy, so every launch reads it beneath the root wherever the installation
//! lies and whatever directory it starts from. `Ship::artifact_digest` is computed from the final inventory on disk,
//! never from `Ship::input_digest`.
//!
//! Asset slot `<s>` is delivered at `assets/<s>` beneath the root, which also holds the
//! image, so a program reads it wherever the installation lies and whatever directory it
//! starts from through an `InstalledDir("assets/<s>")` grant. The program's image build binds
//! that grant to the slot's `Dir` parameter in place of the manifest's `ReadOnlyDir`, which
//! names the slot's source beside the package; the manifest itself is never edited. Every
//! `InstalledDir` grant of a member must name a delivered directory, or the build refuses
//! rather than ship a start that fails. A hosted start has no installation, so a Place or
//! job keeps its `ReadOnlyDir` and the manifest records its slot with no installed grant.
mod layout;
mod native;
mod policy;
#[cfg(test)]
mod tests;

pub use layout::{ASSETS, HELPERS, LAUNCHER, Layout, MANIFEST, POLICY};
pub(crate) use native::image_request;
pub use native::{Native, package_flags};

use hirsel_config_schema::{
    Config, Limits, exec_v1,
    pkg_v1::{self as cfg, Grant},
};
use hirsel_core_driver::app::{
    Binding, CheckedPlan, Command, Diagnostic, Evaluator, Kind, Protocol,
};
use hirsel_core_ids::ContentHash;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// What a built image is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Role {
    Program,
    Place,
    Job,
    Helper,
}

/// The `InstalledExec` grant an owner's build binds: the policy file at `root`, which the
/// build reads from `root` as its working directory, and the profiles it names.
#[derive(Clone, Copy, Debug)]
pub struct ExecBinding<'a> {
    pub root: &'a Path,
    pub file: &'static str,
    pub names: &'a [String],
}

impl ExecBinding<'_> {
    /// The grant as `--grant` takes it and the launching command approves it:
    /// `InstalledExec=PATH NAME[,NAME]`.
    pub fn grant(&self) -> Result<String, String> {
        let request = hirsel_core_net::exec::Request::new(self.file.into(), self.names.to_vec())
            .map_err(str::to_owned)?;
        Ok(hirsel_pkg::exec_binding::ExecBinding::installed(request)?.grant())
    }
}

/// One image to compile for the target.
#[derive(Debug)]
pub struct Unit<'a> {
    /// The member key, or the profile name of a helper.
    pub key: &'a str,
    pub role: Role,
    /// The package directory.
    pub package: PathBuf,
    /// The entry definition (`<package>@<major>/<module>/<function>`), or none for the
    /// package's own entry.
    pub entry: Option<&'a str>,
    /// The asset slots the image reads beneath its installation root.
    pub assets: &'a [String],
    pub target: &'a str,
    pub exec: Option<ExecBinding<'a>>,
    /// The member's grant ceiling (`app.grants`, else every manifest program grant), as
    /// `requested_grants` spells it: the image binds only the manifest grants it names.
    pub ceiling: Option<&'a [String]>,
}

/// The compiler and signing seam.
pub trait Builder {
    /// Compile one image for its target and return its bytes.
    fn image(&mut self, unit: &Unit<'_>) -> Result<Vec<u8>, String>;
    /// The launcher for `target`. It serves `launcher run` and the resolver.
    fn launcher(&mut self, target: &str) -> Result<Vec<u8>, String>;
    /// Transform a written executable in place, such as signing it. Pins and the artifact
    /// digest are taken after this.
    fn finish(&mut self, _path: &Path, _layout: Layout) -> Result<(), String> {
        Ok(())
    }
}

/// An input binding as the consumer receives it. Addresses are per invocation and not shipped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Input {
    pub slot: String,
    pub delivery: Kind,
    pub protocol: Protocol,
    pub required: bool,
    pub provider: String,
    pub export: String,
    pub source: Binding,
    /// The argv position of an argument binding.
    pub argv_index: Option<u64>,
}

/// Where an asset slot lies and how the member reaches it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AssetDir {
    /// The root-relative directory.
    pub dir: String,
    /// The member's `InstalledDir` grant of exactly this directory, as a grant is written
    /// (`InstalledDir=PATH`), or none when the member reaches it through another grant.
    pub grant: Option<String>,
}

/// The installation's manifest, written at the root beside the policy.
#[derive(Debug, Serialize)]
pub struct Manifest {
    pub app: String,
    pub key: String,
    pub role: Role,
    pub target: String,
    pub layout: Layout,
    /// The installation root, relative to the published directory.
    pub root: String,
    pub image: String,
    pub launcher: Option<String>,
    pub policy: String,
    /// The grant that starts the image with its helpers (`InstalledExec=PATH NAME[,NAME]`),
    /// or none when the installation bundles no helper.
    pub exec: Option<String>,
    pub assets: BTreeMap<String, AssetDir>,
    pub inputs: Vec<Input>,
    /// Every delivered file, relative to the published directory, with its SHA-256.
    pub inventory: BTreeMap<String, String>,
    pub input_digest: String,
    pub artifact_digest: String,
}

#[derive(Debug)]
pub struct Built {
    pub key: String,
    /// The published directory.
    pub path: PathBuf,
    /// The installation root, which holds the policy and the image.
    pub root: PathBuf,
    pub manifest: Manifest,
}

/// The member's package from its reviewed manifest bytes: a `Package` root, or the
/// `root_package` of a `Workspace` root when the member is the workspace's own package.
fn member_package(
    bytes: &[u8],
    path: &str,
) -> Result<hirsel_pkg::package_manifest::Package, String> {
    hirsel_pkg::package_manifest::Manifest::parse(bytes, Path::new(path))?
        .package
        .ok_or_else(|| "the member's manifest declares no package".into())
}

/// The definition an image builds for the member's entry key, as `--entry` takes it, or none
/// for the package's own entry. A key names `<module>.<function>` with the module path
/// dotted, as the App inventory keys a package's public functions.
fn entry_definition(
    package: &hirsel_pkg::package_manifest::Package,
    function: &str,
) -> Result<Option<String>, String> {
    if function.is_empty() {
        return Ok(None);
    }
    let (module, name) = function
        .rsplit_once('.')
        .ok_or_else(|| format!("{function}: an entry names <module>.<function>"))?;
    let full = format!("{}/{}/{name}", package.id, module.replace('.', "/"));
    let definition = hirsel_core_ids::DefPath::from_full(&full)
        .ok_or_else(|| format!("{function}: not a definition path"))?;
    Ok((definition != package.entry).then(|| definition.to_string()))
}

/// Build every selected member of `plan` for `target` with the toolchain running this command.
/// `packages` are the command's package source flags, which every image build resolves with.
pub fn build(
    evaluator: &Evaluator,
    plan: &mut CheckedPlan,
    out: &Path,
    target: &str,
    packages: &[String],
) -> Result<Vec<Built>, Diagnostic> {
    let mut native = Native::current(packages.to_vec()).map_err(|e| refusal("", "", e))?;
    write(evaluator, plan, out, target, &mut native)
}

/// Write one installation per selected member under `out` and fill `Ship::artifact_digest`.
pub fn write(
    evaluator: &Evaluator,
    plan: &mut CheckedPlan,
    out: &Path,
    target: &str,
    builder: &mut dyn Builder,
) -> Result<Vec<Built>, Diagnostic> {
    if plan.selection.command != Command::Build {
        return Err(refusal("", "", "a bundle needs a build selection"));
    }
    // No effect and no input read happens before the reviewed capture is confirmed.
    evaluator.revalidate(plan)?;
    let members = plan
        .selected
        .iter()
        .map(|key| Member::plan(plan, key))
        .collect::<Result<Vec<_>, _>>()?;
    let inputs = members
        .iter()
        .map(|m| m.read(plan))
        .collect::<Result<Vec<_>, _>>()?;
    std::fs::create_dir_all(out).map_err(|e| refusal("", "", e))?;
    let mut built = Vec::new();
    for (member, inputs) in members.iter().zip(inputs) {
        let b = member
            .write(plan, out, target, inputs, builder)
            .map_err(|e| refusal(&member.key, "", e))?;
        built.push(b);
    }
    for b in &built {
        plan.ship
            .artifact_digest
            .insert(b.key.clone(), b.manifest.artifact_digest.clone());
    }
    Ok(built)
}

fn refusal(key: &str, slot: &str, e: impl std::fmt::Display) -> Diagnostic {
    Diagnostic {
        category: "APP-BUNDLE".into(),
        message: e.to_string(),
        key: key.into(),
        slot: slot.into(),
        sites: Vec::new(),
    }
}

fn stale(key: &str, slot: &str, why: String) -> Diagnostic {
    Diagnostic {
        category: "APP-STALE".into(),
        message: format!("reviewed inputs changed: {why}"),
        key: key.into(),
        slot: slot.into(),
        sites: Vec::new(),
    }
}

struct Asset {
    slot: String,
    relative: String,
    source: String,
    digest: String,
}

struct Member {
    key: String,
    role: Role,
    package: String,
    function: String,
    assets: Vec<Asset>,
    /// Profile name and the helper's package directory.
    helpers: Vec<(String, String)>,
    inputs: Vec<Input>,
}

struct Read {
    /// The entry definition the member's image builds, or none for the package's own.
    entry: Option<String>,
    assets: Vec<(String, Vec<u8>)>,
    profiles: BTreeMap<String, exec_v1::Profile>,
    /// The paths of the member's `InstalledDir` grants.
    installed: Vec<String>,
}

impl Member {
    fn plan(plan: &CheckedPlan, key: &str) -> Result<Self, Diagnostic> {
        let fail = |slot: &str, m: &str| refusal(key, slot, m);
        let root = plan
            .provenance
            .iter()
            .map(|(r, _)| r)
            .find(|r| {
                r.key == key
                    && matches!(
                        r.kind,
                        Kind::Entry | Kind::Host | Kind::Job | Kind::Local | Kind::LocalProgram
                    )
            })
            .ok_or_else(|| fail("", "selected member has no declaration"))?;
        let role = match root.kind {
            Kind::Entry => Role::Program,
            Kind::Host => Role::Place,
            Kind::Job => Role::Job,
            _ => return Err(fail("", "a local member is never built")),
        };
        if layout::RESERVED.contains(&key) {
            return Err(fail("", "the member key names a part of its installation"));
        }
        let mut assets = Vec::new();
        for f in plan.ship.files.iter().filter(|f| f.owner == key) {
            if !matches!(f.reason, Kind::Assets | Kind::PlaceAssets) {
                continue;
            }
            let (slot, relative) = f
                .destination
                .strip_prefix("assets/")
                .and_then(|d| d.split_once('/'))
                .ok_or_else(|| fail(&f.destination, "invalid asset destination"))?;
            plain(relative).map_err(|e| fail(&f.destination, &e))?;
            plain(&f.source).map_err(|e| fail(&f.destination, &e))?;
            assets.push(Asset {
                slot: slot.into(),
                relative: relative.into(),
                source: f.source.clone(),
                digest: f.digest.clone(),
            });
        }
        let mut helpers = Vec::new();
        for r in plan
            .ship
            .slots
            .iter()
            .filter(|r| r.key == key && r.kind == Kind::Bundle)
        {
            if role != Role::Program {
                return Err(fail(&r.slot, "only a program bundles helpers"));
            }
            plain(&r.slot).map_err(|e| fail(&r.slot, &e))?;
            if r.slot.contains('/') || helpers.iter().any(|(p, _)| p == &r.slot) {
                return Err(fail(&r.slot, "conflicting helper profile"));
            }
            helpers.push((r.slot.clone(), r.value.clone()));
        }
        let inputs = plan
            .connect
            .bindings
            .iter()
            .filter(|b| b.consumer == key)
            .map(|b| Input {
                slot: b.slot.clone(),
                delivery: b.delivery,
                protocol: b.protocol,
                required: b.required,
                provider: b.provider.clone(),
                export: b.export.clone(),
                source: b.source,
                argv_index: b.argv_index,
            })
            .collect();
        Ok(Self {
            key: key.into(),
            role,
            package: root.package.clone(),
            function: root.value.clone(),
            assets,
            helpers,
            inputs,
        })
    }

    /// Read every input and compare each reviewed one with its fingerprint.
    fn read(&self, plan: &CheckedPlan) -> Result<Read, Diagnostic> {
        let workspace = &plan.workspace;
        let reviewed = |source: &str, digest: &str| -> Result<Vec<u8>, Diagnostic> {
            let bytes = contained(workspace, source).map_err(|e| stale(&self.key, source, e))?;
            if ContentHash::of_bytes(&bytes).to_string() != digest {
                return Err(stale(&self.key, source, format!("{source} changed")));
            }
            Ok(bytes)
        };
        let mut assets = Vec::new();
        for a in &self.assets {
            assets.push((a.slot.clone(), reviewed(&a.source, &a.digest)?));
        }
        let manifest = package_path(&self.package, "hirsel.hcfg");
        let digest = plan
            .ship
            .files
            .iter()
            .find(|f| f.owner == self.key && f.source == manifest)
            .map(|f| f.digest.as_str())
            .ok_or_else(|| refusal(&self.key, &manifest, "member manifest was not reviewed"))?;
        let bytes = reviewed(&manifest, digest)?;
        let package =
            member_package(&bytes, &manifest).map_err(|e| refusal(&self.key, &manifest, e))?;
        let entry =
            entry_definition(&package, &self.function).map_err(|e| refusal(&self.key, "", e))?;
        let grants = package
            .program
            .as_ref()
            .and_then(|p| p.grants.as_ref())
            .into_iter()
            .flatten();
        let installed: Vec<String> = grants
            .clone()
            .filter_map(|g| match g {
                Grant::InstalledDir(path) => Some(path.clone()),
                _ => None,
            })
            .collect();
        self.deliverable(&installed)?;
        let mut profiles = BTreeMap::new();
        for (profile, _) in &self.helpers {
            let fail = |m: String| refusal(&self.key, profile, m);
            let file = grants
                .clone()
                .find_map(|g| match g {
                    Grant::Exec { policy, profiles }
                    | Grant::InstalledExec { policy, profiles }
                        if profiles.contains(profile) =>
                    {
                        Some(policy.clone())
                    }
                    _ => None,
                })
                .ok_or_else(|| fail("missing Exec profile".into()))?;
            let source = package_path(&self.package, &file);
            let bytes = contained(workspace, &source).map_err(fail)?;
            let policy = exec_v1::Policy::read(&bytes, Limits::default())
                .map_err(|e| fail(e.render(None, &bytes)))?;
            let declared = policy
                .profiles
                .into_iter()
                .find(|(name, _)| name == profile)
                .map(|(_, p)| p)
                .ok_or_else(|| fail(format!("{source} declares no profile {profile}")))?;
            profiles.insert(profile.clone(), declared);
        }
        Ok(Read {
            entry,
            assets,
            profiles,
            installed,
        })
    }

    /// An `InstalledDir` grant opens beneath the image's directory, the root, at startup. One
    /// that names no directory this installation delivers would refuse every start, and a
    /// hosted start has no installation, so either refuses the build before any effect.
    fn deliverable(&self, installed: &[String]) -> Result<(), Diagnostic> {
        let files = self
            .assets
            .iter()
            .map(|a| format!("{}/{}", Layout::assets(&a.slot), a.relative))
            .chain(self.helpers.iter().map(|(p, _)| Layout::helper(p)))
            .collect::<Vec<_>>();
        for path in installed {
            let slot = hirsel_core_ids::launch::installed_dir_slot(path)
                .map_err(|e| refusal(&self.key, path, e))?;
            let grant = hirsel_core_ids::launch::read_only_grant_display(&slot).unwrap_or_default();
            if self.role != Role::Program {
                return Err(refusal(
                    &self.key,
                    path,
                    format!("{grant}: a hosted start has no installation"),
                ));
            }
            let prefix = format!("{path}/");
            if path != "." && !files.iter().any(|f| f.starts_with(&prefix)) {
                return Err(refusal(
                    &self.key,
                    path,
                    format!("{grant} names no directory of the installation"),
                ));
            }
        }
        Ok(())
    }

    fn write(
        &self,
        plan: &CheckedPlan,
        out: &Path,
        target: &str,
        read: Read,
        builder: &mut dyn Builder,
    ) -> Result<Built, String> {
        let layout = Layout::for_member(target, self.role == Role::Program);
        let top = out.join(layout.top(&self.key));
        let staged = out.join(format!(".{}.staging", layout.top(&self.key)));
        if staged.exists() {
            std::fs::remove_dir_all(&staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        }
        let inner = Path::new(layout.inner());
        let root = staged.join(inner);
        std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        let mut put = Put {
            root: &root,
            layout,
            builder,
            files: BTreeMap::new(),
        };
        // Helpers first: the owner's binding covers their final pins.
        let mut pins = Vec::new();
        for (profile, package) in &self.helpers {
            let bytes = put.builder.image(&Unit {
                key: profile,
                role: Role::Helper,
                package: plan.workspace.join(package),
                entry: None,
                assets: &[],
                target,
                exec: None,
                ceiling: None,
            })?;
            let image = Layout::helper(profile);
            let sha256 = put.file(&image, &bytes, true)?;
            pins.push((profile.as_str(), image, sha256));
        }
        let mut dirs = BTreeMap::new();
        for (asset, (slot, bytes)) in self.assets.iter().zip(&read.assets) {
            let dir = Layout::assets(slot);
            put.file(&format!("{dir}/{}", asset.relative), bytes, false)?;
            dirs.insert(slot.clone(), dir);
        }
        // A program's image reads every delivered slot beneath its root: its build turns the
        // slot's `ReadOnlyDir` into this `InstalledDir`, or refuses.
        let installed = |dir: &str| {
            (self.role == Role::Program || read.installed.iter().any(|p| p == dir))
                .then(|| hirsel_core_ids::launch::installed_dir_slot(dir).ok())
                .flatten()
                .and_then(|s| hirsel_core_ids::launch::read_only_grant_display(&s))
        };
        let slots = match self.role {
            Role::Program => dirs.keys().cloned().collect(),
            _ => Vec::new(),
        };
        let assets = dirs
            .into_iter()
            .map(|(slot, dir)| {
                let grant = installed(&dir);
                (slot, AssetDir { dir, grant })
            })
            .collect();
        let launcher = if self.role == Role::Program {
            let bytes = put.builder.launcher(target)?;
            put.file(LAUNCHER, &bytes, true)?;
            Some(LAUNCHER.to_string())
        } else {
            None
        };
        if let Some((path, plist)) = layout.info_plist(&self.key) {
            let path = staged.join(path);
            std::fs::write(&path, plist).map_err(|e| format!("{}: {e}", path.display()))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444))
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let profiles = pins
            .iter()
            .map(|(name, image, sha256)| policy::Installed {
                name,
                source: &read.profiles[*name],
                image: image.clone(),
                sha256: sha256.clone(),
            })
            .collect::<Vec<_>>();
        let names = pins.iter().map(|(n, ..)| n.to_string()).collect::<Vec<_>>();
        let text = policy::render(target, &put.files, &profiles);
        put.raw(POLICY, text.as_bytes(), false)?;
        // Read the policy back as every launch will, so a record the launcher would refuse
        // never ships.
        if names.is_empty() {
            exec_v1::Policy::read(text.as_bytes(), Limits::default())
                .map_err(|e| format!("{POLICY}: {}", e.render(None, text.as_bytes())))?;
        } else {
            let file = root.join(POLICY).to_string_lossy().into_owned();
            hirsel_core_net::exec::Request::new(file, names.clone())
                .map_err(str::to_owned)?
                .load()?;
        }
        let image = self.key.clone();
        let exec = (!names.is_empty()).then_some(ExecBinding {
            root: &root,
            file: POLICY,
            names: &names,
        });
        let grant = exec.as_ref().map(ExecBinding::grant).transpose()?;
        let bytes = put.builder.image(&Unit {
            key: &self.key,
            role: self.role,
            package: plan.workspace.join(&self.package),
            entry: read.entry.as_deref(),
            assets: &slots,
            target,
            exec,
            ceiling: plan.requested_grants.get(&self.key).map(Vec::as_slice),
        })?;
        put.raw(&image, &bytes, true)?;
        let inventory = inventory(&staged, &inner.join(MANIFEST))?;
        let artifact_digest = ContentHash::of_parts(
            "hirsel.app.artifact.v1",
            [serde_json::to_vec(&inventory)
                .map_err(|e| e.to_string())?
                .as_slice()],
        )
        .to_string();
        let manifest = Manifest {
            app: plan.key.clone(),
            key: self.key.clone(),
            role: self.role,
            target: target.into(),
            layout,
            root: layout.inner().into(),
            image,
            launcher,
            policy: POLICY.into(),
            exec: grant,
            assets,
            inputs: self.inputs.clone(),
            inventory,
            input_digest: plan
                .ship
                .input_digest
                .get(&self.key)
                .cloned()
                .unwrap_or_default(),
            artifact_digest,
        };
        let json = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
        put.raw(MANIFEST, &json, false)?;
        if top.exists() {
            std::fs::remove_dir_all(&top).map_err(|e| format!("{}: {e}", top.display()))?;
        }
        hirsel_durable_publish::durable_publish_new(&staged, &top)
            .map_err(|e| format!("{}: {e}", top.display()))?;
        Ok(Built {
            key: self.key.clone(),
            root: top.join(&inner),
            path: top,
            manifest,
        })
    }
}

struct Put<'a> {
    root: &'a Path,
    layout: Layout,
    builder: &'a mut dyn Builder,
    /// The install record: each recorded destination and the SHA-256 of its final bytes.
    files: BTreeMap<String, String>,
}

impl Put<'_> {
    /// Write a recorded file.
    fn file(&mut self, relative: &str, bytes: &[u8], executable: bool) -> Result<String, String> {
        let sha256 = self.raw(relative, bytes, executable)?;
        if self.files.insert(relative.into(), sha256.clone()).is_some() {
            return Err(format!("duplicate destination {relative}"));
        }
        Ok(sha256)
    }

    /// Write a file read-only, finish an executable, and digest the bytes that remain.
    fn raw(&mut self, relative: &str, bytes: &[u8], executable: bool) -> Result<String, String> {
        plain(relative)?;
        let path = self.root.join(relative);
        let fail = |e: std::io::Error| format!("{relative}: {e}");
        std::fs::create_dir_all(path.parent().expect("a plain path has a parent")).map_err(fail)?;
        std::fs::write(&path, bytes).map_err(fail)?;
        if executable {
            self.builder.finish(&path, self.layout)?;
        }
        // No one may write a recorded file (EXEC-2).
        let mode = if executable { 0o555 } else { 0o444 };
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).map_err(fail)?;
        Ok(sha256_hex(&std::fs::read(&path).map_err(fail)?))
    }
}

/// Every regular file under `top` but the manifest, with the SHA-256 of its bytes.
fn inventory(top: &Path, manifest: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut files = BTreeMap::new();
    let mut todo = vec![top.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let path = entry.path();
            if kind.is_dir() {
                todo.push(path);
                continue;
            }
            if !kind.is_file() {
                return Err(format!("{} is not a regular file", path.display()));
            }
            let relative = path
                .strip_prefix(top)
                .map_err(|e| e.to_string())?
                .to_str()
                .ok_or("non-UTF-8 installed path")?
                .to_owned();
            if Path::new(&relative) == manifest {
                continue;
            }
            files.insert(
                relative,
                sha256_hex(&std::fs::read(&path).map_err(|e| e.to_string())?),
            );
        }
    }
    Ok(files)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hirsel_core_ids::hex::encode(&Sha256::digest(bytes))
}

fn package_path(package: &str, file: &str) -> String {
    if package.is_empty() || package == "." {
        file.into()
    } else {
        format!("{package}/{file}")
    }
}

/// A `/`-separated relative path of plain components.
fn plain(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if path.is_empty()
        || path.contains('\\')
        || !p.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(format!("{path:?} is not a plain relative path"));
    }
    Ok(())
}

/// Read a workspace file without following a symbolic link on the way.
fn contained(workspace: &Path, relative: &str) -> Result<Vec<u8>, String> {
    plain(relative)?;
    let mut path = workspace.to_path_buf();
    for component in Path::new(relative).components() {
        path.push(component);
        let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{relative}: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{relative} crosses a symbolic link"));
        }
    }
    std::fs::read(&path).map_err(|e| format!("{relative}: {e}"))
}
