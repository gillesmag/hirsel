pub const GRANT_NAMES: [&str; 17] = [
    "Dir", "Net", "Clock", "Random", "Stdout", "Stderr", "Stdin", "Env", "Process", "Tasks",
    "Args", "Secret", "Foreign", "Exec", "Cred", "Compiler", "Loader",
];

/// Runtime CAP-4 kind numbers. Args is always supplied by the process constructor.
pub fn kind(name: &str) -> Option<u8> {
    GRANT_NAMES
        .iter()
        .position(|kind| *kind == name)
        .map(|i| i as u8)
}
