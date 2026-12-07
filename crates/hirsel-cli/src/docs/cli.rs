//! CLI execution and canonical D5 v2 `--json` / human rendering for
//! `hirsel docs search`, `hirsel docs show`, and `hirsel docs dump`.

use super::overlay::{DependencyOverlay, DocOrigin, OverlayWarning, load_overlay};
use super::store::{DocsError, VerifiedSidecar};
use super::{DocHeading, IndexRecord, extract_anchor_text, valid_dump_path};
use crate::operator_cli::finite::{
    ContractMode, Diagnostic, DiagnosticKind, Effect, Envelope, Failure, RefusalCode, RetryPolicy,
};
use hirsel_cli_args::{DocsOption, Request};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 100;

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub id: String,
    pub section: String,
    pub kind: &'static str,
    pub title: String,
    pub summary: String,
    pub source_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_anchor: Option<String>,
    pub origin: DocOrigin,
    pub score: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchOutput {
    pub query: String,
    pub release: String,
    pub commit: String,
    pub total_matches: usize,
    pub hits: Vec<SearchHit>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShowOutput {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub title: String,
    pub kind: &'static str,
    pub source_path: String,
    pub release: String,
    pub origin: DocOrigin,
    pub headings: Vec<DocHeading>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct DumpOutput {
    pub destination: String,
    pub release: String,
    pub commit: String,
    pub files_written: usize,
    pub bytes_written: u64,
    pub sections: Vec<String>,
}

/// Entry point wired from `Invocation::Docs`.
pub(crate) fn run(request: Request<DocsOption>) -> i32 {
    let command = request.command.name;
    let machine = request.options.contains(&DocsOption::Json);
    let mut env = Envelope::read(command);
    if command == "docs dump" {
        env.contract = ContractMode::Execute;
    }

    let mut limit = DEFAULT_SEARCH_LIMIT;
    let mut section_filter: Option<String> = None;
    let mut package_store: Option<PathBuf> = None;

    for opt in &request.options {
        match opt {
            DocsOption::Json => {}
            DocsOption::DocsLimit(raw) => match raw.parse::<usize>() {
                Ok(n) if (1..=MAX_SEARCH_LIMIT).contains(&n) => limit = n,
                _ => {
                    return fail_docs(
                        &mut env,
                        DocsError::Invalid(format!(
                            "--limit must be an integer between 1 and {MAX_SEARCH_LIMIT}, got `{raw}`"
                        )),
                        Some("limit"),
                        machine,
                    );
                }
            },
            DocsOption::DocsSection(sec) => section_filter = Some(sec.clone()),
            DocsOption::PackageStore(dir) => package_store = Some(PathBuf::from(dir)),
        }
    }

    let Some(positional) = request.positional.as_deref() else {
        let missing = match command {
            "docs search" => "docs search requires QUERY",
            "docs show" => "docs show requires ID",
            "docs dump" => "docs dump requires DIR",
            _ => "missing required operand",
        };
        return fail_docs(
            &mut env,
            DocsError::Invalid(missing.to_owned()),
            Some("arguments"),
            machine,
        );
    };

    let sidecar = match VerifiedSidecar::open_current() {
        Ok(sidecar) => sidecar,
        Err(err) => return fail_docs(&mut env, err, None, machine),
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    match command {
        "docs search" => {
            let overlay = load_overlay(&cwd, package_store.as_deref());
            match execute_search(
                &sidecar,
                &overlay,
                positional,
                section_filter.as_deref(),
                limit,
            ) {
                Ok(output) => render_search(&mut env, &output, &overlay.warnings, machine),
                Err(err) => fail_docs(&mut env, err, None, machine),
            }
        }
        "docs show" => {
            let overlay = load_overlay(&cwd, package_store.as_deref());
            match execute_show(&sidecar, &overlay, positional) {
                Ok(output) => render_show(&mut env, &output, &overlay.warnings, machine),
                Err(err) => fail_docs(&mut env, err, None, machine),
            }
        }
        "docs dump" => match execute_dump(&sidecar, Path::new(positional)) {
            Ok(output) => render_dump(&mut env, &output, machine),
            Err(err) => fail_docs(&mut env, err, None, machine),
        },
        other => fail_docs(
            &mut env,
            DocsError::Invalid(format!("unsupported docs command `{other}`")),
            None,
            machine,
        ),
    }
}

pub(crate) fn execute_search(
    sidecar: &VerifiedSidecar,
    overlay: &DependencyOverlay,
    query: &str,
    section_filter: Option<&str>,
    limit: usize,
) -> Result<SearchOutput, DocsError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(DocsError::Invalid("search query must not be empty".into()));
    }
    let index = sidecar.load_index()?;
    let builtin_origin = DocOrigin::builtin(&index.release);
    let q_lower = trimmed.to_ascii_lowercase();
    let terms: Vec<&str> = q_lower
        .split(|c: char| c.is_whitespace())
        .filter(|t| !t.is_empty())
        .collect();

    let mut scored: Vec<SearchHit> = Vec::new();

    for rec in &index.records {
        if section_filter.is_some_and(|sec| rec.section != sec) {
            continue;
        }
        if let Some((score, matched_anchor)) = score_record(rec, &q_lower, &terms) {
            scored.push(SearchHit {
                id: rec.id.clone(),
                section: rec.section.clone(),
                kind: rec.kind.as_str(),
                title: rec.title.clone(),
                summary: rec.summary.clone(),
                source_path: rec.source_path.clone(),
                package: rec.package.clone(),
                signature: rec.signature.clone(),
                matched_anchor,
                origin: builtin_origin.clone(),
                score,
            });
        }
    }

    for item in &overlay.items {
        if section_filter.is_some_and(|sec| item.record.section != sec) {
            continue;
        }
        if let Some((score, matched_anchor)) = score_record(&item.record, &q_lower, &terms) {
            scored.push(SearchHit {
                id: item.record.id.clone(),
                section: item.record.section.clone(),
                kind: item.record.kind.as_str(),
                title: item.record.title.clone(),
                summary: item.record.summary.clone(),
                source_path: item.record.source_path.clone(),
                package: item.record.package.clone(),
                signature: item.record.signature.clone(),
                matched_anchor,
                origin: item.origin.clone(),
                score,
            });
        }
    }

    scored.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
    let total_matches = scored.len();
    scored.truncate(limit);

    Ok(SearchOutput {
        query: trimmed.to_owned(),
        release: index.release,
        commit: index.commit,
        total_matches,
        hits: scored,
    })
}

fn score_record(rec: &IndexRecord, q_lower: &str, terms: &[&str]) -> Option<(u32, Option<String>)> {
    let id_lower = rec.id.to_ascii_lowercase();
    let title_lower = rec.title.to_ascii_lowercase();
    let summary_lower = rec.summary.to_ascii_lowercase();
    let sig_lower = rec
        .signature
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let leaf = id_lower.rsplit('/').next().unwrap_or(&id_lower);

    // Every query term must appear in at least one searchable field.
    for term in terms {
        let in_main = id_lower.contains(term)
            || title_lower.contains(term)
            || summary_lower.contains(term)
            || sig_lower.contains(term)
            || rec.keywords.iter().any(|kw| kw.contains(term));
        let in_heading = rec.headings.iter().any(|h| {
            h.anchor.to_ascii_lowercase().contains(term)
                || h.title.to_ascii_lowercase().contains(term)
        });
        if !in_main && !in_heading {
            return None;
        }
    }

    let mut score = 0u32;
    if id_lower == q_lower || leaf == q_lower || title_lower == q_lower {
        score += 1000;
    } else if id_lower.ends_with(&format!("/{q_lower}")) || leaf.starts_with(q_lower) {
        score += 650;
    } else if id_lower.contains(q_lower) {
        score += 400;
    }

    if title_lower.contains(q_lower) {
        score += 320;
    }
    if sig_lower.contains(q_lower) {
        score += 220;
    }
    if summary_lower.contains(q_lower) {
        score += 120;
    }

    let mut matched_anchor = None;
    for h in &rec.headings {
        let ha = h.anchor.to_ascii_lowercase();
        let ht = h.title.to_ascii_lowercase();
        if ha == q_lower || ht == q_lower {
            score += 350;
            matched_anchor = Some(h.anchor.clone());
            break;
        }
        if matched_anchor.is_none() && terms.iter().any(|t| ha.contains(t) || ht.contains(t)) {
            score += 140;
            matched_anchor = Some(h.anchor.clone());
        }
    }

    for term in terms {
        if id_lower.contains(term) {
            score += 45;
        }
        if title_lower.contains(term) {
            score += 35;
        }
        if sig_lower.contains(term) {
            score += 25;
        }
        if summary_lower.contains(term) {
            score += 15;
        }
        if rec.keywords.iter().any(|kw| kw == term) {
            score += 20;
        }
    }

    // Prefer built-in authoritative docs slightly on ties over third-party overlay entries.
    if rec.section != "dep" {
        score += 5;
    }

    Some((score.max(1), matched_anchor))
}

pub(crate) fn execute_show(
    sidecar: &VerifiedSidecar,
    overlay: &DependencyOverlay,
    selector: &str,
) -> Result<ShowOutput, DocsError> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return Err(DocsError::Invalid("document ID must not be empty".into()));
    }
    let (id, anchor) = match trimmed.split_once('#') {
        Some((id, anchor)) if !anchor.is_empty() => (id, Some(anchor)),
        Some((id, _)) => (id, None),
        None => (trimmed, None),
    };

    // Check overlaid direct dependencies first for `dep/...` selectors.
    if id.starts_with("dep/") {
        let item = overlay
            .items
            .iter()
            .find(|item| item.document.id == id)
            .ok_or_else(|| {
                DocsError::NotFound(format!("unknown locked dependency document `{id}`"))
            })?;
        let (title, text) = slice_optional_anchor(&item.document, anchor)?;
        return Ok(ShowOutput {
            id: item.document.id.clone(),
            anchor: anchor.map(str::to_owned),
            title,
            kind: item.document.kind.as_str(),
            source_path: item.document.source_path.clone(),
            release: sidecar.manifest.tag.canonical().to_owned(),
            origin: item.origin.clone(),
            headings: item.document.headings.clone(),
            text,
        });
    }

    let index = sidecar.load_index()?;
    let record = index
        .records
        .iter()
        .find(|r| r.id == id)
        .ok_or_else(|| DocsError::NotFound(format!("unknown documentation ID `{id}`")))?;

    let section = sidecar.load_section(&record.section)?;
    let doc = section
        .documents
        .iter()
        .find(|d| d.id == id)
        .ok_or_else(|| {
            DocsError::Integrity(format!(
                "document `{id}` present in index.zst but missing from section `{}`",
                record.section
            ))
        })?;

    let (title, text) = slice_optional_anchor(doc, anchor)?;
    Ok(ShowOutput {
        id: doc.id.clone(),
        anchor: anchor.map(str::to_owned),
        title,
        kind: doc.kind.as_str(),
        source_path: doc.source_path.clone(),
        release: index.release.clone(),
        origin: DocOrigin::builtin(&index.release),
        headings: doc.headings.clone(),
        text,
    })
}

