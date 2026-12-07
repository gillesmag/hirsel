use hirsel_cli_output::{
    ContractMode, Envelope, ExitClass, Failure, Refusal, RefusalCode, RetryPolicy,
};

pub(super) fn error_to_envelope(
    command: String,
    args: &[String],
    error: Box<dyn std::error::Error>,
) -> Envelope {
    let mut env = Envelope::read(command.clone());
    env.contract = hirsel_cli_args::default_contract(&command);
    if structured_execution(args).is_some() || matches!(command.as_str(), "build" | "fix") {
        env.contract = ContractMode::Execute;
    }
    let error = match error.downcast::<Failure>() {
        Ok(failure) => {
            env.fail(*failure);
            return env;
        }
        Err(error) => error,
    };
    let error = match error.downcast::<hirsel_distribution::Failure>() {
        Ok(failure) => {
            env.fail(Failure::distribution(*failure));
            return env;
        }
        Err(error) => error,
    };
    let error = match error.downcast::<hirsel_cli_package::package_audit::PackageCheckError>() {
        Ok(check_err) => {
            let refusal = Refusal::new(
                RefusalCode::PackageCheckFailed,
                ExitClass::Negative,
                check_err.to_string(),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, check_err.diagnostics));
            return env;
        }
        Err(error) => error,
    };
    if let Some(io_err) = error.downcast_ref::<std::io::Error>() {
        if let Some(rejected) = io_err
            .get_ref()
            .and_then(|c| c.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>())
        {
            let mut diags = rejected
                .product
                .all_machine_diagnostics()
                .unwrap_or_default();
            let is_authority = !rejected.product.authority_violations().is_empty();
            if is_authority {
                diags.extend(
                    rejected
                        .product
                        .authority_violations()
                        .iter()
                        .map(|v| v.to_diagnostic()),
                );
            }
            let (code, exit_class) = if is_authority {
                (RefusalCode::AuthorityDenied, ExitClass::Negative)
            } else if !rejected.product.resources.is_empty() {
                (RefusalCode::CompilerResourceRefused, ExitClass::Invalid)
            } else if !rejected.product.incomplete.is_empty() {
                (RefusalCode::CompilerGap, ExitClass::Invalid)
            } else if command == "build" {
                (RefusalCode::BuildRefused, ExitClass::Negative)
            } else {
                (RefusalCode::CheckRefused, ExitClass::Negative)
            };
            let refusal = Refusal::new(
                code,
                exit_class,
                crate::toolchain::diagnostic(error.as_ref()),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, diags));
            return env;
        }
        if let Some(violations) = io_err.get_ref().and_then(|c| {
            c.downcast_ref::<hirsel_core_driver::reachability::authority::AuthorityViolations>()
        }) {
            let refusal = Refusal::new(
                RefusalCode::AuthorityDenied,
                ExitClass::Negative,
                violations.to_string(),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(
                refusal,
                violations.to_diagnostics(),
            ));
            return env;
        }
    }
    let field = if structured_execution(args).is_some() {
        "execution"
    } else {
        "arguments"
    };
    env.fail(Failure::input(
        field,
        crate::toolchain::diagnostic(error.as_ref()),
    ));
    env
}

pub(super) fn structured_execution(args: &[String]) -> Option<&'static str> {
    let mut before = args.iter().take_while(|arg| arg.as_str() != "--");
    if !before.clone().any(|arg| arg == "--json") {
        return None;
    }
    let mut action = before.by_ref().filter(|arg| arg.as_str() != "--json");
    match action.next().map(String::as_str) {
        Some("run") => Some("run"),
        Some("prof") if action.next().is_some_and(|arg| arg == "run") => Some("prof run"),
        Some("tape") if action.next().is_some_and(|arg| arg == "replay") => Some("tape replay"),
        Some("build") if args.windows(2).any(|w| w == ["--emit", "recipe"]) => Some("build"),
        _ => None,
    }
}

