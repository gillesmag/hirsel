//! CAP-4 manifest grant checking during `hirsel check` for `@test` entries
//! under `tests:` and `main` under explicit `program.grants: Some(...)`.
use crate::{
    Applicability, CheckProduct, ContentHash, Edit, Fix, SecondaryRole, SecondarySpan, encode,
};
use hirsel_core_front::Program;
use hirsel_core_ids::{
    DefPath,
    launch::{GRANT_NAMES, GrantKind},
};
use hirsel_core_resolve::{Refusal, RefusalDetail};
use hirsel_core_syntax::{Span, Symbols};
use hirsel_pkg::package_dir::{Grants, MANIFEST, TestRuns};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct ManifestGrants {
    pub(crate) tests: Option<TestRuns>,
    pub(crate) program: Option<Grants>,
    pub(crate) manifest_file: Option<(PathBuf, bytes::Bytes)>,
}

pub(crate) fn load(manifest_dir: Option<&Path>) -> ManifestGrants {
    let Some(dir) = manifest_dir else {
        return ManifestGrants::default();
    };
    let path = dir.join(MANIFEST);
    let Ok(raw) = std::fs::read(&path) else {
        return ManifestGrants::default();
    };
    let bytes = bytes::Bytes::from(raw);
    let Ok(manifest) = hirsel_pkg::package_manifest::Manifest::parse(&bytes, &path) else {
        return ManifestGrants::default();
    };
    let Some(pkg) = manifest.package else {
        return ManifestGrants::default();
    };
    let tests = pkg
        .tests
        .as_ref()
        .and_then(|tests| TestRuns::from_config(tests, &path).ok());
    let program = pkg
        .program
        .as_ref()
        .and_then(|program| program.grants.as_ref())
        .and_then(|grants| hirsel_pkg::package_dir::grants::decode(grants.iter().cloned()).ok());
    ManifestGrants {
        tests,
        program,
        manifest_file: Some((path, bytes)),
    }
}

pub(crate) fn prepare(
    manifest_dir: Option<&Path>,
    fixtures: &BTreeMap<String, String>,
    auto_env: bool,
) -> io::Result<(ManifestGrants, ContentHash)> {
    let grants = load(manifest_dir);
    let manifest_bytes = grants.manifest_file.as_ref().map(|(_, b)| b.as_ref());
    let key = ContentHash::of_parts(
        "hirsel.manifest-grants.v1",
        [&encode(&(manifest_bytes, fixtures, auto_env))?[..]],
    );
    Ok((grants, key))
}

impl crate::Driver {
    pub(crate) fn prepare_manifest_grants(
        &self,
        manifest_dir: Option<&Path>,
    ) -> io::Result<(ManifestGrants, ContentHash)> {
        prepare(
            manifest_dir,
            &self.test_runtime_fixtures,
            self.test_runtime_env,
        )
    }

    pub(crate) fn check_manifest_grants(
        &self,
        product: &mut CheckProduct,
        p: &Program<'_>,
        grants: &ManifestGrants,
    ) {
        product.manifest_file = grants.manifest_file.clone();
        check(
            product,
            p,
            grants,
            &self.test_runtime_fixtures,
            self.test_runtime_env,
        );
    }
}

pub(crate) fn check(
    product: &mut CheckProduct,
    p: &Program<'_>,
    grants: &ManifestGrants,
    fixtures: &BTreeMap<String, String>,
    auto_env: bool,
) {
    let mut refusals = Vec::new();
    if let Some(runs) = grants.tests.as_ref().filter(|runs| runs.from_manifest()) {
        for (test_path, binding) in &product.test_entries {
            let Ok(decl) = binding else {
                continue;
            };
            let (_, test_grants) = runs.for_test(test_path);
            let key = if runs.has_named(test_path) {
                format!("tests.runs[{test_path}].grants")
            } else {
                "tests.grants".to_owned()
            };
            check_entry(
                product,
                p,
                test_path,
                decl,
                test_grants,
                Some(fixtures),
                auto_env,
                &key,
                &mut refusals,
            );
        }
    }
    if let Some(program_grants) = &grants.program
        && let Some((entry_path, Ok(decl))) = &product.native_entry
    {
        check_entry(
            product,
            p,
            entry_path,
            decl,
            program_grants,
            None,
            false,
            "program.grants",
            &mut refusals,
        );
    }
    product.diagnostics.extend(refusals);
}

