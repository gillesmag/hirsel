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
