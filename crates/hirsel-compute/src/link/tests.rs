/// Law: the compute link exports only the ABI it names. `--export-dynamic` or
/// `--export-all` would export every hidden guest symbol, and with it the means to
/// call guest code past the boundary's checks. The link runs `/bin/true`, so
/// without the check every spelling below is admitted.
#[test]
fn export_widening_link_flags_are_refused() {
    let link = |extra: &[&str]| {
        let program = std::path::Path::new("/bin/true");
        let mut command = std::process::Command::new(program);
        command
            .args(["-flavor", "wasm"])
            .args(super::LINK_PROFILE)
            .args(
                hirsel_core_layout::compute_rt::EXPORTS
                    .iter()
                    .map(|f| format!("--export={}", f.name)),
            )
            .arg("--initial-memory=65536")
            .args(extra);
        super::execute_link(program, &mut command, |_, _| unreachable!("true failed"))
    };
    link(&[]).expect("the profile and its named exports link");
    for flag in [
        "--export-dynamic",
        "-export-dynamic",
        "--export-all",
        "-E",
        "--export-table",
        "--export-if-defined=hc_run",
        "--export=",
        "@flags.rsp",
    ] {
        assert!(link(&[flag]).is_err(), "{flag} was admitted");
    }
    assert!(
        link(&["--export", "guest"]).is_err(),
        "a split --export was admitted"
    );
}