#[allow(clippy::too_many_arguments)]
fn check_entry(
    product: &CheckProduct,
    p: &Program<'_>,
    entry_path: &DefPath,
    decl: &crate::native::EntryDecl,
    grants: &Grants,
    fixtures: Option<&BTreeMap<String, String>>,
    auto_env: bool,
    manifest_key: &str,
    out: &mut Vec<Refusal>,
) {
    let Some(fd) = p.function(entry_path) else {
        return;
    };
    let mut dir_idx = 0usize;
    let mut loader_idx = 0usize;
    for (i, param) in decl.parameters.iter().enumerate() {
        let Some(kind) = hirsel_pkg::grant::kind_of_type(&param.ty).and_then(GrantKind::from_tag)
        else {
            continue;
        };
        let satisfied = match kind {
            // Host-supplied or always-present grants, plus host-CLI-approved Exec.
            GrantKind::Args
            | GrantKind::Places
            | GrantKind::Seed
            | GrantKind::TelemetrySource
            | GrantKind::Exec => true,
            GrantKind::Foreign => match param.foreign_interface() {
                Some(interface) if product.contains_foreign_module(interface) => {
                    grants.foreign.contains(interface)
                }
                // External Foreign requires explicit host CLI approval.
                _ => true,
            },
            GrantKind::Dir => {
                if fixtures.is_some_and(|map| map.contains_key(&param.name)) {
                    true
                } else {
                    let ok = dir_idx < grants.directories.len();
                    dir_idx += 1;
                    ok
                }
            }
            GrantKind::Hub => grants.hub_entries.contains_key(&param.name),
            GrantKind::ChildCall => grants.child_calls.contains_key(&param.name),
            GrantKind::Secret => grants.secrets.iter().any(|g| g.parameter() == param.name),
            GrantKind::Cred => grants.creds.iter().any(|g| g.parameter() == param.name),
            GrantKind::Loader => {
                let ok = loader_idx < grants.loader_pools.len();
                loader_idx += 1;
                ok
            }
            GrantKind::Cores => grants.cores.is_some(),
            GrantKind::Env => auto_env || (grants.mask() & GrantKind::Env.bit()) != 0,
            GrantKind::Net
            | GrantKind::Clock
            | GrantKind::Random
            | GrantKind::Stdout
            | GrantKind::Stderr
            | GrantKind::Stdin
            | GrantKind::Process
            | GrantKind::Tasks
            | GrantKind::Handover
            | GrantKind::Compiler
            | GrantKind::Telemetry => (grants.mask() & kind.bit()) != 0,
        };
        if satisfied {
            continue;
        }
        let capability = GRANT_NAMES[kind as usize];
        let site = fd.params.get(i).map_or(fd.site, |p| p.site);
        let remedy = match (kind, fixtures.is_some()) {
            (GrantKind::ChildCall, _) => format!(
                "add a ChildCall grant naming parameter `{}`, its manager class and its registered entry to `{manifest_key}`",
                param.name
            ),
            (GrantKind::Hub, _) => format!(
                "add a Hub grant naming parameter `{}` and its registered entry to `{manifest_key}`",
                param.name
            ),
            (GrantKind::Dir, true) => format!(
                "pass `--fixture {}=<dir>` to `hirsel test`, or add a directory grant to `{manifest_key}` in `{MANIFEST}`",
                param.name
            ),
            (GrantKind::Dir, false) => {
                format!("add `Dir(\"<dir>\")` to `{manifest_key}` in `{MANIFEST}`")
            }
            (GrantKind::Cores, _) => {
                format!("add `Cores=<N>` to `{manifest_key}` in `{MANIFEST}`")
            }
            _ => format!("add `{capability}` to `{manifest_key}` in `{MANIFEST}`"),
        };
        let message = format!(
            "grant `{capability}` for parameter `{}` is not in the run's configuration; {remedy}",
            param.name
        );
        out.push(Refusal {
            rule: "CAP-4".to_owned(),
            primary: site,
            causal: Vec::new(),
            declared: None,
            required: Some(capability.to_owned()),
            message,
            unresolved: None,
            detail: Some(Box::new(RefusalDetail::MissingGrant {
                capability: capability.to_owned(),
                param_name: param.name.clone(),
                manifest_key: manifest_key.to_owned(),
            })),
            callee: None,
            comparison: None,
        });
    }
}

