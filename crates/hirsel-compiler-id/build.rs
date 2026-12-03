use hirsel_build_inputs::{compiler_source, operator_schema};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};
fn main() {
    let repository = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let operator = repository.join("core/programs/platform/operator.hirsel");
    let archive = repository.join("core/programs/store/archive-binding.hirsel");
    println!("cargo:rerun-if-changed={}", archive.display());
    let edge_policy = repository.join("core/programs/runner/edge-policy-schema.hirsel");
    println!("cargo:rerun-if-changed={}", operator.display());
    println!("cargo:rerun-if-changed={}", edge_policy.display());
    let operator_wire = operator_schema::generate(
        &fs::read_to_string(operator).unwrap(),
        &fs::read_to_string(edge_policy).unwrap(),
        &fs::read_to_string(archive).unwrap(),
    );

    let (source, watched) = compiler_source::digest(&repository, "crates/hirsel-cli-bin").unwrap();
    for path in watched {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    let identity = |bundle: [u8; 32]| -> [u8; 32] {
        let mut identity = Sha256::new();
        identity.update(b"hirsel.compiler-identity.v1");
        identity.update(source);
        identity.update(Sha256::digest(operator_wire.as_bytes()));
        identity.update(bundle);
        identity.finalize().into()
    };
    // A build without the distribution's staged kit evidence has no trusted native closure.
    let evidence = repository.join(".hirsel-native-inputs/foreign-x86-closure");
    println!("cargo:rerun-if-changed={}", evidence.display());
    let x86_closure = match fs::read_to_string(&evidence) {
        Ok(hash) => {
            assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
            let byte = |i: usize| u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).unwrap();
            format!(
                "Some(ContentHash({:?}))",
                std::array::from_fn::<u8, 32, _>(byte)
            )
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "None".to_owned(),
        Err(error) => panic!("read shipped Foreign closure: {error}"),
    };
    let target = env::var("TARGET").expect("Cargo target triple");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    fs::write(
        out.join("compiler.rs"),
        format!(
            "const COMPILER: [u8; 32] = {:?};\nconst CHECKER_BYTES: [u8; 32] = {:?};\n\
             const X86_CLOSURE: Option<ContentHash> = {};\n",
            identity(hirsel_bundled::digest(&target, &target_os)),
            identity(hirsel_bundled::CHECKER_DIGEST),
            x86_closure,
        ),
    )
    .unwrap();
}