fn slice_optional_anchor(
    doc: &super::DocDocument,
    anchor: Option<&str>,
) -> Result<(String, String), DocsError> {
    match anchor {
        None => Ok((doc.title.clone(), doc.text.clone())),
        Some(anchor) => {
            let (heading, slice) = extract_anchor_text(&doc.text, &doc.headings, anchor)
                .ok_or_else(|| {
                    DocsError::NotFound(format!("unknown anchor `#{anchor}` in `{}`", doc.id))
                })?;
            Ok((heading.title.clone(), slice))
        }
    }
}

pub(crate) fn execute_dump(
    sidecar: &VerifiedSidecar,
    destination: &Path,
) -> Result<DumpOutput, DocsError> {
    if destination.as_os_str().is_empty() {
        return Err(DocsError::Invalid(
            "dump destination must not be empty".into(),
        ));
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err(DocsError::Invalid(format!(
            "refusing to overwrite existing destination `{}`: pass a fresh directory path",
            destination.display()
        )));
    }
    let parent = match destination.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(DocsError::Invalid(format!(
            "destination parent directory does not exist: {}",
            parent.display()
        )));
    }

    let staging = tempfile::Builder::new()
        .prefix(".hirsel-docs-dump-")
        .tempdir_in(parent)
        .map_err(|e| DocsError::Io(format!("create staging directory: {e}")))?;

    let mut written_paths: BTreeSet<String> = BTreeSet::new();
    let mut files_written = 0usize;
    let mut bytes_written = 0u64;
    let mut sections_dumped = Vec::new();

    for section_meta in &sidecar.manifest.sections {
        let section = sidecar.load_section(&section_meta.id)?;
        sections_dumped.push(section.section.clone());
        for doc in &section.documents {
            if !valid_dump_path(&doc.dump_path) {
                return Err(DocsError::Integrity(format!(
                    "refusing unsafe dump path `{}` for `{}`",
                    doc.dump_path, doc.id
                )));
            }
            if !written_paths.insert(doc.dump_path.clone()) {
                return Err(DocsError::Integrity(format!(
                    "duplicate dump path `{}` in verified sidecar",
                    doc.dump_path
                )));
            }
            let target = staging.path().join(&doc.dump_path);
            if let Some(dir) = target.parent() {
                fs::create_dir_all(dir)
                    .map_err(|e| DocsError::Io(format!("create {}: {e}", dir.display())))?;
            }
            let mut file = File::create(&target)
                .map_err(|e| DocsError::Io(format!("create {}: {e}", target.display())))?;
            file.write_all(doc.text.as_bytes())
                .map_err(|e| DocsError::Io(format!("write {}: {e}", target.display())))?;
            bytes_written += doc.text.len() as u64;
            files_written += 1;
        }
    }

    let summary_json = serde_json::to_vec_pretty(&json!({
        "schema": 1,
        "release": sidecar.manifest.tag.canonical(),
        "commit": sidecar.manifest.commit,
        "manifest_sha256": sidecar.manifest_digest.to_string(),
        "sections": sections_dumped,
        "files_written": files_written,
    }))
    .map_err(|e| DocsError::Io(format!("encode dump summary: {e}")))?;
    let mut manifest_file = File::create(staging.path().join("MANIFEST.json"))
        .map_err(|e| DocsError::Io(format!("create MANIFEST.json: {e}")))?;
    manifest_file
        .write_all(&summary_json)
        .map_err(|e| DocsError::Io(format!("write MANIFEST.json: {e}")))?;
    bytes_written += summary_json.len() as u64;
    files_written += 1;

    let staged_path = staging.keep();
    if let Err(err) = fs::rename(&staged_path, destination) {
        let _ = fs::remove_dir_all(&staged_path);
        return Err(DocsError::Io(format!(
            "publish staged docs dump to {}: {err}",
            destination.display()
        )));
    }

    Ok(DumpOutput {
        destination: destination.display().to_string(),
        release: sidecar.manifest.tag.canonical().to_owned(),
        commit: sidecar.manifest.commit.clone(),
        files_written,
        bytes_written,
        sections: sections_dumped,
    })
}

