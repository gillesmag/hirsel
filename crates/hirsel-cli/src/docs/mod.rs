use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) mod cli;
pub(crate) mod library;
pub(crate) mod overlay;
pub(crate) mod produce;
pub(crate) mod store;

#[cfg(test)]
mod tests;

pub const DOCS_CORPUS_SCHEMA: u8 = 1;
pub const ZSTD_LEVEL: i32 = 9;

/// Allowlisted top-level guides and specifications packed into `sections/guides.zst`.
/// Tuple: `(stable_id, title, repo_relative_path, dump_relative_path)`.
pub const ALLOWLISTED_GUIDES: &[(&str, &str, &str, &str)] = &[
    (
        "guide/primer",
        "Hirsel Primer",
        "docs/PRIMER.md",
        "guides/primer.md",
    ),
    (
        "guide/first-day",
        "First Day with Hirsel",
        "docs/FIRST-DAY.md",
        "guides/first-day.md",
    ),
    (
        "guide/cookbook",
        "Hirsel Cookbook",
        "docs/COOKBOOK.md",
        "guides/cookbook.md",
    ),
    ("guide/why", "Why Hirsel", "docs/WHY.md", "guides/why.md"),
    (
        "guide/with-agents",
        "Build With Your Coding Agent",
        "docs/WITH-AGENTS.md",
        "guides/with-agents.md",
    ),
    (
        "guide/places",
        "Hirsel Places",
        "docs/PLACES.md",
        "guides/places.md",
    ),
    (
        "guide/place-store",
        "Place Store",
        "docs/place-store.md",
        "guides/place-store.md",
    ),
    (
        "guide/fleet-and-scaling",
        "Fleet and scaling",
        "docs/fleet-and-scaling.md",
        "guides/fleet-and-scaling.md",
    ),
    (
        "guide/testing-and-simulation",
        "Testing and simulation",
        "docs/testing-and-simulation.md",
        "guides/testing-and-simulation.md",
    ),
    (
        "guide/packages",
        "Packages and registry",
        "docs/packages.md",
        "guides/packages.md",
    ),
    (
        "guide/foreign",
        "Foreign code and ecosystem layers",
        "docs/foreign.md",
        "guides/foreign.md",
    ),
    (
        "guide/status",
        "Pre-1.0 status",
        "docs/STATUS.md",
        "guides/status.md",
    ),
    (
        "guide/deploy",
        "Deploying Hirsel",
        "docs/DEPLOY.md",
        "guides/deploy.md",
    ),
    ("guide/faq", "Hirsel FAQ", "docs/FAQ.md", "guides/faq.md"),
    (
        "guide/building",
        "Building and Running",
        "docs/building.md",
        "guides/building.md",
    ),
    (
        "guide/examples",
        "Examples",
        "docs/examples.md",
        "guides/examples.md",
    ),
    (
        "guide/coverage",
        "Coverage",
        "docs/coverage.md",
        "guides/coverage.md",
    ),
    (
        "guide/debug-bundle",
        "Debug Bundles",
        "docs/debug-bundle.md",
        "guides/debug-bundle.md",
    ),
    (
        "guide/recording",
        "Recordings and Replay",
        "docs/recording.md",
        "guides/recording.md",
    ),
    (
        "guide/launch-settings",
        "Launch Settings",
        "docs/launch-settings.md",
        "guides/launch-settings.md",
    ),
    (
        "guide/operator-settings",
        "Operator Settings",
        "docs/operator-settings.md",
        "guides/operator-settings.md",
    ),
    (
        "guide/index",
        "Documentation Index",
        "docs/index.md",
        "guides/index.md",
    ),
    (
        "guide/readme",
        "Hirsel README",
        "README.md",
        "guides/readme.md",
    ),
    (
        "guide/std-api",
        "Standard Library API",
        "core/std/API.md",
        "guides/std-api.md",
    ),
    (
        "guide/capabilities",
        "Core and standard library capabilities",
        "core/std/CAPABILITIES.md",
        "guides/capabilities.md",
    ),
    (
        "guide/store-spec",
        "Store Specification",
        "core/programs/store/STORE-SPEC.md",
        "guides/store-spec.md",
    ),
    (
        "guide/runner-spec",
        "Runner Specification",
        "core/programs/runner/RUNNER-SPEC.md",
        "guides/runner-spec.md",
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DocKind {
    Guide,
    Spec,
    Rule,
    Config,
    Module,
    Symbol,
}

impl DocKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Guide => "guide",
            Self::Spec => "spec",
            Self::Rule => "rule",
            Self::Config => "config",
            Self::Module => "module",
            Self::Symbol => "symbol",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocHeading {
    pub anchor: String,
    pub title: String,
    pub level: u8,
    /// 1-based inclusive starting line in the document text.
    pub start_line: usize,
    /// 1-based inclusive ending line of the section headed by this heading.
    pub end_line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct IndexRecord {
    pub id: String,
    pub section: String,
    pub kind: DocKind,
    pub title: String,
    pub summary: String,
    pub source_path: String,
    pub dump_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headings: Vec<DocHeading>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocsIndex {
    pub schema: u8,
    pub release: String,
    pub commit: String,
    pub records: Vec<IndexRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) libraries: BTreeMap<String, library::PackageFacts>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocDocument {
    pub id: String,
    pub title: String,
    pub kind: DocKind,
    pub source_path: String,
    pub dump_path: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headings: Vec<DocHeading>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DocsSectionData {
    pub schema: u8,
    pub section: String,
    pub documents: Vec<DocDocument>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) interfaces: BTreeMap<String, serde_json::Value>,
}

pub(crate) fn heading_slug(text: &str) -> String {
    let mut slug = String::new();
    let mut pending_dash = false;
    for ch in text.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else if matches!(ch, ' ' | '-' | '_' | '/' | '.') {
            pending_dash = true;
        }
    }
    slug
}

pub(crate) fn parse_headings(markdown: &str) -> Vec<DocHeading> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut raw: Vec<(u8, String, usize)> = Vec::new();
    let mut fence: Option<char> = None;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if let Some(ch) = fence {
            if trimmed.starts_with(ch) && trimmed.chars().take_while(|&c| c == ch).count() >= 3 {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some('~');
            continue;
        }
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let title = trimmed[hashes + 1..].trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                raw.push((hashes as u8, title.to_owned(), idx + 1));
            }
        }
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let total_lines = lines.len().max(1);
    let mut headings = Vec::with_capacity(raw.len());

    for (i, (level, title, start_line)) in raw.iter().enumerate() {
        let base = heading_slug(title);
        if base.is_empty() {
            continue;
        }
        let seen = counts.entry(base.clone()).or_insert(0);
        let anchor = if *seen == 0 {
            base
        } else {
            format!("{base}-{seen}")
        };
        *seen += 1;

        let end_line = raw[i + 1..]
            .iter()
            .find(|(next_level, _, _)| next_level <= level)
            .map_or(total_lines, |(_, _, next_start)| {
                next_start.saturating_sub(1)
            });

        headings.push(DocHeading {
            anchor,
            title: title.clone(),
            level: *level,
            start_line: *start_line,
            end_line: end_line.max(*start_line),
        });
    }

    headings
}

pub(crate) fn extract_anchor_text<'a>(
    markdown: &str,
    headings: &'a [DocHeading],
    anchor: &str,
) -> Option<(&'a DocHeading, String)> {
    let heading = headings.iter().find(|h| h.anchor == anchor)?;
    let lines: Vec<&str> = markdown.lines().collect();
    if lines.is_empty() || heading.start_line == 0 || heading.start_line > lines.len() {
        return None;
    }
    let start = heading.start_line - 1;
    let end = heading.end_line.min(lines.len());
    let mut text = lines[start..end].join("\n");
    text.push('\n');
    Some((heading, text))
}

pub(crate) fn summarize_markdown(markdown: &str, fallback: &str) -> String {
    let mut in_fence = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with('|')
            || trimmed.starts_with("<!--")
        {
            continue;
        }
        return truncate_chars(trimmed, 220);
    }
    truncate_chars(fallback, 220)
}

pub(crate) fn extract_keywords(parts: &[&str], limit: usize) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for part in parts {
        for token in part.split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-') {
            let lower = token.to_ascii_lowercase();
            if lower.len() >= 2 && lower.len() <= 48 && seen.insert(lower.clone()) {
                out.push(lower);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    let mut iter = text.chars();
    let taken: String = iter.by_ref().take(max).collect();
    if iter.next().is_some() {
        format!("{taken}...")
    } else {
        taken
    }
}

pub(crate) fn valid_dump_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 200
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\\')
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'))
        })
}
