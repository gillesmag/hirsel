use crate::Action;

#[test]
fn fleet_revoke_takes_one_node() {
    let parse = |args: &[&str]| crate::parse(args.iter().map(|word| (*word).to_owned()));
    let Ok(Action::Invoke(crate::Invocation::Fleet(request))) =
        parse(&["fleet", "revoke", "3", "--state", "ctl", "--json"])
    else {
        panic!("fleet revoke did not select the Fleet controller");
    };
    assert_eq!(request.command.name, "fleet revoke");
    assert_eq!(request.positional.as_deref(), Some("3"));
    for args in [
        &["fleet", "revoke", "3", "4", "--state", "ctl"][..],
        &["fleet", "revoke", "3", "--state", "ctl", "--wait"],
    ] {
        assert!(parse(args).is_err(), "accepted {args:?}");
    }
}