pub(crate) fn manifest_secondary(product: &CheckProduct, r: &Refusal) -> Option<SecondarySpan> {
    let RefusalDetail::MissingGrant { manifest_key, .. } = r.detail.as_deref()? else {
        return None;
    };
    let (_, bytes) = product.manifest_file.as_ref()?;
    let (span, _, _) = find_grants_list(bytes, manifest_key)?;
    Some(SecondarySpan {
        site: crate::diagnostics::new_source_site(MANIFEST.to_owned(), span, Some(bytes)),
        role: SecondaryRole::DeclaredHere,
        label: Some(manifest_key.clone()),
    })
}

pub(crate) fn manifest_fixes(product: &CheckProduct, r: &Refusal) -> Vec<Fix> {
    let Some(RefusalDetail::MissingGrant {
        capability,
        manifest_key,
        ..
    }) = r.detail.as_deref()
    else {
        return Vec::new();
    };
    if !matches!(
        capability.as_str(),
        "Clock"
            | "Random"
            | "Stdout"
            | "Stderr"
            | "Stdin"
            | "Process"
            | "Tasks"
            | "Handover"
            | "Compiler"
            | "Telemetry"
    ) {
        return Vec::new();
    }
    let Some((_, bytes)) = product.manifest_file.as_ref() else {
        return Vec::new();
    };
    grant_insertion(bytes, manifest_key, capability)
        .map(|edit| Fix {
            verified: None,
            applicability: Applicability::Safe,
            signature: None,
            edits: vec![Edit {
                module: MANIFEST.to_owned(),
                ..edit
            }],
        })
        .into_iter()
        .collect()
}

/// The edit that appends `literal` to the grant list at `manifest_key` (`program.grants`,
/// `tests.grants`) of a `hirsel.hcfg`, or `None` when that list is not written as an
/// editable list. Its `module` is empty for the caller to name.
pub fn grant_insertion(bytes: &[u8], manifest_key: &str, literal: &str) -> Option<Edit> {
    let (span, has_items, editable) = find_grants_list(bytes, manifest_key)?;
    if !editable || span.end <= span.start + 1 {
        return None;
    }
    let insert_at = span.end - 1;
    let text = if has_items {
        format!(", {literal}")
    } else {
        literal.to_owned()
    };
    Some(Edit {
        module: String::new(),
        span: hirsel_envelope::Span {
            start: insert_at,
            end: insert_at,
        },
        line: None,
        column: None,
        end_line: None,
        end_column: None,
        old: String::new(),
        text,
    })
}

