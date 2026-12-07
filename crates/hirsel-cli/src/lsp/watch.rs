//! `//>` inline watch expressions and `hirsel/eval` LSP requests.
//!
//! Watch comments (`//> <expr>`) are ordinary Hirsel line comments, so they
//! never affect builds or `dev_build::source_layout`. In the LSP, each watch
//! comment evaluates against a live `hirsel dev` session (when one is running
//! for the file's package) or pure in-process via `EditorSession`'s warm
//! `Driver` and `std_image`, cached by `(expr, closure_hash)`.
use super::inlay_hints::Hint;
use super::snapshot::EditorSnapshot;
use crate::eval::{EvalWireReply, EvalWireRequest, eval_in_editor};
use hirsel_core_driver::{CoreImage, Driver, Meter, PackageProduct};
use hirsel_core_ids::ContentHash;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const CACHE_CAP: usize = 256;

/// One `//> <expr>` watch comment found in a `.hirsel` source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WatchComment {
    pub(super) end_offset: u32,
    pub(super) expr: String,
}

/// Extract every `//> <expr>` line from `source` with its end-of-line byte offset.
pub(super) fn parse_watches(source: &str) -> Vec<WatchComment> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    for raw_line in source.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("//>") {
            let expr = rest.trim();
            if !expr.is_empty() {
                let end = offset + line.len();
                if let Ok(end_offset) = u32::try_from(end) {
                    out.push(WatchComment {
                        end_offset,
                        expr: expr.to_owned(),
                    });
                }
            }
        }
        offset += raw_line.len();
    }
    out
}

/// Content-addressed cache for pure watch evaluations so unchanged watches cost 0 ms.
#[derive(Default)]
pub(super) struct WatchCache {
    entries: BTreeMap<(ContentHash, String), String>,
}

impl WatchCache {
    fn get(&self, key: &(ContentHash, String)) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    fn insert(&mut self, key: (ContentHash, String), label: String) {
        if self.entries.len() >= CACHE_CAP {
            self.entries.clear();
        }
        self.entries.insert(key, label);
    }
}

fn format_watch_label(reply: &EvalWireReply) -> String {
    if reply.exit_code == 0 {
        let value = reply.value.as_deref().unwrap_or("()");
        let short: String = value.chars().take(120).collect();
        return format!(" => {short}");
    }
    let summary = reply
        .diagnostics
        .first()
        .map(|d| d.message.as_str())
        .or_else(|| reply.causes.first().map(String::as_str))
        .or(reply.receipt.cap.as_deref())
        .unwrap_or("eval failed");
    let short: String = summary.chars().take(80).collect();
    format!(" => error: {short}")
}

fn overlay_digest(
    package_dir: Option<&Path>,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
) -> ContentHash {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if let Some(dir) = package_dir {
        parts.push(dir.as_os_str().as_encoded_bytes().to_vec());
    }
    for (path, bytes) in overlays {
        parts.push(path.as_os_str().as_encoded_bytes().to_vec());
        parts.push(bytes.clone());
    }
    let slices: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
    ContentHash::of_parts("hirsel.lsp.watch.v1", slices)
}

