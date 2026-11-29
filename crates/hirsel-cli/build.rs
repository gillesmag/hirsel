use hirsel_build_inputs::operator_schema;
use std::{env, fs, path::PathBuf};
fn main() {
    let repository = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let operator = repository.join("core/programs/platform/operator.hirsel");
    println!("cargo:rerun-if-changed={}", operator.display());
    let operator_wire = operator_schema::generate(&fs::read_to_string(operator).unwrap());
    fs::write(out.join("operator_wire.rs"), &operator_wire).unwrap();
}