pub(crate) fn build_search_envelope(
    output: &SearchOutput,
    warnings: &[OverlayWarning],
) -> hirsel_envelope::Envelope<Value> {
    let mut env = Envelope::read("docs search");
    attach_overlay_warnings(&mut env, warnings);
    env.set_result(json!(output));
    env.inner.normalize();
    env.inner
}

pub(crate) fn build_show_envelope(
    output: &ShowOutput,
    warnings: &[OverlayWarning],
) -> hirsel_envelope::Envelope<Value> {
    let mut env = Envelope::read("docs show");
    attach_overlay_warnings(&mut env, warnings);
    env.set_result(json!(output));
    env.inner.normalize();
    env.inner
}

pub(crate) fn build_dump_envelope(output: &DumpOutput) -> hirsel_envelope::Envelope<Value> {
    let mut env = Envelope::read("docs dump");
    env.contract = ContractMode::Execute;
    env.set_outcome("Dumped", Effect::Committed);
    env.set_result(json!(output));
    env.inner.normalize();
    env.inner
}

pub(crate) fn build_error_envelope(
    command: &'static str,
    err: &DocsError,
    field: Option<&str>,
) -> hirsel_envelope::Envelope<Value> {
    let mut env = Envelope::read(command);
    if command == "docs dump" {
        env.contract = ContractMode::Execute;
    }
    env.fail(Failure::new(
        err.refusal_code(),
        err.exit_class(),
        err,
        RetryPolicy::None,
        field.map(str::to_owned),
    ));
    env.inner.normalize();
    env.inner
}

