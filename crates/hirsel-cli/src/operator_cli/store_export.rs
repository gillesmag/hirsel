use crate::operator_cli::store_served::read_record;
use hirsel_core_ids::hex;
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

type Error = Box<dyn std::error::Error>;

const FILE: u8 = 2;
const DATA: u8 = 3;
const MANIFEST: &str = "manifest.json";

#[derive(Default)]
pub(super) struct ExportOptions {
    pub format: Option<String>,
    pub out: Option<String>,
    pub since: Option<String>,
}

#[derive(Deserialize)]
struct Boundary {
    branch: u32,
    version: String,
    token: Option<String>,
}

#[derive(Deserialize)]
struct Cursor {
    schema_version: u32,
    store_id: String,
    boundary: Boundary,
    scope: Vec<String>,
}

pub(super) struct Export {
    format: String,
    out: PathBuf,
    since: Option<Cursor>,
    scope: Vec<String>,
    json: bool,
}

impl Export {
    pub(super) fn new(
        options: ExportOptions,
        mut scope: Vec<String>,
        json: bool,
    ) -> Result<Self, Error> {
        let format = options.format.ok_or("store export requires --format")?;
        if !matches!(format.as_str(), "jsonl" | "csv" | "parquet") {
            return Err("store export --format requires jsonl, csv or parquet".into());
        }
        let out = PathBuf::from(options.out.ok_or("store export requires --out")?);
        if out.file_name().is_none() {
            return Err("store export --out requires a new directory".into());
        }
        scope.sort_unstable();
        scope.dedup();
        let since = options
            .since
            .map(|path| -> Result<Cursor, Error> {
                let input = BufReader::new(File::open(&path)?);
                let mut cursor: Cursor =
                    serde_json::from_reader(input).map_err(|error| format!("{path}: {error}"))?;
                if cursor.schema_version != 1
                    || !hex::decode(&cursor.store_id).is_some_and(|id| id.len() == 16)
                    || cursor.boundary.version.parse::<u64>().is_err()
                    || cursor.boundary.token.as_ref().is_some_and(|token| {
                        hex::decode(token).is_none_or(|value| value.is_empty())
                    })
                {
                    return Err("store export --since requires a Store export manifest".into());
                }
                cursor.scope.sort_unstable();
                cursor.scope.dedup();
                Ok(cursor)
            })
            .transpose()?;
        if let Some(base) = &since {
            if scope.is_empty() {
                scope.clone_from(&base.scope);
            } else if scope != base.scope {
                return Err("store export --since requires the manifest's collection scope".into());
            }
        }
        Ok(Self {
            format,
            out,
            since,
            scope,
            json,
        })
    }

    pub(super) fn incremental(&self) -> bool {
        self.since.is_some()
    }

    pub(super) fn operands(&self) -> Vec<String> {
        let mut words = vec![self.format.clone()];
        if let Some(base) = &self.since {
            words.extend([
                base.store_id.clone(),
                base.boundary.token.clone().unwrap_or_else(|| "-".into()),
                base.boundary.branch.to_string(),
                base.boundary.version.clone(),
            ]);
        } else {
            words.push("-".into());
        }
        words.extend(self.scope.iter().cloned());
        words
    }
}

/// The helper has no output directory grant. It sends file names and chunks, and
/// the CLI publishes the private staging directory after a successful exit.
pub(super) struct Sink {
    export: Export,
    stage: tempfile::TempDir,
    file: Option<BufWriter<File>>,
    manifest: bool,
}

impl Sink {
    pub(super) fn new(export: Export) -> Result<Self, Error> {
        match fs::symlink_metadata(&export.out) {
            Ok(_) => return Err("store export --out requires a new directory".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
        let parent = export
            .out
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let stage = tempfile::Builder::new()
            .prefix(".hirsel-export-")
            .tempdir_in(parent)?;
        Ok(Self {
            export,
            stage,
            file: None,
            manifest: false,
        })
    }

    pub(super) fn record(&mut self, tag: u8, body: &[u8]) -> Result<(), Error> {
        match tag {
            FILE => {
                let name = std::str::from_utf8(body)?;
                if self.manifest || (name != MANIFEST && !data_name(name, &self.export.format)) {
                    return Err("invalid Store export filename".into());
                }
                self.close()?;
                self.file = Some(BufWriter::new(File::create_new(
                    self.stage.path().join(name),
                )?));
                self.manifest = name == MANIFEST;
            }
            DATA => self
                .file
                .as_mut()
                .ok_or("Store export data without a file")?
                .write_all(body)?,
            _ => return Err("invalid Store export record".into()),
        }
        Ok(())
    }

    fn close(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }
        Ok(())
    }

    pub(super) fn finish(mut self, status: i32) -> Result<i32, Error> {
        if status != 0 {
            return Ok(status);
        }
        if !self.manifest {
            return Err("the Store export ended before manifest.json".into());
        }
        self.close()?;
        let mut manifest = self
            .export
            .json
            .then(|| File::open(self.stage.path().join(MANIFEST)))
            .transpose()?;
        renameat_with(
            CWD,
            self.stage.path(),
            CWD,
            &self.export.out,
            RenameFlags::NOREPLACE,
        )?;
        let _ = self.stage.keep();
        if let Some(file) = &mut manifest {
            io::copy(file, &mut hirsel_guard::output::stdout().lock())?;
        } else {
            println!("{}", self.export.out.join(MANIFEST).display());
        }
        Ok(0)
    }
}

fn data_name(name: &str, format: &str) -> bool {
    name.split_once('.').is_some_and(|(stem, ext)| {
        stem.strip_prefix("part-").is_some_and(|suffix| {
            !suffix.is_empty()
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'-')
                && ext == format
        })
    })
}

