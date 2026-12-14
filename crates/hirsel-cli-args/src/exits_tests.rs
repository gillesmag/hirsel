/// `hirsel dev` ends with its foreground program's status, so a session stopped by
/// `SIGINT` (130) or `SIGTERM` (143) exits with it instead of failing as an undeclared status.
#[test]
fn dev_admits_the_foreground_programs_signal_statuses() {
    for code in [130, 128 + 15] {
        crate::exits::admit("dev", code);
    }
    let undeclared = std::panic::catch_unwind(|| crate::exits::admit("new", 128 + 15));
    assert!(undeclared.is_err());
}
