use hirsel_build_inputs::{compiler_source, operator_schema};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};
fn main() {
    let repository = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let operator = repository.join("core/programs/platform/operator.hirsel");
    println!("cargo:rerun-if-changed={}", operator.display());
    let operator_wire = operator_schema::generate(&fs::read_to_string(operator).unwrap());

    let (source, watched) = compiler_source::digest(&repository, "crates/hirsel-cli").unwrap();
    for path in watched {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let mut identity = Sha256::new();
    identity.update(b"hirsel.compiler-identity.v1");
    identity.update(source);
    identity.update(Sha256::digest(operator_wire.as_bytes()));
    let target = env::var("TARGET").expect("Cargo target triple");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    identity.update(hirsel_bundled::digest(&target, &target_os));
    fs::write(
        out.join("compiler.rs"),
        format!(
            "const COMPILER: [u8; 32] = {:?};\n",
            <[u8; 32]>::from(identity.finalize())
        ),
    )
    .unwrap();
}
