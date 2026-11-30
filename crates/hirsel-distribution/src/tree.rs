//! Checks of a candidate tree: required members, registration containment,
//! inventory walks and removal, and the clean-environment smoke run.
use crate::{
    Code, Digest, Failure, Member, MemberKind, Result,
    fsx::{self, fs},
    install::{BuildRecord, RECEIPT, display_path, valid_hex},
};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat},
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SMOKE_TIMEOUT: Duration = Duration::from_secs(120);
const SMOKE_OUTPUT: u64 = 64 * 1024;

#[derive(Deserialize)]
struct Registration {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    products: BTreeMap<String, PathBuf>,
    #[serde(default)]
    runtimes: Vec<RuntimeRow>,
    #[serde(default)]
    exec_helpers: BTreeMap<String, PathBuf>,
    #[serde(default)]
    links: BTreeMap<String, PathBuf>,
}

#[derive(Deserialize)]
struct RuntimeRow {
    path: PathBuf,
}

/// The selected compiler interprets its own registration version. A directory
/// must actually contain registered products to serve as a local product root.
pub(crate) fn local_product(root: &Path) -> Result<()> {
    let registration: Registration =
        crate::install::read_record(&root.join("hirsel-core-toolchain.json"), false)
            .map_err(|e| Failure::filesystem("read local product registration", e))?;
    if registration.version == 0 || registration.products.is_empty() {
        return Err(Failure::input(
            "toolchain",
            format!("{} has no registered products", root.display()),
        ));
    }
    for path in registration.products.values() {
        if path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            || !root.join(path).is_dir()
        {
            return Err(Failure::input(
                "toolchain",
                format!(
                    "{} has an invalid registered product {}",
                    root.display(),
                    path.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Check the release format's required members, registration containment and
/// the executable digest recorded by the release build.
pub(crate) fn check_contents(tree: &OwnedFd, members: &[Member]) -> Result<()> {
    let index: BTreeMap<&Path, &MemberKind> = members
        .iter()
        .map(|member| (member.path.as_path(), &member.kind))
        .collect();
    let missing = |name: &str| Failure::integrity(format!("release is missing {name}"));
    let Some(MemberKind::File {
        executable, sha256, ..
    }) = index.get(Path::new("hirsel"))
    else {
        return Err(missing("its hirsel executable"));
    };
    if *executable & 0o100 == 0 {
        return Err(Failure::integrity("release hirsel is not executable"));
    }
    for name in ["hirsel-build.json", "hirsel-core-toolchain.json"] {
        if !matches!(index.get(Path::new(name)), Some(MemberKind::File { .. })) {
            return Err(missing(name));
        }
    }
    let read = |name: &str| -> Result<Vec<u8>> {
        let fd = openat(
            tree,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(fs("open release record"))?;
        let mut bytes = Vec::new();
        File::from(fd)
            .take(1 << 20)
            .read_to_end(&mut bytes)
            .map_err(|error| Failure::filesystem("read release record", error))?;
        Ok(bytes)
    };
    let build: BuildRecord = serde_json::from_slice(&read("hirsel-build.json")?)
        .map_err(|_| Failure::integrity("malformed hirsel-build.json"))?;
    if !valid_hex(&build.commit, 40) {
        return Err(Failure::integrity(
            "hirsel-build.json has an invalid commit",
        ));
    }
    if build.hirsel_sha256 != *sha256 {
        return Err(Failure::integrity(
            "hirsel executable disagrees with hirsel-build.json",
        ));
    }
    let registration: Registration =
        serde_json::from_slice(&read("hirsel-core-toolchain.json")?)
            .map_err(|_| Failure::integrity("malformed hirsel-core-toolchain.json"))?;
    let registered = registration
        .products
        .values()
        .chain(registration.exec_helpers.values())
        .chain(registration.links.values())
        .chain(registration.runtimes.iter().map(|row| &row.path));
    for path in registered {
        let contained = path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            && path.components().next().is_some();
        if !contained {
            return Err(Failure::integrity(format!(
                "registered resource {} escapes the toolchain",
                display_path(path)
            )));
        }
        if !index.contains_key(path.as_path()) {
            return Err(missing(&display_path(path)));
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum InventoryMode {
    Managed,
    Legacy,
}

impl InventoryMode {
    fn matches(self, found: &MemberKind, expected: &MemberKind) -> bool {
        match (found, expected) {
            (MemberKind::Directory { .. }, MemberKind::Directory { .. }) => true,
            (
                MemberKind::File {
                    executable: found_exec,
                    sha256: found_hash,
                    ..
                },
                MemberKind::File {
                    executable: expected_exec,
                    sha256: expected_hash,
                    ..
                },
            ) => {
                let exec_mask = match self {
                    Self::Managed => 0o111,
                    Self::Legacy => 0o100,
                };
                found_hash == expected_hash && (found_exec ^ expected_exec) & exec_mask == 0
            }
            _ => found == expected,
        }
    }
}

type InventoryIndex<'a> = BTreeMap<&'a Path, &'a MemberKind>;

/// Walk the tree without following links or crossing filesystems.
fn walk(
    dir: &OwnedFd,
    base: &Path,
    archive_modes: Option<&InventoryIndex<'_>>,
    out: &mut Vec<(PathBuf, Option<MemberKind>)>,
) -> Result<()> {
    let device = fstat(dir)
        .map_err(fs("inspect generation directory"))?
        .st_dev;
    let uid = rustix::process::geteuid().as_raw();
    let limits = crate::ArchiveLimits::default();
    for (name, _) in fsx::entries(dir)? {
        let path = base.join(&name);
        if out.len() > limits.members {
            return Err(Failure::integrity(format!(
                "generation exceeds the member limit at {}",
                display_path(&path)
            )));
        }
        let stat = statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(fs("inspect generation member"))?;
        let kind = FileType::from_raw_mode(stat.st_mode);
        let allowed_write = match (
            kind,
            archive_modes.and_then(|members| members.get(path.as_path())),
        ) {
            (FileType::Directory, Some(MemberKind::Directory { group_other_write }))
            | (
                FileType::RegularFile,
                Some(MemberKind::File {
                    group_other_write, ..
                }),
            ) => *group_other_write,
            _ => 0,
        };
        let group_other_write = stat.st_mode as u32 & 0o022;
        let protected = stat.st_dev == device
            && stat.st_uid == uid
            && (kind == FileType::Symlink || group_other_write & !allowed_write == 0);
        let member = match (kind, protected) {
            (FileType::Directory, true) => {
                let child = fsx::open_dir(dir, &name).map_err(fs("open generation"))?;
                let opened = fstat(&child).map_err(fs("inspect generation directory"))?;
                if (opened.st_dev, opened.st_ino, opened.st_mode)
                    != (stat.st_dev, stat.st_ino, stat.st_mode)
                {
                    out.push((path, None));
                    continue;
                }
                out.push((
                    path.clone(),
                    Some(MemberKind::Directory { group_other_write }),
                ));
                walk(&child, &path, archive_modes, out)?;
                continue;
            }
            (FileType::RegularFile, true)
                if stat.st_nlink == 1 && stat.st_size as u64 <= limits.member =>
            {
                let fd = openat(
                    dir,
                    name.as_os_str(),
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(fs("open generation file"))?;
                let opened = fstat(&fd).map_err(fs("inspect generation file"))?;
                if (opened.st_dev, opened.st_ino, opened.st_mode)
                    != (stat.st_dev, stat.st_ino, stat.st_mode)
                {
                    out.push((path, None));
                    continue;
                }
                let (bytes, sha256) = hash_reader(&mut File::from(fd).take(limits.member + 1))
                    .map_err(fsx::io_failure("hash generation file"))?;
                (bytes == stat.st_size as u64).then_some(MemberKind::File {
                    executable: stat.st_mode as u32 & 0o111,
                    sha256,
                    group_other_write,
                })
            }
            (FileType::Symlink, true) => {
                fsx::link(dir, &name)?.map(|target| MemberKind::Symlink { target })
            }
            _ => None,
        };
        out.push((path, member));
    }
    Ok(())
}

/// Report each missing, changed or unexpected inventory path.
pub(crate) fn inventory_differences(
    tree: &OwnedFd,
    inventory: &[Member],
    mode: InventoryMode,
    has_receipt: bool,
) -> Result<Vec<PathBuf>> {
    let mut expected: InventoryIndex<'_> = inventory
        .iter()
        .map(|member| (member.path.as_path(), &member.kind))
        .collect();
    if expected.len() != inventory.len() || expected.contains_key(Path::new(RECEIPT)) {
        return Err(Failure::integrity("invalid generation inventory"));
    }
    let mut seen = Vec::new();
    walk(
        tree,
        Path::new(""),
        (mode == InventoryMode::Legacy).then_some(&expected),
        &mut seen,
    )?;
    let mut differences = Vec::new();
    for (path, kind) in seen {
        if has_receipt && path == Path::new(RECEIPT) && kind.is_some() {
            continue;
        }
        let expected = expected.remove(path.as_path());
        if !kind
            .as_ref()
            .zip(expected)
            .is_some_and(|(found, expected)| mode.matches(found, expected))
        {
            differences.push(path);
        }
    }
    differences.extend(expected.into_keys().map(Path::to_owned));
    differences.sort();
    Ok(differences)
}

pub(crate) fn hash_reader(reader: &mut impl Read) -> io::Result<(u64, Digest)> {
    let mut hash = Sha256::new();
    let bytes = io::copy(reader, &mut HashWriter(&mut hash))?;
    Ok((bytes, Digest::finish(hash)))
}

pub(crate) struct HashWriter<'a>(pub(crate) &'a mut Sha256);

impl io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Remove members that still match their verified inventory; record the rest.
pub(crate) fn remove_inventory(
    tree: &OwnedFd,
    base: &Path,
    inventory: &[Member],
    mode: InventoryMode,
    kept: &mut Vec<PathBuf>,
) -> Result<()> {
    let known: InventoryIndex<'_> = inventory
        .iter()
        .map(|member| (member.path.as_path(), &member.kind))
        .collect();
    let mut seen = Vec::new();
    walk(
        tree,
        Path::new(""),
        (mode == InventoryMode::Legacy).then_some(&known),
        &mut seen,
    )?;
    // Children before parents.
    for (path, kind) in seen.iter().rev() {
        if path == Path::new(RECEIPT) {
            continue;
        }
        let parent = match path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => open_relative(tree, parent)?,
            None => fsx::open_dir(tree, ".").map_err(fs("open generation"))?,
        };
        let name = path.file_name().expect("member name");
        match (kind, known.get(path.as_path())) {
            (Some(MemberKind::Directory { .. }), Some(MemberKind::Directory { .. })) => {
                if !fsx::remove_dir(&parent, name).map_err(fs("remove generation directory"))? {
                    kept.push(base.join(path));
                }
            }
            (Some(kind), Some(expected)) if mode.matches(kind, expected) => {
                fsx::remove(&parent, name)?
            }
            _ => kept.push(base.join(path)),
        }
    }
    Ok(())
}

pub(crate) fn open_relative(tree: &OwnedFd, path: &Path) -> Result<OwnedFd> {
    let mut dir = fsx::open_dir(tree, ".").map_err(fs("open generation"))?;
    for part in path.iter() {
        dir = fsx::open_dir(&dir, part).map_err(fs("open generation"))?;
    }
    Ok(dir)
}

/// Run the candidate by absolute path in a clean scratch environment.
pub(crate) fn smoke(root: &Path, version: &str, target: &str) -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix("hirsel-smoke-")
        .tempdir()
        .map_err(fsx::io_failure("create smoke scratch"))?;
    let executable = root.join("hirsel");
    let failed = |detail: String| {
        Failure::new(
            Code::SmokeFailed,
            format!("candidate {}: {detail}", display_path(&executable)),
        )
    };
    let first = run_bounded(&executable, &["--version"], scratch.path()).map_err(failed)?;
    let line = first
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    if line != format!("hirsel {version}").as_bytes() {
        return Err(failed(format!(
            "reported {:?} instead of hirsel {version}",
            String::from_utf8_lossy(line)
        )));
    }
    let environment =
        run_bounded(&executable, &["env", "--json"], scratch.path()).map_err(failed)?;
    #[derive(Deserialize)]
    struct Product {
        registered: bool,
    }
    #[derive(Deserialize)]
    struct Environment {
        version: String,
        target: String,
        installed_root: Option<PathBuf>,
        products: BTreeMap<String, Product>,
    }
    let report: Environment = serde_json::from_slice(&environment)
        .map_err(|_| failed("env --json is not a toolchain report".into()))?;
    if report.version != version || report.target != target {
        return Err(failed(format!(
            "reports {} for {} instead of {version} for {target}",
            report.version, report.target
        )));
    }
    if report.installed_root.as_deref() != Some(root) {
        return Err(failed("reports a different installed root".into()));
    }
    for product in ["core", "std"] {
        if !report
            .products
            .get(product)
            .is_some_and(|product| product.registered)
        {
            return Err(failed(format!("does not register the {product} product")));
        }
    }
    Ok(())
}

fn run_bounded(
    executable: &Path,
    args: &[&str],
    scratch: &Path,
) -> std::result::Result<Vec<u8>, String> {
    let output = scratch.join("stdout");
    let errors = scratch.join("stderr");
    let open = |path: &Path| File::create(path).map_err(|error| format!("smoke output: {error}"));
    let mut child = Command::new(executable)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", scratch)
        .env("TMPDIR", scratch)
        .env("LC_ALL", "C")
        .current_dir(scratch)
        .stdin(Stdio::null())
        .stdout(open(&output)?)
        .stderr(open(&errors)?)
        .spawn()
        .map_err(|error| format!("cannot execute: {error}"))?;
    let deadline = Instant::now() + SMOKE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".into());
            }
            Err(error) => return Err(format!("wait failed: {error}")),
        }
    };
    let read = |path: &Path| -> Vec<u8> {
        let mut bytes = Vec::new();
        if let Ok(file) = File::open(path) {
            let _ = file.take(SMOKE_OUTPUT).read_to_end(&mut bytes);
        }
        bytes
    };
    if !status.success() {
        let diagnostic = read(&errors);
        return Err(format!(
            "`{}` failed ({status}): {}",
            args.join(" "),
            String::from_utf8_lossy(&diagnostic).trim_end()
        ));
    }
    Ok(read(&output))
}
