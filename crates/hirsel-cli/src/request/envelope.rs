use crate::operator_cli::finite::{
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
    let error = match error.downcast::<crate::package_audit::PackageCheckError>() {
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
