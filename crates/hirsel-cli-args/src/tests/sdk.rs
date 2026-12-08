use crate::{Action, Invocation, SdkOption, parse};

#[test]
fn browser_only_is_a_typescript_output_option() {
    for args in [
        &["sdk", "ts", "place", "--browser-only"][..],
        &["sdk", "ts-protocol", "-o", "protocol", "--browser-only"],
    ] {
        let Action::Invoke(Invocation::Sdk(request)) =
            parse(args.iter().map(|word| (*word).to_owned())).unwrap()
        else {
            panic!("expected an SDK request");
        };
        assert!(request.options.contains(&SdkOption::BrowserOnly));
    }
    assert!(parse(["sdk", "json", "place", "--browser-only"].map(str::to_owned)).is_err());
}

#[test]
fn opt_goal_is_a_single_value_on_source_codegen_commands() {
    for command in [
        vec!["build"],
        vec!["run"],
        vec!["test"],
        vec!["sdk", "ts"],
        vec!["cache", "info"],
    ] {
        let parse =
            |extra: &[&str]| crate::parse(command.iter().chain(extra).map(|arg| arg.to_string()));
        assert!(parse(&["--opt-goal", "speed"]).is_ok());
        assert!(parse(&["--opt-goal", "size"]).is_ok());
        assert!(parse(&["--opt-goal", "size", "--opt-goal", "speed"]).is_err());
    }
    assert!(parse(["check", "--opt-goal", "speed"].map(str::to_owned)).is_err());
}
