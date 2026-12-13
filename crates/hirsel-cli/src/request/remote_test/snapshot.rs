use super::{Error, Selection};
use hirsel_core_ids::ContentHash;
use hirsel_pkg::{
    package_content::ForeignCode,
    package_dir::{MANIFEST, TestRuns},
    package_files::{WalkError, open_directory, walk},
    package_manifest::SourceLocation,
    package_workspace::{Edge, Workspace},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

pub(super) const VERSION: u32 = 2;
pub(super) const FILES: usize = 8192;
pub(super) const BYTES: usize = 32 << 20;
pub(super) const HEADER: usize = 2 << 20;
pub(super) const WIRE_BYTES: usize = 4 + HEADER + BYTES;
const PATH: usize = 1024;

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Input {
    pub version: u32,
    pub checker: String,
    pub member: String,
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal: Option<hirsel_core_ids::CodegenProfile>,
    pub failed: Option<Vec<Selection>>,
    /// Each logical binding has a private subtree under fixtures/.
    pub fixtures: BTreeSet<String>,
    pub directories: BTreeSet<String>,
    pub files: Vec<Entry>,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub path: String,
    pub bytes: usize,
    pub digest: String,
}

pub(super) struct Encoded {
    pub body: Vec<u8>,
    pub id: String,
}

#[derive(Default, Eq, PartialEq)]
pub(super) struct Files {
    size: usize,
    files: BTreeMap<String, Vec<u8>>,
    versions: BTreeMap<String, Version>,
    directories: BTreeSet<String>,
    visited: usize,
}

#[derive(Eq, PartialEq)]
struct Version {
    device: u64,
    inode: u64,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl From<Metadata> for Version {
    fn from(file: Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            bytes: file.len(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }
}

impl Files {
    fn insert(&mut self, path: String, bytes: Vec<u8>) -> Result<(), Error> {
        relative(&path)?;
        if let Some(previous) = self.files.get(&path) {
            if previous != &bytes {
                return Err("a remote test snapshot input changed during capture".into());
            }
            return Ok(());
        }
        if self.files.len() == FILES || bytes.len() > self.remaining() {
            return Err("remote test snapshot exceeds its file or byte limit".into());
        }
        self.size += bytes.len();
        self.files.insert(path, bytes);
        Ok(())
    }

    fn remaining(&self) -> usize {
        BYTES - self.size
    }

    fn read(
        &mut self,
        dir: &File,
        relative: &Path,
        wire: String,
        expected: Option<&[u8]>,
    ) -> Result<(), Error> {
        let (mut file, _) =
            walk(dir, relative)
                .and_then(|file| file.reader())
                .map_err(|error| {
                    format!(
                        "snapshot {}: {}",
                        relative.display(),
                        error.explain("declared tree", "a regular file")
                    )
                })?;
        let limit = expected.map_or_else(|| self.remaining(), <[u8]>::len);
        let before = Version::from(file.metadata()?);
        let mut bytes = Vec::new();
        (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > limit
            || Version::from(file.metadata()?) != before
            || expected.is_some_and(|expected| bytes != expected)
        {
            return Err("a remote test snapshot input changed or exceeds its byte limit".into());
        }
        if self
            .versions
            .get(&wire)
            .is_some_and(|previous| previous != &before)
        {
            return Err("a remote test snapshot input changed during capture".into());
        }
        self.versions.insert(wire.clone(), before);
        self.insert(wire, bytes)
    }

    fn tree(&mut self, root: &File, prefix: &str, here: &Path, fixture: bool) -> Result<(), Error> {
        use std::os::unix::ffi::OsStrExt;
        self.visited += 1;
        if self.visited > 4 * FILES {
            return Err("remote test snapshot exceeds its discovery limit".into());
        }
        let directory = walk(root, here)
            .and_then(|entry| entry.directory())
            .map_err(|error| error.explain("declared tree", "a directory"))?;
        use rustix::fs::{Dir, Mode, OFlags, openat};
        let listing = openat(
            &directory,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        for item in Dir::new(listing)? {
            let item = item?;
            let name = item.file_name().to_bytes();
            if matches!(name, b"." | b"..") {
                continue;
            }
            self.visited += 1;
            if self.visited > 4 * FILES {
                return Err("remote test snapshot exceeds its discovery limit".into());
            }
            let name = std::ffi::OsStr::from_bytes(name);
            let path = here.join(name);
            let kind = rustix::fs::statat(&directory, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
                .map(|stat| rustix::fs::FileType::from_raw_mode(stat.st_mode))?;
            if kind == rustix::fs::FileType::Directory {
                let name = text(&path)?;
                relative(name)?;
                if fixture {
                    self.directories.insert(format!("{prefix}/{name}"));
                }
                self.tree(root, prefix, &path, fixture)?;
            } else if fixture || path.extension().is_some_and(|ext| ext == "hirsel") {
                if fixture && kind != rustix::fs::FileType::RegularFile {
                    return Err("remote test fixtures require regular files and directories".into());
                }
                self.read(root, &path, format!("{prefix}/{}", text(&path)?), None)?;
            }
        }
        Ok(())
    }

    pub(super) fn capture(
        scope: &Path,
        fixtures: &BTreeMap<String, &Path>,
    ) -> Result<(Self, String), Error> {
        if fixtures.len() > FILES {
            return Err("too many remote test fixtures".into());
        }
        let mut files = Self::default();
        let workspace = Workspace::discover_remote_test(scope, None, FILES, BYTES)?;
        let member = if let Some(mut workspace) = workspace {
            workspace.include_test_dependencies()?;
            files.workspace(&workspace, fixtures)?
        } else {
            files.tree(&open_directory(scope)?, "workspace", Path::new(""), false)?;
            String::new()
        };
        for (name, path) in fixtures {
            binding(name)?;
            let path = fs::canonicalize(path)?;
            let dir = open_directory(&path)?;
            files.tree(&dir, &format!("fixtures/{name}"), Path::new(""), true)?;
        }
        Ok((files, member))
    }

    fn workspace(
        &mut self,
        workspace: &Workspace,
        fixtures: &BTreeMap<String, &Path>,
    ) -> Result<String, Error> {
        let root = &workspace.directory;
        let manifest = workspace
            .captured_manifest(&workspace.root)?
            .ok_or("remote test workspace has no root manifest")?;
        self.read(
            &workspace.root,
            Path::new(MANIFEST),
            format!("workspace/{MANIFEST}"),
            Some(&manifest.bytes),
        )?;
        let lock = hirsel_pkg_registry::package_lock::Lock::workspace_name(workspace, true);
        match walk(&workspace.root, Path::new(lock)) {
            Err(WalkError::Missing) => {}
            _ => self.read(
                &workspace.root,
                Path::new(lock),
                format!("workspace/{lock}"),
                None,
            )?,
        }
        for member in workspace.members.values() {
            if let Some(tests) = &member.package.tests {
                let mut runs = TestRuns::from_config(tests, &member.manifest_path)?;
                runs.try_grants(|grants| {
                    super::worker::validate_grants(grants, |name| fixtures.contains_key(name))
                })?;
            }
            let path = member.manifest_path.strip_prefix(root)?;
            let declared = path.parent().ok_or("member has no parent")?;
            if declared != member.directory {
                return Err(
                    "remote tests require workspace members without directory aliases".into(),
                );
            }
            let dir = walk(&workspace.root, declared)
                .and_then(|entry| entry.directory())
                .map_err(|error| error.explain("workspace", "a member directory"))?;
            let manifest = workspace
                .captured_manifest(&dir)?
                .ok_or("workspace member changed during snapshot capture")?;
            self.read(
                &workspace.root,
                path,
                format!("workspace/{}", text(path)?),
                Some(&manifest.bytes),
            )?;
            let mut add = |name: &str, bytes: &[u8]| {
                let path = declared.join(name);
                self.read(
                    &workspace.root,
                    &path,
                    format!("workspace/{}", text(&path)?),
                    Some(bytes),
                )
            };
            for (name, source) in member.content.files.iter().chain(&member.tests) {
                add(name, &source.bytes)?;
            }
            for case in &member.refusal_cases {
                add(&case.path, &case.bytes)?;
            }
            for module in member.content.foreign.values() {
                match &module.code {
                    ForeignCode::Native { archives, .. } => {
                        for row in archives.values() {
                            add(&row.path, &row.bytes)?;
                        }
                    }
                    ForeignCode::Wasm { module: row, .. } => add(&row.path, &row.bytes)?,
                }
            }
        }
        let archives = workspace
            .members
            .values()
            .flat_map(|member| member.edges.values())
            .filter_map(|edge| match edge {
                Edge::Published(_, Some(SourceLocation::Archive(path))) => Some(path),
                _ => None,
            })
            .chain(
                workspace
                    .selections
                    .values()
                    .filter_map(|(_, source)| match source {
                        Some(SourceLocation::Archive(path)) => Some(path),
                        _ => None,
                    }),
            )
            .collect::<BTreeSet<_>>();
        for path in archives {
            self.read(
                &workspace.root,
                Path::new(path),
                format!("workspace/{path}"),
                None,
            )?;
        }
        let member = &workspace.members[workspace.selected()?];
        Ok(text(&member.directory)?.to_owned())
    }

    pub(super) fn encode(
        self,
        checker: String,
        member: String,
        options: Vec<String>,
        goal: Option<hirsel_core_ids::CodegenProfile>,
        failed: Option<Vec<Selection>>,
        fixtures: BTreeSet<String>,
    ) -> Result<Encoded, Error> {
        let files = self
            .files
            .iter()
            .map(|(path, bytes)| Entry {
                path: path.clone(),
                bytes: bytes.len(),
                digest: ContentHash::of_bytes(bytes).to_string(),
            })
            .collect();
        let request = Input {
            version: VERSION,
            checker,
            member,
            options,
            goal,
            failed,
            fixtures,
            directories: self.directories,
            files,
        };
        request.validate()?;
        let header = serde_json::to_vec(&request)?;
        if header.len() > HEADER {
            return Err("remote test snapshot exceeds its metadata limit".into());
        }
        let mut body = Vec::with_capacity(4 + header.len() + self.size);
        body.extend_from_slice(&(header.len() as u32).to_be_bytes());
        body.extend_from_slice(&header);
        for bytes in self.files.into_values() {
            body.extend(bytes);
        }
        Ok(Encoded {
            body,
            id: ContentHash::of_bytes(&header).to_string(),
        })
    }
}

impl Input {
    pub(super) fn materialize(root: &Path, mut body: impl Read) -> Result<(Self, String), Error> {
        let mut length = [0; 4];
        body.read_exact(&mut length)?;
        let length = u32::from_be_bytes(length) as usize;
        if length > HEADER {
            return Err("remote test snapshot exceeds its metadata limit".into());
        }
        let mut header = vec![0; length];
        body.read_exact(&mut header)?;
        let request: Self = serde_json::from_slice(&header)?;
        request.validate()?;

        let workspace = root.join("workspace");
        fs::create_dir(&workspace)?;
        for fixture in &request.fixtures {
            fs::create_dir_all(root.join("fixtures").join(fixture))?;
        }
        for directory in &request.directories {
            fs::create_dir_all(root.join(directory))?;
        }
        for entry in &request.files {
            let mut bytes = vec![0; entry.bytes];
            body.read_exact(&mut bytes)?;
            if ContentHash::of_bytes(&bytes).to_string() != entry.digest {
                return Err("remote test snapshot digest mismatch".into());
            }
            let path = root.join(&entry.path);
            fs::create_dir_all(path.parent().ok_or("invalid snapshot path")?)?;
            let mut file = File::create_new(path)?;
            file.write_all(&bytes)?;
        }
        if body.read(&mut [0])? != 0 {
            return Err("remote test snapshot has trailing bytes".into());
        }
        if !workspace.join(&request.member).is_dir() {
            return Err("remote test snapshot is missing its selected member".into());
        }
        Ok((request, ContentHash::of_bytes(&header).to_string()))
    }

    fn validate(&self) -> Result<(), Error> {
        if self.version != VERSION {
            return Err("unsupported remote test snapshot version".into());
        }
        if self.checker.len() != 64
            || !self
                .checker
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("invalid remote test checker identity".into());
        }
        if !self.member.is_empty() {
            relative(&self.member)?;
        }
        if self.files.len() > FILES || self.fixtures.len() > FILES || self.directories.len() > FILES
        {
            return Err("remote test snapshot exceeds its file limit".into());
        }
        for name in &self.fixtures {
            binding(name)?;
        }
        for directory in &self.directories {
            relative(directory)?;
            if !self.in_fixture(directory) {
                return Err("remote test snapshot directory has no declared fixture".into());
            }
        }
        let mut previous = "";
        let mut remaining = BYTES;
        for entry in &self.files {
            relative(&entry.path)?;
            if entry.path.as_str() <= previous {
                return Err("remote test snapshot file paths must be unique and ordered".into());
            }
            previous = &entry.path;
            if !entry.path.starts_with("workspace/") && !self.in_fixture(&entry.path) {
                return Err("remote test snapshot file has no declared root".into());
            }
            remaining = remaining
                .checked_sub(entry.bytes)
                .ok_or("remote test snapshot exceeds its byte limit")?;
        }
        Ok(())
    }

    fn in_fixture(&self, path: &str) -> bool {
        path.strip_prefix("fixtures/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(binding, _)| self.fixtures.contains(binding))
    }
}

fn text(path: &Path) -> Result<&str, Error> {
    path.to_str()
        .ok_or_else(|| "remote test snapshot path must be UTF-8".into())
}

pub(super) fn relative(path: &str) -> io::Result<()> {
    if path.len() > PATH
        || path.split('/').count() > 64
        || path.contains(['\0', '\\'])
        || path.split('/').any(|part| matches!(part, "" | "." | ".."))
        || !Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(io::Error::other(
            "remote test snapshot path must be a normalized relative path",
        ));
    }
    Ok(())
}

pub(super) fn binding(name: &str) -> io::Result<()> {
    relative(name)?;
    if name.contains('/') {
        return Err(io::Error::other(
            "remote test fixture name must be one path component",
        ));
    }
    Ok(())
}
