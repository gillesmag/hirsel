use std::{env, fs, path::PathBuf};

fn main() {
    let schema = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../core/core/launch_grant.hirsel");
    println!("cargo:rerun-if-changed={}", schema.display());
    let source = fs::read_to_string(schema).expect("read the launch-grant schema");
    let (_, variants) = source
        .split_once("pub type GrantKind:")
        .and_then(|(_, declaration)| declaration.split_once('='))
        .expect("GrantKind sum declaration");
    let (variants, policy) = variants.split_once("pub type IsolationRule").unwrap();
    let names = variants.split('|').map(str::trim).collect::<Vec<_>>();
    for name in &names {
        assert!(
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.bytes().all(|b| b.is_ascii_alphanumeric()),
            "expected a fieldless GrantKind variant, got {name:?}"
        );
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("grant_kinds.rs");
    fs::write(&output, format!("grant_kinds!({});\n", names.join(", "))).unwrap();

    // Both languages accept the same match expressions. Keep Rust's exhaustiveness
    // checking and reject a schema that stops supplying either projection.
    for name in ["isolation", "requires_process"] {
        let (body, _) = policy
            .split_once(&format!("pub fn {name}("))
            .and_then(|(_, function)| function.split_once("noalloc {"))
            .and_then(|(_, body)| body.split_once("\n}"))
            .expect("grant isolation match");
        fs::write(output.with_file_name(format!("{name}.rs")), body).unwrap();
    }
}
