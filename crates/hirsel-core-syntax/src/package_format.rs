//! Package formatting is prepare-then-write: source refusals never leave a partial reformat.
use crate::{Diagnostic, ParseMode, ResourceRefusal, Symbols, format_verified, parse_bytes};
use hirsel_core_ids::path_error;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatAction {
    Check,
    Write,
}
#[derive(Clone, Debug)]
pub struct FormatRefusal {
    pub path: PathBuf,
    pub diagnostics: Vec<Diagnostic>,
    pub resource_refusal: Option<ResourceRefusal>,
}
#[derive(Clone, Debug, Default)]
pub struct FormatReport {
    /// All discovered inputs, in path order.
    pub files: Vec<PathBuf>,
    /// Inputs that differ from canonical formatting, even when a refusal prevents writing.
    pub differing: Vec<PathBuf>,
    pub refused: Vec<FormatRefusal>,
}

/// Format every input, in deterministic path order: `format_sources` over
/// `source_inputs(paths)`.
pub fn format_paths(
    paths: &[(PathBuf, ParseMode)],
    action: FormatAction,
) -> io::Result<FormatReport> {
    format_sources(source_inputs(paths)?, action)
}

/// The sources `paths` name, in path order. A file input is a source in its
/// given mode. A directory input contributes every .hirsel source below it,
/// recursively, in the directory's mode. Traversal skips `.git` directories
/// and directory symlinks. File symlinks are sources. Diagnostic fixtures are sources too: any
/// exemptions belong to the caller. Repeated paths are one source; giving two
/// modes for one path is invalid.
pub fn source_inputs(paths: &[(PathBuf, ParseMode)]) -> io::Result<Vec<(PathBuf, ParseMode)>> {
    fn discover(
        root: &Path,
        mode: ParseMode,
        out: &mut Vec<(PathBuf, ParseMode)>,
    ) -> io::Result<()> {
        let named = || path_error::at(root);
        for entry in fs::read_dir(root).map_err(named())? {
            let entry = entry.map_err(named())?;
            let path = entry.path();
            let kind = entry.file_type().map_err(path_error::at(&path))?;
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    discover(&path, mode, out)?;
                }
            } else if path.extension().is_some_and(|e| e == "hirsel") && path.is_file() {
                out.push((path, mode));
            }
        }
        Ok(())
    }
    let mut inputs = vec![];
    for (path, mode) in paths {
        if path.metadata().map_err(path_error::at(path))?.is_dir() {
            discover(path, *mode, &mut inputs)?;
        } else {
            inputs.push((path.clone(), *mode));
        }
    }
    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    for pair in inputs.windows(2) {
        if pair[0].0 == pair[1].0 && pair[0].1 != pair[1].1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "conflicting parse modes for one source",
            ));
        }
    }
    inputs.dedup_by(|a, b| a.0 == b.0);
    Ok(inputs)
}

