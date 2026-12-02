//! Capture the files named by a member manifest under the workspace's budget.
use super::{
    ARCHIVE_LIMIT, BTreeMap, BTreeSet, Content, File, FileId, ForeignCode, Package, Path,
    RefusalCase, Source, WalkError, walk,
};
use crate::package_content::{ArchiveRow, ForeignModule};

#[derive(Default)]
pub(super) struct CaptureBudget(Option<(usize, usize)>);

impl CaptureBudget {
    pub(super) fn bounded(max_files: usize, max_bytes: usize) -> Self {
        Self(Some((max_files, max_bytes)))
    }

    pub(super) fn limit(&self) -> usize {
        self.0
            .map_or(ARCHIVE_LIMIT, |(_, bytes)| bytes.min(ARCHIVE_LIMIT))
    }

    pub(super) fn debit(&mut self, length: usize) -> Result<(), String> {
        if let Some((files, bytes)) = &mut self.0 {
            *files = files
                .checked_sub(1)
                .ok_or("too many remote test workspace files")?;
            *bytes = bytes
                .checked_sub(length)
                .ok_or("remote test workspace exceeds its byte limit")?;
        }
        Ok(())
    }
}

fn file_error(path: &Path, field: &str, file: &str, error: &WalkError) -> String {
    format!(
        "{}: {field} {file:?} {}",
        path.display(),
        error.explain("package", "a regular file")
    )
}

pub(super) fn capture_member(
    dir: &File,
    manifest_path: &Path,
    package: &Package,
    inputs: &mut BTreeSet<FileId>,
    budget: &mut CaptureBudget,
) -> Result<(Content, BTreeMap<String, Source>, Vec<RefusalCase>), String> {
    let id = &package.id;
    let mut read = |file: &str, field: &str| {
        let result = walk(dir, Path::new(file))
            .and_then(|file| file.read(budget.limit()))
            .map_err(|error| file_error(manifest_path, field, file, &error))?;
        budget.debit(result.bytes.len())?;
        inputs.insert(result.identity);
        Ok::<_, String>(result.bytes)
    };
    let mut sources = |listed: &BTreeMap<String, Vec<String>>, field| {
        listed
            .iter()
            .map(|(file, module)| {
                Ok((
                    file.clone(),
                    Source {
                        module: module.clone(),
                        bytes: bytes::Bytes::from_owner(read(file, field)?),
                    },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()
    };
    let files = sources(&package.sources, "sources:")?;
    let tests = sources(&package.test_sources, "tests.sources:")?;
    let refusal_cases = package
        .refusal_cases
        .iter()
        .map(|path| {
            Ok(RefusalCase {
                path: path.clone(),
                bytes: bytes::Bytes::from_owner(read(path, "tests.refusals:")?),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut foreign = BTreeMap::new();
    for (module, spec) in &package.foreign {
        let field = format!("foreign.{}", module.join("."));
        let mut row = |row: &crate::package_manifest::Archive, what: &str| {
            Ok::<_, String>(ArchiveRow {
                path: row.file.clone(),
                pin: row.pin,
                system: row.system.clone(),
                bytes: read(&row.file, &format!("{field}: {what}"))?,
            })
        };
        let code = match &spec.code {
            crate::package_manifest::Code::Native { thread, archives } => ForeignCode::Native {
                thread: *thread,
                archives: archives
                    .iter()
                    .map(|(target, archive)| Ok((target.clone(), row(archive, "archive")?)))
                    .collect::<Result<_, String>>()?,
            },
            crate::package_manifest::Code::Wasm(module) => {
                ForeignCode::Wasm(row(module, "module")?)
            }
        };
        foreign.insert(
            module.clone(),
            ForeignModule {
                symbols: spec.symbols.clone(),
                code,
            },
        );
    }
    let content = Content {
        id: id.clone(),
        version: package.version.clone(),
        min_hirsel: package
            .min_hirsel
            .unwrap_or(hirsel_core_ids::hirsel_version::Core::LOCAL),
        bindings: BTreeMap::new(),
        files,
        foreign,
    };
    Ok((content, tests, refusal_cases))
}
