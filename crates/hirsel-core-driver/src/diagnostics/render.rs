use super::{
    AvailableMember, Diagnostic, DiagnosticKind, Edit, Fix, Refusal, SourceFiles, SourceSite,
    ownership_fixes,
};

pub fn example_shape(refusal: &Refusal) -> Option<String> {
    if let Some(detail) = &refusal.detail {
        return Some(detail.example_shape().to_owned());
    }
    if refusal.unresolved.is_some() {
        return Some("unresolved_name".into());
    }
    let declared = refusal.declared.as_deref();
    let required = refusal.required.as_deref();
    (declared.is_some() || required.is_some())
        .then(|| format!("{} | {}", declared.unwrap_or("-"), required.unwrap_or("-")))
}

/// The source line a site names under its headline, then a caret at the column
/// the site reports. Indent copies tabs so a terminal that expands a tab in the
/// line expands the caret's indent the same way, and columns count scalars
/// exactly as `line_column` does. Unavailable and blank lines have no frame.
pub fn render_frame(site: &SourceSite) -> Option<String> {
    let line = site.line_text.as_deref()?;
    let line = line.trim_end_matches(['\r', '\n']);
    if line.trim().is_empty() {
        return None;
    }
    let column = site.column.unwrap_or(1).max(1);
    let mut indent = String::new();
    for ch in line.chars().take(column - 1) {
        indent.push(if ch == '\t' { '\t' } else { ' ' });
    }
    Some(format!("\n    {line}\n    {indent}^"))
}

// Source columns count Unicode scalars. Expand tabs relative to the source
// text so the numbered gutter does not affect the underline.
fn write_excerpt(out: &mut String, site: &SourceSite) {
    use std::fmt::Write;
    let (Some(line), Some(text)) = (site.line, site.line_text.as_deref()) else {
        return;
    };
    let text = text.trim_end_matches(['\r', '\n']);
    if text.trim().is_empty() {
        return;
    }
    let start = site.column.unwrap_or(1).saturating_sub(1);
    let end = if site.end_line == Some(line) {
        site.end_column.unwrap_or(1).saturating_sub(1)
    } else {
        usize::MAX
    };
    write!(out, "\n  {line} | ").unwrap();
    let (mut width, mut marker, mut marked_end) = (0, 0, 0);
    for (index, ch) in text.chars().enumerate() {
        if ch == '\t' {
            let spaces = 4 - width % 4;
            write!(out, "{:spaces$}", "").unwrap();
            width += spaces;
        } else {
            out.push(ch);
            width += 1;
        }
        if index < start {
            marker = width;
        }
        if index < end {
            marked_end = width;
        }
    }
    let indent = line.max(1).ilog10() as usize + 1;
    write!(out, "\n  {:indent$} | {:marker$}^", "", "").unwrap();
    for _ in 0..marked_end.saturating_sub(marker + 1) {
        out.push('~');
    }
}

pub fn render_suggestions(
    fixes: &[Fix],
    members: &[AvailableMember],
    location: impl Fn(&Edit) -> String,
) -> impl Iterator<Item = String> {
    let edits = fixes.iter().filter_map(move |fix| {
        if fix.edits.is_empty() {
            return None;
        }
        let description = fix
            .edits
            .iter()
            .map(|edit| ownership_fixes::edit_description(edit, &location(edit)))
            .collect::<Vec<_>>()
            .join("; ");
        Some(match &fix.signature {
            Some(signature) => format!("{description} ({signature})"),
            None => description,
        })
    });
    edits.chain(
        members
            .iter()
            .map(|member| format!("available: {}", member.signature)),
    )
}

/// Render a human-readable diagnostic block from a unified [`Diagnostic`] and source files.
pub fn render_diagnostic_text(sources: &SourceFiles, d: &Diagnostic) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let site = d.primary.as_ref().map(|s| sources.render(s));
    match (d.kind, site.as_deref(), d.rule.as_deref()) {
        (DiagnosticKind::Refusal, Some(site), Some(rule)) => {
            write!(out, "{site}: {rule} {}", d.message).unwrap();
        }
        (DiagnosticKind::Gap, Some(site), _) => {
            write!(out, "{site}: incomplete {}", d.message).unwrap();
        }
        (DiagnosticKind::Resource, Some(site), _) => {
            write!(out, "{site}: resource {}", d.message).unwrap();
        }
        (_, Some(site), _) => {
            write!(out, "{site}: {}", d.message).unwrap();
        }
        (_, None, Some(rule)) => {
            write!(out, "{rule}: {}", d.message).unwrap();
        }
        (_, None, None) => {
            out.push_str(&d.message);
        }
    }
    if let Some(primary) = &d.primary {
        write_excerpt(&mut out, primary);
    }
    for sec in &d.secondary {
        let site = sources.render(&sec.site);
        match sec.label.as_deref() {
            Some(label) => write!(out, "\n  {}: {site}  {label}", sec.role.label()).unwrap(),
            None => write!(out, "\n  {}: {site}", sec.role.label()).unwrap(),
        }
        write_excerpt(&mut out, &sec.site);
    }
    if let (Some(declared), Some(required)) = (&d.declared, &d.required) {
        write!(out, "\n  declared: {declared}\n  required: {required}").unwrap();
    }
    for suggestion in render_suggestions(&d.fixes, &d.available_members, |edit| {
        sources.render_edit(edit)
    }) {
        write!(out, "\n  {suggestion}").unwrap();
    }
    if let Some(explain) = &d.explain {
        write!(out, "\n  hint: {}", explain.command).unwrap();
    }
    out
}
