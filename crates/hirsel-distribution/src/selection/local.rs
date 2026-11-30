use crate::{
    Failure, Result,
    install::{BuildRecord, read_record, valid_hex},
};
use rustix::fs::{Access, AtFlags, CWD, accessat};
use std::{
    fs::{self, File},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Eq, PartialEq)]
pub struct LocalCompiler {
    pub executable: PathBuf,
    pub product: Option<PathBuf>,
    pub commit: Option<String>,
}

impl LocalCompiler {
    pub fn inspect(path: &Path, launcher: &Path, expect_commit: Option<&str>) -> Result<Self> {
        let invalid = |why: &str| Failure::input("toolchain", format!("{}: {why}", path.display()));
        if !path.is_absolute() {
            return Err(invalid("local toolchain path must be absolute"));
        }
        let physical = path
            .canonicalize()
            .map_err(|e| Failure::filesystem(&format!("resolve {}", path.display()), e))?;
        let (executable, product) = if physical.is_dir() {
            crate::tree::local_product(&physical)?;
            let executable = physical
                .join("hirsel")
                .canonicalize()
                .map_err(|_| invalid("product has no hirsel executable"))?;
            if executable.parent() != Some(&physical) {
                return Err(invalid(
                    "product compiler must reside beside its registration",
                ));
            }
            (executable, Some(physical))
        } else {
            (physical, None)
        };
        let meta = fs::metadata(&executable)
            .map_err(|e| Failure::filesystem("inspect local compiler", e))?;
        if !meta.is_file() || accessat(CWD, &executable, Access::EXEC_OK, AtFlags::EACCESS).is_err()
        {
            return Err(invalid("local compiler is not executable"));
        }
        let own = fs::metadata(launcher).map_err(|e| Failure::filesystem("inspect launcher", e))?;
        if (meta.dev(), meta.ino()) == (own.dev(), own.ino()) {
            return Err(invalid("local compiler is the launcher itself"));
        }
        let mut commit = None;
        if let Some(expected) = expect_commit {
            let root = product
                .as_ref()
                .ok_or_else(|| invalid("a bare compiler cannot attest a source commit"))?;
            let record: BuildRecord = read_record(&root.join("hirsel-build.json"), false)
                .map_err(|_| invalid("missing or invalid local build record"))?;
            if !valid_hex(expected, 40) || record.commit != expected {
                return Err(invalid(
                    "local build record differs from the expected commit",
                ));
            }
            let mut file = File::open(&executable)
                .map_err(|e| Failure::filesystem("open local compiler", e))?;
            let (_, digest) = crate::tree::hash_reader(&mut file)
                .map_err(|e| Failure::filesystem("hash local compiler", e))?;
            if digest != record.hirsel_sha256 {
                return Err(invalid("local compiler differs from its build record"));
            }
            commit = Some(record.commit);
        }
        Ok(Self {
            executable,
            product,
            commit,
        })
    }
}