/// Locate the `[...]` list span for `tests.grants`, `program.grants`, or
/// `tests.runs[<test>].grants` inside `hirsel.hcfg`.
/// Returns `(list_span, has_items, editable)`.
fn find_grants_list(bytes: &[u8], manifest_key: &str) -> Option<(Span, bool, bool)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut symbols = Symbols::default();
    let lexed = hirsel_core_syntax::lex(text, &mut symbols);
    let toks: Vec<(&str, Span)> = lexed
        .tokens
        .iter()
        .filter(|t| !t.kind.is_trivia() && t.span.end > t.span.start)
        .map(|t| (&text[t.span.start as usize..t.span.end as usize], t.span))
        .collect();
    let top_parens = find_top_call_parens(&toks)?;
    if manifest_key == "tests.grants" {
        let tests_val = find_field_value(&toks, top_parens, "tests")?;
        let inner = find_inner_parens(&toks, tests_val, "Tests")?;
        let grants_val = find_field_value(&toks, inner, "grants")?;
        let (span, has_items) = bracket_span(&toks, grants_val)?;
        return Some((span, has_items, true));
    }
    if manifest_key == "program.grants" {
        let prog_val = find_field_value(&toks, top_parens, "program")?;
        let inner = find_inner_parens(&toks, prog_val, "Program")?;
        let grants_val = find_field_value(&toks, inner, "grants")?;
        let some_parens = find_inner_parens(&toks, grants_val, "Some")?;
        let (span, has_items) = bracket_span(&toks, some_parens)?;
        return Some((span, has_items, true));
    }
    if let Some(rest) = manifest_key.strip_prefix("tests.runs[")
        && let Some(test_name) = rest.strip_suffix("].grants")
    {
        let tests_val = find_field_value(&toks, top_parens, "tests")?;
        let inner = find_inner_parens(&toks, tests_val, "Tests")?;
        let runs_val = find_field_value(&toks, inner, "runs")?;
        if let Some(run_parens) = find_named_run_parens(&toks, runs_val, test_name)
            && let Some(gc_val) = find_field_value(&toks, run_parens, "grant_change")
        {
            for variant in ["ReplaceAll", "ReplaceNonDir", "Add"] {
                if let Some(var_parens) = find_inner_parens(&toks, gc_val, variant)
                    && let Some((span, has_items)) = bracket_span(&toks, var_parens)
                {
                    return Some((span, has_items, true));
                }
            }
            return Some((toks[gc_val.0].1, false, false));
        }
        let grants_val = find_field_value(&toks, inner, "grants")?;
        let (span, has_items) = bracket_span(&toks, grants_val)?;
        return Some((span, has_items, false));
    }
    None
}

fn match_close(toks: &[(&str, Span)], open: usize, open_ch: &str, close_ch: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, (t, _)) in toks.iter().enumerate().skip(open) {
        if *t == open_ch {
            depth += 1;
        } else if *t == close_ch {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

fn find_top_call_parens(toks: &[(&str, Span)]) -> Option<(usize, usize)> {
    let open = toks.iter().position(|(t, _)| *t == "(")?;
    let close = match_close(toks, open, "(", ")")?;
    Some((open + 1, close))
}

fn find_field_value(
    toks: &[(&str, Span)],
    range: (usize, usize),
    field: &str,
) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut i = range.0;
    while i < range.1 {
        let t = toks[i].0;
        if matches!(t, "(" | "[" | "{") {
            depth += 1;
        } else if matches!(t, ")" | "]" | "}") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && t == field && i + 1 < range.1 && toks[i + 1].0 == ":" {
            let start = i + 2;
            let mut end = start;
            let mut d = 0usize;
            while end < range.1 {
                let u = toks[end].0;
                if matches!(u, "(" | "[" | "{") {
                    d += 1;
                } else if matches!(u, ")" | "]" | "}") {
                    d = d.saturating_sub(1);
                } else if d == 0 && u == "," {
                    break;
                }
                end += 1;
            }
            return Some((start, end));
        }
        i += 1;
    }
    None
}

fn find_inner_parens(
    toks: &[(&str, Span)],
    range: (usize, usize),
    ctor: &str,
) -> Option<(usize, usize)> {
    for i in range.0..range.1 {
        if toks[i].0 == ctor && i + 1 < range.1 && toks[i + 1].0 == "(" {
            let close = match_close(toks, i + 1, "(", ")")?;
            return Some((i + 2, close));
        }
    }
    None
}

fn find_named_run_parens(
    toks: &[(&str, Span)],
    runs_val: (usize, usize),
    test_name: &str,
) -> Option<(usize, usize)> {
    let quoted = format!("\"{test_name}\"");
    for i in runs_val.0..runs_val.1 {
        if toks[i].0 == quoted {
            for j in (i + 1)..runs_val.1 {
                if toks[j].0 == "(" {
                    let close = match_close(toks, j, "(", ")")?;
                    return Some((j + 1, close));
                }
            }
        }
    }
    None
}

fn bracket_span(toks: &[(&str, Span)], range: (usize, usize)) -> Option<(Span, bool)> {
    let open = (range.0..range.1).find(|&i| toks[i].0 == "[")?;
    let close = match_close(toks, open, "[", "]")?;
    let has_items = close > open + 1;
    Some((
        Span {
            start: toks[open].1.start,
            end: toks[close].1.end,
        },
        has_items,
    ))
}
