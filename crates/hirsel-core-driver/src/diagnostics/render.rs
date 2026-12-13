use super::{
    AvailableMember, CheckProduct, Diagnostic, DiagnosticKind, Edit, Fix, Refusal, SecondaryRole,
    Site, SourceFiles, SourceSite, headline, ownership_fixes, syntax_span,
};

use std::io;
use std::path::{Path, PathBuf};

impl CheckProduct {
    pub fn render_refusal(&self, refusal: &Refusal) -> io::Result<String> {
        Ok(self
            .diagnostics_for([refusal])?
            .pop()
            .unwrap()
            .rendered
            .unwrap())
    }

    pub(super) fn render_row(
        &self,
        refusal: &Refusal,
        diag: &Diagnostic,
        sites: &[(Site, SecondaryRole, Option<String>)],
    ) -> io::Result<String> {
        use std::fmt::Write;

        let mut text = headline(
            &self.render_site(&refusal.primary)?,
            &refusal.rule,
            &refusal.message,
        );
        if let Some(frame) = render_frame(&self.source_site(&refusal.primary)?) {
            text.push_str(&frame);
        }
        for (i, (site, role, label)) in sites.iter().enumerate() {
            if let Some(label) = compact_label(diag, i) {
                if !label.is_empty() {
                    write!(text, "\n  {}  {label}", self.render_site(site)?).unwrap();
                }
                continue;
            }
            write!(text, "\n  {}: {}", role.label(), self.render_site(site)?).unwrap();
            if let Some(label) = label {
                write!(text, "  {label}").unwrap();
            }
        }
        self.render_manifest_secondary(&mut text, refusal);
        for suggestion in render_suggestions(&diag.fixes, &diag.available_members, |edit| {
            self.edit_file(edit).map_or_else(
                || self.render_manifest_edit(edit),
                |file| {
                    self.diagnostic_paths.render_edit(
                        Path::new(&edit.module),
                        self.diagnostic_files.get(&file.file).map(PathBuf::as_path),
                        self.source_bytes(file),
                        syntax_span(edit.span),
                    )
                },
            )
        }) {
            write!(text, "\n  {suggestion}").unwrap();
        }
        if hirsel_core_diag::rule(&refusal.rule).is_some() {
            let shape = example_shape(refusal);
            let command = hirsel_core_diag::explain_command(&refusal.rule, shape.as_deref());
            write!(text, "\n  hint: {command}").unwrap();
        }
        Ok(text)
    }
    pub fn render_site(&self, site: &Site) -> io::Result<String> {
        let location = self.source_site(site)?;
        let file = site
            .source
            .and_then(|source| self.files.iter().find(|f| f.file == source));
        Ok(match file {
            Some(file) => self.diagnostic_paths.render_span(
                Path::new(&location.module),
                self.diagnostic_files.get(&file.file).map(PathBuf::as_path),
                self.source_bytes(file),
                syntax_span(location.span),
            ),
            None => location.render_named(),
        })
    }
}

pub fn example_shape(refusal: &Refusal) -> Option<String> {
    if let Some(c) = refusal.comparison.as_deref() {
        use hirsel_core_resolve::comparison::Difference;
        let shape = match c.kind {
            Difference::ParameterMode => Some("call.parameter_mode"),
            Difference::Effect
                if c.provided.value.split_whitespace().any(|m| m == "waits")
                    && !c.expected.value.split_whitespace().any(|m| m == "waits") =>
            {
                Some("call.waits")
            }
            Difference::Arity => Some("call.arity"),
            Difference::RepeatedParameter => Some("call.shared_type"),
            _ => None,
        };
        if let Some(shape) = shape {
            return hirsel_core_diag::example_for(&refusal.rule, shape).map(|_| shape.to_owned());
        }
        if refusal.detail.is_none() {
            return None;
        }
    }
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

/// The canonical payload keeps full signatures. In the compact view a
/// callback's declaration and the demanding formal suffice.
fn compact_label(d: &Diagnostic, index: usize) -> Option<String> {
    use hirsel_envelope::{ComparisonKind, SiteRef};
    let c = d.comparison.as_ref()?;
    if !matches!(
        c.kind,
        ComparisonKind::ParameterMode
            | ComparisonKind::Effect
            | ComparisonKind::Arity
            | ComparisonKind::RepeatedParameter
    ) || c.call.ordinal.is_none()
        || c.provided.site == Some(SiteRef::Primary(true))
    {
        return None;
    }
    let here = SiteRef::Secondary(index);
    if c.call.site == here {
        return Some(String::new());
    }
    if c.provided.site == Some(here) || c.expected.site == Some(here) {
        return d.secondary[index].label.clone();
    }
    if d.secondary[index].role != hirsel_envelope::SecondaryRole::DeclaredHere {
        return None;
    }
    let name = c.call.definition.as_deref()?;
    let formal = c.call.formal.as_deref()?;
    Some(if c.origin.other.is_some() {
        format!("{name} requires the same type at both positions")
    } else {
        format!("{name} requires {} for {formal}", c.expected.value)
    })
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
    let mut compact = false;
    for (i, sec) in d.secondary.iter().enumerate() {
        let site = sources.render(&sec.site);
        if let Some(label) = compact_label(d, i) {
            compact = true;
            if !label.is_empty() {
                write!(out, "\n  {site}  {label}").unwrap();
            }
            continue;
        }
        match sec.label.as_deref() {
            Some(label) => write!(out, "\n  {}: {site}  {label}", sec.role.label()).unwrap(),
            None => write!(out, "\n  {}: {site}", sec.role.label()).unwrap(),
        }
        write_excerpt(&mut out, &sec.site);
    }
    if !compact && let (Some(declared), Some(required)) = (&d.declared, &d.required) {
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