pub(super) fn emit_data_check(checked: &crate::data_check::Checked) -> i32 {
    use crate::data_check::{Verdict, message, role, status};
    use hirsel_cli_output::{Diagnostic, DiagnosticKind};
    use hirsel_core_driver::diagnostics::new_source_site;
    use hirsel_data::{Outcome, Role};
    use hirsel_envelope::{Applicability, Edit, Fix, SecondaryRole, SecondarySpan};
    let file = checked.path.display().to_string();
    let make_site = |span| new_source_site(file.clone(), span, Some(&checked.text));
    let mut env = Envelope::read("data check");
    env.set_result(checked.json());
    match &checked.verdict {
        Verdict::Valid => {}
        Verdict::Report(report) => {
            let is_invalid = report.outcome == Outcome::Invalid;
            let (code, exit_class) = if is_invalid {
                (RefusalCode::DataInvalid, ExitClass::Negative)
            } else {
                (RefusalCode::DataIncomplete, ExitClass::Refused)
            };
            let mut diags: Vec<Diagnostic> = report
                .issues
                .iter()
                .map(|issue| {
                    let mut d = Diagnostic::error(
                        DiagnosticKind::Input,
                        RefusalCode::DataInvalid,
                        message(issue),
                    );
                    d.rule = Some(issue.code.clone());
                    d.primary = Some(make_site(issue.primary.span));
                    if let Some(fix) = &issue.fix {
                        let site = make_site(fix.span);
                        let old = &checked.text[fix.span.start as usize..fix.span.end as usize];
                        d.fixes.push(Fix {
                            applicability: Applicability::Maybe,
                            edits: vec![Edit {
                                module: site.module,
                                span: site.span,
                                line: site.line,
                                column: site.column,
                                end_line: site.end_line,
                                end_column: site.end_column,
                                old: String::from_utf8_lossy(old).into_owned(),
                                text: fix.replacement.clone(),
                            }],
                            signature: None,
                        });
                    }
                    if let Some(related) = issue.related {
                        let sec_role = match related.role {
                            Role::Value => SecondaryRole::RelatedValue,
                            Role::Label => SecondaryRole::RelatedField,
                            Role::MapKey => SecondaryRole::RelatedKey,
                            Role::Omitted => SecondaryRole::OmittedField,
                            Role::DeclaredDefault => SecondaryRole::DeclaredDefault,
                        };
                        d.secondary.push(SecondarySpan {
                            site: make_site(related.span),
                            role: sec_role,
                            label: Some(role(related.role).to_owned()),
                        });
                    }
                    d
                })
                .collect();
            if let Some(why) = status(report)
                && !is_invalid
            {
                let kind = match &report.outcome {
                    Outcome::ValidatorFault(_) => DiagnosticKind::Runtime,
                    _ => DiagnosticKind::Resource,
                };
                diags.push(Diagnostic::error(kind, RefusalCode::DataIncomplete, why));
            }
            let summary = status(report).unwrap_or_else(|| {
                report
                    .issues
                    .first()
                    .map(message)
                    .unwrap_or_else(|| "data document is invalid".into())
            });
            let refusal = Refusal::new(code, exit_class, summary, RetryPolicy::None, None);
            env.fail(Failure::with_diagnostics(refusal, diags));
        }
        Verdict::Unresolved(unresolved) => {
            let mut d = Diagnostic::error(
                DiagnosticKind::Input,
                RefusalCode::DataRootUnresolved,
                unresolved.to_string(),
            );
            d.rule = Some(unresolved.code().to_owned());
            if let Some(root) = &checked.root {
                d.primary = Some(make_site(root.span));
            }
            let refusal = Refusal::new(
                RefusalCode::DataRootUnresolved,
                ExitClass::NeedsFlag,
                unresolved.to_string(),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, vec![d]));
        }
        Verdict::Unavailable(why) => {
            let d = Diagnostic::error(
                DiagnosticKind::Internal,
                RefusalCode::DataSchemaUnavailable,
                why.clone(),
            );
            let refusal = Refusal::new(
                RefusalCode::DataSchemaUnavailable,
                ExitClass::Transient,
                why.clone(),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, vec![d]));
        }
    }
    env.render(true)
}

pub(super) fn compiler_result(
    name: &'static str,
    json: bool,
    result: Result<crate::request::Outcome, Box<dyn std::error::Error>>,
) -> Result<crate::request::Outcome, Box<dyn std::error::Error>> {
    use crate::request::{Outcome, conclude, launch};
    let result = match result {
        Err(error) if json && error.is::<Failure>() => {
            let args = [name.to_owned(), "--json".to_owned()];
            let mut env = error_to_envelope(name.into(), &args, error);
            return conclude(Outcome::Exit(env.render(true)));
        }
        result => result,
    };
    if json
        && let Err(error) = &result
        && let Some(refusal) =
            error.downcast_ref::<hirsel_pkg::package_workspace::WorkspaceRootRefusal>()
    {
        let mut env = Envelope::read(name);
        env.set_result(serde_json::to_value(refusal)?);
        env.fail(Failure::input("package", refusal.to_string()));
        return conclude(Outcome::Exit(env.render(true)));
    }
    // A check, fix or build request that could not be made still answers
    // `--json` with its document. Let a recoverable damaged-body error bubble
    // out on the first pass so the caller can heal and retry cleanly.
    if json
        && matches!(name, "check" | "fix" | "build")
        && let Err(error) = &result
        && (launch::repairing_damaged_body()
            || !hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()))
    {
        launch::check_memory_limit(error.as_ref());
        let mut env = Envelope::read(name);
        if name != "check" {
            env.contract = ContractMode::Execute;
        }
        env.fail(Failure::input(
            "request",
            crate::toolchain::diagnostic(error.as_ref()),
        ));
        return conclude(Outcome::Exit(env.render(true)));
    }
    result
}