/// Evaluate all `//>` watch comments in open `.hirsel` files and attach their
/// inline hints to `snapshot.hints`.
pub(super) fn populate_watch_hints(
    driver: &mut Driver,
    std_image: &mut Option<Arc<CoreImage>>,
    cache: &mut WatchCache,
    snapshot: &mut EditorSnapshot,
) {
    let candidates: Vec<(PathBuf, Vec<WatchComment>)> = snapshot
        .inputs
        .overlay
        .iter()
        .filter(|(path, _)| {
            snapshot.inputs.owns(path) && path.extension().is_some_and(|e| e == "hirsel")
        })
        .filter_map(|(path, doc)| {
            let text = std::str::from_utf8(&doc.text.bytes).ok()?;
            let watches = parse_watches(text);
            (!watches.is_empty()).then(|| (path.clone(), watches))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let overlays: BTreeMap<PathBuf, Vec<u8>> = snapshot
        .inputs
        .overlay
        .iter()
        .filter(|(path, _)| snapshot.inputs.owns(path))
        .map(|(path, doc)| (path.clone(), doc.text.bytes.to_vec()))
        .collect();

    for (path, watches) in candidates {
        let package_dir = snapshot.inputs.manifest_directory(&path);
        let live_dev = package_dir
            .as_deref()
            .is_some_and(crate::request::launch::dev::control::has_live_dev);
        let digest = overlay_digest(package_dir.as_deref(), &overlays);
        let workspace_ref = package_dir
            .as_deref()
            .or_else(|| path.parent())
            .unwrap_or_else(|| Path::new("."));
        let Ok(store_dir) = private_store(workspace_ref, snapshot.inputs.folders.as_ref()) else {
            continue;
        };
        if !live_dev && std_image.is_none() {
            if let Ok(prod) = PackageProduct::bundled_std(
                driver.compiler,
                store_dir.path(),
                &mut Meter::new(false),
            ) {
                *std_image = Some(prod.image);
            }
        }
        let target_hints = snapshot.hints.entry(path.clone()).or_default();
        for watch in watches {
            let label = if live_dev {
                let dir = package_dir.as_deref().unwrap();
                let req = EvalWireRequest {
                    source: watch.expr.clone(),
                    is_module: false,
                    in_package: Some(dir.to_string_lossy().into_owned()),
                    dev_dir: Some(dir.to_string_lossy().into_owned()),
                    step_limit: 5_000_000,
                    byte_limit: 16 << 20,
                    ..EvalWireRequest::default()
                };
                match crate::request::launch::dev::control::eval_on_dev(dir, &req) {
                    Ok(reply) => format_watch_label(&reply),
                    Err(_) => {
                        let reply = eval_in_editor(
                            driver,
                            std_image.as_ref(),
                            package_dir.as_deref(),
                            &overlays,
                            store_dir.path(),
                            &watch.expr,
                        );
                        format_watch_label(&reply)
                    }
                }
            } else {
                let key = (digest, watch.expr.clone());
                if let Some(cached) = cache.get(&key) {
                    cached.to_owned()
                } else {
                    let reply = eval_in_editor(
                        driver,
                        std_image.as_ref(),
                        package_dir.as_deref(),
                        &overlays,
                        store_dir.path(),
                        &watch.expr,
                    );
                    let formatted = format_watch_label(&reply);
                    cache.insert(key, formatted.clone());
                    formatted
                }
            };
            target_hints.push(Hint::watch(watch.end_offset, label));
        }
    }
}

/// Handle custom LSP request `hirsel/eval`.
pub(super) fn eval_request(
    compiler: hirsel_core_ids::CompilerIdentity,
    path: &Path,
    package_dir: Option<&Path>,
    overlays: &BTreeMap<PathBuf, Vec<u8>>,
    expr: &str,
) -> EvalWireReply {
    if let Some(dir) = package_dir
        && crate::request::launch::dev::control::has_live_dev(dir)
    {
        let req = EvalWireRequest {
            source: expr.to_owned(),
            is_module: false,
            in_package: Some(dir.to_string_lossy().into_owned()),
            dev_dir: Some(dir.to_string_lossy().into_owned()),
            ..EvalWireRequest::default()
        };
        if let Ok(reply) = crate::request::launch::dev::control::eval_on_dev(dir, &req) {
            return reply;
        }
    }
    let workspace_ref = package_dir
        .or_else(|| path.parent())
        .unwrap_or_else(|| Path::new("."));
    let Ok(store_dir) = private_store(workspace_ref, None) else {
        return EvalWireReply {
            exit_code: 1,
            value: None,
            json: None,
            diagnostics: vec![crate::eval::EvalDiagnostic {
                rule: "EVAL".into(),
                message: "no temporary directory outside workspace".into(),
                file: None,
                line: None,
                column: None,
            }],
            causes: Vec::new(),
            trace: Vec::new(),
            receipt: crate::eval::EvalReceipt {
                status: "diagnostics".into(),
                cap: None,
                steps: 0,
                peak_bytes: 0,
                rows_read: 0,
                bytes_read: 0,
                exchanges: 0,
                check_ms: 0.0,
                eval_ms: 0.0,
                warm: false,
                notes: Vec::new(),
            },
        };
    };
    let mut driver = Driver::new(compiler);
    let std_image = PackageProduct::bundled_std(compiler, store_dir.path(), &mut Meter::new(false))
        .ok()
        .map(|p| p.image);
    eval_in_editor(
        &mut driver,
        std_image.as_ref(),
        package_dir,
        overlays,
        store_dir.path(),
        expr,
    )
}

pub(super) fn private_store(
    workspace: &Path,
    folders: Option<&std::collections::BTreeSet<PathBuf>>,
) -> std::io::Result<tempfile::TempDir> {
    let cache = hirsel_config_schema::user_config::CacheRoot::get().ok();
    for candidate in [
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/dev/shm"),
    ] {
        let Ok(directory) = candidate.canonicalize() else {
            continue;
        };
        let overlaps = |root: &Path| {
            let canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            directory.starts_with(root)
                || directory.starts_with(&canon)
                || root.starts_with(&directory)
                || canon.starts_with(&directory)
        };
        if !overlaps(workspace)
            && !cache
                .as_ref()
                .is_some_and(|cache| cache.contains(&directory))
            && folders.is_none_or(|folders| !folders.iter().any(|folder| overlaps(folder)))
        {
            return tempfile::Builder::new()
                .prefix("hirsel-lsp-")
                .tempdir_in(directory);
        }
    }
    Err(std::io::Error::other(
        "no temporary directory outside the workspace and build cache",
    ))
}