pub(super) fn run_helper(mut command: Command, export: Option<Export>) -> Result<i32, Error> {
    let Some(export) = export else {
        return Ok(command.status()?.code().unwrap_or(1));
    };
    let mut sink = Sink::new(export)?;
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    let read = (|| {
        let mut output = BufReader::new(child.stdout.take().ok_or("no Store export pipe")?);
        while let Some((tag, body)) = read_record(&mut output)? {
            sink.record(tag, &body)?;
        }
        Ok::<(), Error>(())
    })();
    let status = child.wait()?.code().unwrap_or(1);
    read?;
    sink.finish(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_manifest(scope: &[&str], token: Option<&str>) -> String {
        serde_json::json!({
            "schema_version": 1,
            "mode": "full",
            "format": "jsonl",
            "store_id": "0123456789abcdef0123456789abcdef",
            "boundary": {
                "branch": 0,
                "version": "12",
                "token": token,
            },
            "scope": scope,
            "collections": []
        })
        .to_string()
    }

    #[test]
    fn export_validates_options_and_since_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("dump");
        let manifest_path = dir.path().join("manifest.json");
        fs::write(
            &manifest_path,
            valid_manifest(&["users", "orders"], Some("abcd")),
        )
        .unwrap();

        assert!(
            Export::new(
                ExportOptions {
                    format: None,
                    out: Some(out.to_string_lossy().into_owned()),
                    since: None,
                },
                vec![],
                false,
            )
            .is_err()
        );
        assert!(
            Export::new(
                ExportOptions {
                    format: Some("xml".into()),
                    out: Some(out.to_string_lossy().into_owned()),
                    since: None,
                },
                vec![],
                false,
            )
            .is_err()
        );
        assert!(
            Export::new(
                ExportOptions {
                    format: Some("parquet".into()),
                    out: None,
                    since: None,
                },
                vec![],
                false,
            )
            .is_err()
        );

        let inherited = Export::new(
            ExportOptions {
                format: Some("parquet".into()),
                out: Some(out.to_string_lossy().into_owned()),
                since: Some(manifest_path.to_string_lossy().into_owned()),
            },
            vec![],
            true,
        )
        .unwrap();
        assert!(inherited.incremental());
        assert_eq!(
            inherited.operands(),
            vec![
                "parquet",
                "0123456789abcdef0123456789abcdef",
                "abcd",
                "0",
                "12",
                "orders",
                "users",
            ]
        );

        // Explicit matching scope (any order / duplicate) succeeds; mismatched scope fails.
        assert!(
            Export::new(
                ExportOptions {
                    format: Some("csv".into()),
                    out: Some(out.to_string_lossy().into_owned()),
                    since: Some(manifest_path.to_string_lossy().into_owned()),
                },
                vec!["orders".into(), "users".into(), "orders".into()],
                false,
            )
            .is_ok()
        );
        assert!(
            Export::new(
                ExportOptions {
                    format: Some("csv".into()),
                    out: Some(out.to_string_lossy().into_owned()),
                    since: Some(manifest_path.to_string_lossy().into_owned()),
                },
                vec!["orders".into()],
                false,
            )
            .is_err()
        );
    }

    #[test]
    fn sink_publishes_atomically_and_rejects_bad_names_or_existing_out() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("published");
        let export = Export::new(
            ExportOptions {
                format: Some("jsonl".into()),
                out: Some(out.to_string_lossy().into_owned()),
                since: None,
            },
            vec![],
            false,
        )
        .unwrap();
        let mut sink = Sink::new(export).unwrap();
        assert!(sink.record(DATA, b"orphan").is_err());
        assert!(sink.record(FILE, b"../escape.jsonl").is_err());
        assert!(sink.record(FILE, b"part-0000.csv").is_err());
        sink.record(FILE, b"part-0000.jsonl").unwrap();
        sink.record(DATA, b"{\"key\":\"1\",\"value\":1}\n").unwrap();
        sink.record(FILE, b"manifest.json").unwrap();
        sink.record(DATA, b"{\"schema_version\":1}\n").unwrap();
        assert!(sink.record(FILE, b"part-0001.jsonl").is_err());
        assert_eq!(sink.finish(0).unwrap(), 0);
        assert!(out.join("part-0000.jsonl").is_file());
        assert!(out.join("manifest.json").is_file());

        // Existing --out is refused before staging.
        let again = Export::new(
            ExportOptions {
                format: Some("jsonl".into()),
                out: Some(out.to_string_lossy().into_owned()),
                since: None,
            },
            vec![],
            false,
        )
        .unwrap();
        assert!(Sink::new(again).is_err());

        // Non-zero exit leaves --out absent and cleans up the staging directory.
        let failed_out = dir.path().join("failed");
        let failed = Export::new(
            ExportOptions {
                format: Some("jsonl".into()),
                out: Some(failed_out.to_string_lossy().into_owned()),
                since: None,
            },
            vec![],
            false,
        )
        .unwrap();
        let mut failed_sink = Sink::new(failed).unwrap();
        failed_sink.record(FILE, b"part-0000.jsonl").unwrap();
        failed_sink.record(DATA, b"partial").unwrap();
        assert_eq!(failed_sink.finish(1).unwrap(), 1);
        assert!(!failed_out.exists());
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".hirsel-export-")
            })
            .collect();
        assert!(left.is_empty(), "staging dir leaked: {left:?}");
    }
}
