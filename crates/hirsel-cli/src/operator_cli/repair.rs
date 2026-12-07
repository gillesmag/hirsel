//! The repairs a refusal names in `next`: the manifest edit a missing grant needs and the
//! consent flag a new group from an attested recipe needs (`D6`).
use super::finite::{
    Diagnostic, DiagnosticKind, ExitClass, Failure, NextAction, Refusal, RefusalCode, RepairFact,
    RetryPolicy,
};
use std::path::Path;

/// `edit` with the 1-based line and column of each end in `source`, and the text it replaces.
pub(crate) fn located(source: &[u8], edit: hirsel_envelope::Edit) -> hirsel_envelope::Edit {
    let at = |offset: u32| {
        let before = &source[..(offset as usize).min(source.len())];
        let line = before.iter().filter(|b| **b == b'\n').count() + 1;
        let start = before
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        (
            line,
            String::from_utf8_lossy(&before[start..]).chars().count() + 1,
        )
    };
    let (line, column) = at(edit.span.start);
    let (end_line, end_column) = at(edit.span.end);
    let old = source
        .get(edit.span.start as usize..edit.span.end as usize)
        .map(|old| String::from_utf8_lossy(old).into_owned())
        .unwrap_or_default();
    hirsel_envelope::Edit {
        line: Some(line),
        column: Some(column),
        end_line: Some(end_line),
        end_column: Some(end_column),
        old,
        ..edit
    }
}

impl Failure {
    /// A new group from an attested recipe whose author the operator has not trusted.
    pub(crate) fn untrusted_author() -> Self {
        const TRUSTED: &str = "deploy.trusted=true";
        let mut failure = Self::needs_flag(
            RefusalCode::TrustedAuthorRequired,
            &format!("creating a group from an attested recipe requires --set {TRUSTED}"),
        );
        for diag in &mut failure.diagnostics {
            diag.repair = Some(RepairFact::NeedsConsentFlag {
                flag: "--set".into(),
                values: vec![TRUSTED.into()],
            });
        }
        failure.with_rerun(
            &["--set=deploy.trusted="],
            vec!["--set".into(), TRUSTED.into()],
        )
    }

    /// A recipe grant its declaration does not approve. The repair is the manifest's
    /// `program.grants` entry for `grant`, never a flag `deploy` does not take.
    pub(crate) fn missing_grant(why: String, grant: &str, edit: Option<NextAction>) -> Self {
        let mut diag = Diagnostic::error(
            DiagnosticKind::Authority,
            RefusalCode::GrantMissing,
            why.clone(),
        );
        diag.rule = Some("CAP-4".into());
        hirsel_core_diag::enrich(
            &mut diag,
            hirsel_core_driver::installation::spec_url_or_main,
        );
        diag.field = Some("grants".into());
        diag.repair = Some(RepairFact::MissingGrant {
            capability: grant.to_owned(),
            param_name: String::new(),
            manifest_key: Some("program.grants".into()),
        });
        let refusal = Refusal::new(
            RefusalCode::GrantMissing,
            ExitClass::Invalid,
            why,
            RetryPolicy::None,
            Some("grants".into()),
        );
        Self::with_diagnostics(refusal, vec![diag]).with_edits(edit.into_iter().collect())
    }
}

/// The refusal for a recipe grant the manifest's `program.grants` does not approve, with
/// the edit that adds it when that list is written in the manifest.
pub(super) fn unapproved(manifest: &Path, missing: super::Unapproved) -> Failure {
    let path = manifest.display().to_string();
    let edit = std::fs::read(manifest).ok().and_then(|bytes| {
        let edit = hirsel_core_driver::grant_insertion(&bytes, "program.grants", &missing.entry)?;
        Some(NextAction::Edit {
            fix: hirsel_envelope::Fix {
                applicability: hirsel_envelope::Applicability::Maybe,
                edits: vec![hirsel_envelope::Edit {
                    module: path.clone(),
                    ..located(&bytes, edit)
                }],
                signature: None,
            },
            summary: Some(format!("approve {} in program.grants", missing.grant)),
        })
    });
    Failure::missing_grant(
        format!(
            "the recipe grants {}; {path} does not approve it: add {} to program.grants",
            missing.grant, missing.entry
        ),
        &missing.grant,
        edit,
    )
}