/// Format each source in its mode, in the given order.
///
/// Parse and prepare every input before writing any. Check never modifies a file.
/// A parse/resource refusal returns a report and writes nothing. A read or
/// equivalence failure returns Err before any write. Write-time I/O errors may
/// leave earlier successfully written files.
pub fn format_sources(
    inputs: Vec<(PathBuf, ParseMode)>,
    action: FormatAction,
) -> io::Result<FormatReport> {
    let mut report = FormatReport::default();
    let mut prepared = vec![];
    let mut symbols = Symbols::default();
    for (path, mode) in inputs {
        let bytes = fs::read(&path).map_err(path_error::at(&path))?;
        let parsed = parse_bytes(&bytes, mode, &mut symbols);
        match format_verified(&parsed, mode, &mut symbols)
            .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?
        {
            Some(text) if text.as_bytes() != bytes => {
                report.differing.push(path.clone());
                prepared.push((path.clone(), text));
            }
            Some(_) => {}
            None => report.refused.push(FormatRefusal {
                path: path.clone(),
                diagnostics: parsed.diagnostics,
                resource_refusal: parsed.resource_refusal,
            }),
        }
        report.files.push(path);
    }
    if action == FormatAction::Write && report.refused.is_empty() {
        for (path, text) in prepared {
            fs::write(&path, text).map_err(path_error::at(&path))?;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Directory(tempfile::TempDir);
    impl Directory {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            fs::create_dir(root.path().join("nested")).unwrap();
            Self(root)
        }
        fn format(&self, mode: ParseMode, action: FormatAction) -> io::Result<FormatReport> {
            format_paths(&[(self.0.path().to_owned(), mode)], action)
        }
        fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }
    #[test]
    fn package_check_lists_differences_and_write_is_canonical() {
        let dir = Directory::new();
        let a = dir.write("a.hirsel", b"fn a(){1}");
        let b = dir.write("nested/b.hirsel", b"fn b(){}\n");
        dir.write("ignored.txt", b"not source");
        let report = dir.format(ParseMode::Source, FormatAction::Check).unwrap();
        assert_eq!(report.files, [a.clone(), b.clone()]);
        assert_eq!(report.differing, [a.clone(), b.clone()]);
        assert!(report.refused.is_empty());
        assert_eq!(fs::read(&a).unwrap(), b"fn a(){1}");
        let written = dir.format(ParseMode::Source, FormatAction::Write).unwrap();
        assert_eq!(written.differing, report.differing);
        assert_eq!(fs::read_to_string(a).unwrap(), "fn a() {\n    1\n}\n");
        let clean = dir.format(ParseMode::Source, FormatAction::Check).unwrap();
        assert!(clean.differing.is_empty());
        assert!(clean.refused.is_empty());
    }
    #[test]
    fn refused_source_and_invalid_utf8_leave_every_input_unchanged() {
        for bad in [b"fn broken(".as_slice(), b"\xff".as_slice()] {
            let dir = Directory::new();
            let a = dir.write("a.hirsel", b"fn a(){1}");
            let b = dir.write("nested/b.hirsel", bad);
            let report = dir.format(ParseMode::Source, FormatAction::Write).unwrap();
            assert_eq!(report.differing, [a.clone()]);
            assert_eq!(report.refused.len(), 1);
            assert_eq!(report.refused[0].path, b);
            assert!(!report.refused[0].diagnostics.is_empty());
            assert_eq!(fs::read(a).unwrap(), b"fn a(){1}");
            assert_eq!(fs::read(b).unwrap(), bad);
        }
    }

    #[test]
    fn package_format_skips_git_metadata_at_every_level() {
        let dir = Directory::new();
        fs::create_dir(dir.0.path().join(".git")).unwrap();
        fs::create_dir(dir.0.path().join("nested/.git")).unwrap();
        let broken = b"fn broken(";
        let git = dir.write(".git/toolchain.hirsel", broken);
        let nested_git = dir.write("nested/.git/toolchain.hirsel", broken);
        let source = dir.write("nested/checked.hirsel", b"fn f(){1}");

        let report = dir.format(ParseMode::Source, FormatAction::Write).unwrap();
        assert!(report.refused.is_empty());
        assert_eq!(report.files, [source.clone()]);
        assert_eq!(fs::read_to_string(source).unwrap(), "fn f() {\n    1\n}\n");
        assert_eq!(fs::read(git).unwrap(), broken);
        assert_eq!(fs::read(nested_git).unwrap(), broken);
    }
    #[test]
    fn core_signature_mode_and_io_errors_are_explicit() {
        let dir = Directory::new();
        let a = dir.write("a.hirsel", b"pub fn f(x:u64)->u64");
        assert_eq!(
            dir.format(ParseMode::Source, FormatAction::Write)
                .unwrap()
                .refused
                .len(),
            1
        );
        assert!(
            dir.format(ParseMode::Signatures, FormatAction::Write)
                .unwrap()
                .refused
                .is_empty()
        );
        assert_eq!(fs::read_to_string(&a).unwrap(), "pub fn f(x: u64) -> u64\n");
        assert!(
            format_paths(
                &[(a.clone(), ParseMode::Source), (a, ParseMode::Signatures)],
                FormatAction::Write
            )
            .is_err()
        );
        let a = dir.write("a.hirsel", b"fn a(){1}");
        assert!(
            format_paths(
                &[
                    (a.clone(), ParseMode::Source),
                    (dir.0.path().join("z.hirsel"), ParseMode::Source)
                ],
                FormatAction::Write
            )
            .is_err()
        );
        assert_eq!(fs::read(a).unwrap(), b"fn a(){1}");
    }
    #[cfg(unix)]
    #[test]
    fn directory_symlinks_are_not_traversed_and_file_symlinks_are_sources() {
        use std::os::unix::fs::symlink;
        let dir = Directory::new();
        let file = dir.write("a.hirsel", b"fn a(){1}");
        symlink(dir.0.path(), dir.0.path().join("nested/cycle")).unwrap();
        let link = dir.0.path().join("b.hirsel");
        symlink(&file, &link).unwrap();
        let report = dir.format(ParseMode::Source, FormatAction::Check).unwrap();
        assert_eq!(report.files, [file, link]);
    }
}
