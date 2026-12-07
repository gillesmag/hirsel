//! `hirsel vendor`: the locked package closure as a repository-local store or as one
//! archive a job saves, restores into a new store and rechecks against the lock.

use hirsel_cli_args::{Exit, Request, VendorOption};
use hirsel_cli_output::{ContractMode, Effect, Envelope};
use hirsel_pkg::package_content::{LockArchive, Root, archive_digest};
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_store::Libraries;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use serde::Serialize;
use std::path::Path;

type Failure = Box<dyn std::error::Error>;

/// The cache schema: the archive layout and the key preimage below.
const SCHEMA: u32 = 1;

/// The key's preimage is this object's JSON, in this field order, without whitespace.
#[derive(Serialize)]
struct Key {
    schema: u32,
    release_record_sha256: Option<String>,
    workspace: String,
    lock_sha256: String,
}

#[derive(Serialize)]
struct Info {
    schema: u32,
    key: Option<String>,
    skip: Option<&'static str>,
    release_record_sha256: Option<String>,
    workspace: Option<String>,
    lock_sha256: Option<String>,
}

fn hex(bytes: [u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The launcher names the release record that selected this compiler. A compiler run
/// from a path has none.
fn release_record() -> Option<String> {
    let value = std::env::var("HIRSEL_TOOLCHAIN").ok()?;
    let digest = value.strip_prefix("record:")?;
    (digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then(|| digest.to_owned())
}

fn info(workspace: Option<&Workspace>, lock: Option<&[u8]>) -> Result<Info, Failure> {
    let release_record_sha256 = release_record();
    let workspace = workspace.map(|workspace| {
        let members: Vec<String> = (workspace.members.iter())
            .filter(|(_, member)| !member.supplied())
            .map(|(id, _)| id.to_string())
            .collect();
        hex(archive_digest(members.join("\n").as_bytes()))
    });
    let lock_sha256 = lock.map(|lock| hex(archive_digest(lock)));
    let key = match (&workspace, &lock_sha256) {
        (Some(workspace), Some(lock)) => Some(hex(archive_digest(&serde_json::to_vec(&Key {
            schema: SCHEMA,
            release_record_sha256: release_record_sha256.clone(),
            workspace: workspace.clone(),
            lock_sha256: lock.clone(),
        })?))),
        _ => None,
    };
    let skip = match (&workspace, &key) {
        (None, _) => Some("no-workspace"),
        (_, None) => Some("no-lock"),
        _ => None,
    };
    Ok(Info {
        schema: SCHEMA,
        key,
        skip,
        release_record_sha256,
        workspace,
        lock_sha256,
    })
}

fn report(command: &'static str, info: Info) -> Result<Envelope, Failure> {
    let mut envelope = Envelope::read(command);
    envelope.set_result(serde_json::to_value(info)?);
    Ok(envelope)
}

pub fn run(request: Request<VendorOption>) -> Result<i32, Failure> {
    let directory = Path::new(request.positional.as_deref().unwrap_or("."));
    let mut output = None;
    let mut archive = None;
    let mut store = None;
    let mut libraries = None;
    let mut json = false;
    for option in request.options {
        match option {
            VendorOption::Output(path) => output = Some(path),
            VendorOption::VendorArchive(path) => archive = Some(path),
            VendorOption::PackageStore(path) => store = Some(path),
            VendorOption::Libraries(path) => libraries = Some(path),
            VendorOption::Json => json = true,
        }
    }
    match request.command.name {
        "vendor info" => {
            if !json {
                return Err("vendor info requires --json".into());
            }
            let workspace = Workspace::discover_for(directory, false)?;
            let lock = match &workspace {
                Some(workspace) => Lock::capture(workspace)?,
                None => None,
            };
            let info = info(
                workspace.as_ref(),
                lock.as_ref().map(|lock| &lock.bytes[..]),
            )?;
            Ok(report("vendor info", info)?.render(true))
        }
        "vendor import" => import(
            directory,
            Path::new(&archive.ok_or("vendor import requires --archive FILE")?),
            Path::new(&store.ok_or("vendor import requires --package-store STORE")?),
        ),
        _ => {
            let workspace = Workspace::discover_for(directory, false)?
                .ok_or_else(|| format!("{} has no workspace manifest", directory.display()))?
                .with_library_root(libraries.as_deref().map(Path::new));
            let store =
                PackageSources::with_transport(store.map(Into::into), Mode::FROZEN.transport())?;
            let resolution = Resolution::resolve(workspace, store, true)?;
            Lock::compare(&resolution, Mode::FROZEN)?;
            match (output, archive) {
                (Some(output), None) => directory_store(&resolution, Path::new(&output))?,
                (None, Some(archive)) => {
                    let lock = Lock::capture(&resolution.workspace)?
                        .ok_or("hirsel.lock is missing under --frozen; run hirsel lock")?;
                    let bytes = LockArchive::encode(&lock.bytes, &resolution.libraries)?;
                    hirsel_pkg::fs::atomic_write(Path::new(&archive), &bytes)
                        .map_err(|error| format!("--archive {archive}: {error}"))?;
                    let mut envelope = report(
                        "vendor",
                        info(Some(&resolution.workspace), Some(&lock.bytes))?,
                    )?;
                    envelope.contract = ContractMode::Execute;
                    envelope.set_outcome("Exported", Effect::Committed);
                    return Ok(envelope.render(true));
                }
                _ => {
                    return Err(
                        "vendor requires exactly one of --output STORE and --archive FILE".into(),
                    );
                }
            }
            Ok(0)
        }
    }
}

/// Frozen resolution captured exactly the published content reached after selections
/// and member coalescing. The publisher's tested edges stay in those original bytes.
fn directory_store(resolution: &Resolution, out: &Path) -> Result<(), Failure> {
    let name = out
        .file_name()
        .ok_or("--output needs a workspace-relative directory name")?;
    let parent = hirsel_pkg::package_files::walk(&resolution.workspace.root, out.parent().unwrap())
        .and_then(|opened| opened.directory())
        .map_err(|e| {
            format!(
                "--output {}: parent {}",
                out.display(),
                e.explain("workspace", "a directory")
            )
        })?;
    let parent = hirsel_host_tools::fd_path(&parent)?;
    let records: Vec<_> = resolution
        .libraries
        .keys()
        .map(|root| (resolution.source(*root).to_string(), *root))
        .collect();
    Ok(
        materialize(&resolution.libraries, &records, &parent, &parent.join(name))
            .map_err(|error| format!("--output {}: {error}", out.display()))?,
    )
}

/// Builds the store beside its final name and renames it into place, so the target is
/// either absent or empty before and whole after. `records` are the (source, root) pairs of
/// the lock; each git source among them gets its commit record (packages.md section 7).
fn materialize(
    libraries: &Libraries,
    records: &[(String, Root)],
    parent: &Path,
    target: &Path,
) -> Result<(), String> {
    let io = |error: std::io::Error| error.to_string();
    let stage = tempfile::tempdir_in(parent).map_err(io)?;
    let store =
        PackageSources::with_transport(Some(stage.path().to_owned()), Mode::FROZEN.transport())?;
    for (root, library) in libraries {
        store
            .cache
            .install_entry(*root, &library.encoded)
            .map_err(io)?;
    }
    for (source, root) in records {
        store.cache.record(source, *root).map_err(io)?;
    }
    hirsel_durable_publish::durable_publish(stage.path(), target)
        .map_err(|error| format!("requires an absent or empty directory: {error}"))?;
    std::fs::File::open(parent)
        .and_then(|parent| parent.sync_all())
        .map_err(io)
}

fn import(directory: &Path, archive: &Path, store: &Path) -> Result<i32, Failure> {
    let workspace = Workspace::discover_for(directory, false)?
        .ok_or_else(|| format!("{} has no workspace manifest", directory.display()))?;
    let lock = Lock::capture(&workspace)?
        .ok_or("vendor import requires hirsel.lock; vendor info reports the cache skip")?;
    let refuse = |code, reason: String| {
        eprintln!("hirsel: vendor import {}: {reason}", archive.display());
        Ok(code)
    };
    let opened = match LockArchive::open(archive) {
        Ok(Ok(opened)) => opened,
        Ok(Err(reason)) => return refuse(Exit::Rejected.code(), reason),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return refuse(Exit::Missing.code(), error.to_string());
        }
        Err(error) => return Err(error.into()),
    };
    if opened.lock != lock.bytes[..] {
        return refuse(
            Exit::Rejected.code(),
            format!(
                "archive is for lock {}, hirsel.lock is {}",
                hex(archive_digest(&opened.lock)),
                hex(archive_digest(&lock.bytes))
            ),
        );
    }
    let target = std::path::absolute(store)?;
    let parent = target
        .parent()
        .ok_or("--package-store needs a directory name")?;
    std::fs::create_dir_all(parent)?;
    let records: Vec<_> = hirsel_pkg::package_lock::pinned_roots(&lock.bytes)?
        .into_iter()
        .map(|(_, root, source)| (source, root))
        .collect();
    materialize(&opened.entries, &records, parent, &target)
        .map_err(|error| format!("--package-store {}: {error}", store.display()))?;
    Ok(0)
}