fn attach_overlay_warnings(env: &mut Envelope, warnings: &[OverlayWarning]) {
    for warn in warnings {
        let mut diag = Diagnostic::warning(
            DiagnosticKind::Runtime,
            RefusalCode::MissingFile,
            warn.message.clone(),
        );
        diag.field = warn.field.clone();
        env.inner.diagnostics.push(diag);
    }
}

fn render_search(
    env: &mut Envelope,
    output: &SearchOutput,
    warnings: &[OverlayWarning],
    machine: bool,
) -> i32 {
    attach_overlay_warnings(env, warnings);
    if machine {
        env.set_result(json!(output));
        return env.render(true);
    }
    for warn in warnings {
        eprintln!("warning: {}", warn.message);
    }
    if output.hits.is_empty() {
        println!("no matches for `{}`", output.query);
        return 0;
    }
    for hit in &output.hits {
        let id_display = match &hit.matched_anchor {
            Some(anchor) => format!("{}#{anchor}", hit.id),
            None => hit.id.clone(),
        };
        println!(
            "{id_display}\t{}\t{}\t{} — {}",
            hit.kind,
            hit.origin.human_label(),
            hit.title,
            hit.summary
        );
    }
    0
}

fn render_show(
    env: &mut Envelope,
    output: &ShowOutput,
    warnings: &[OverlayWarning],
    machine: bool,
) -> i32 {
    attach_overlay_warnings(env, warnings);
    if machine {
        env.set_result(json!(output));
        return env.render(true);
    }
    for warn in warnings {
        eprintln!("warning: {}", warn.message);
    }
    if let Some(banner) = output.origin.banner() {
        println!("{banner}\n");
    }
    print!("{}", output.text);
    if !output.text.ends_with('\n') {
        println!();
    }
    0
}

fn render_dump(env: &mut Envelope, output: &DumpOutput, machine: bool) -> i32 {
    env.set_outcome("Dumped", Effect::Committed);
    if machine {
        env.set_result(json!(output));
        return env.render(true);
    }
    println!(
        "dumped {} files ({} bytes) for {} to {}",
        output.files_written, output.bytes_written, output.release, output.destination
    );
    0
}

fn fail_docs(env: &mut Envelope, err: DocsError, field: Option<&str>, machine: bool) -> i32 {
    env.fail(Failure::new(
        err.refusal_code(),
        err.exit_class(),
        &err,
        RetryPolicy::None,
        field.map(str::to_owned),
    ));
    if machine {
        return env.render(true);
    }
    let exit = env.inner.exit;
    hirsel_cli_args::exits::admit(&env.inner.command, exit);
    eprintln!("hirsel: {}: {err}", err.refusal_code());
    exit
}
