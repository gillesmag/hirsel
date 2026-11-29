use hirsel_build_inputs::{compiler_source, operator_schema};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

// Buck supplies the object from its pinned toolchain action. The Cargo build uses
// the same extractor over the Rust and LLVM toolchains already selected for the build.
fn baseline_fma(root: &Path, out: &Path) {
    let output = out.join("baseline-fma.o");
    let staged = root.join(".hirsel-native-inputs/baseline-fma.o");
    if staged.is_file() {
        fs::copy(staged, output).unwrap();
        return;
    }
    let script = root.join("tools/buck2/native-toolchain/private_fma.py");
    println!("cargo:rerun-if-changed={}", script.display());
    println!("cargo:rerun-if-env-changed=LLVM_SYS_231_PREFIX");
    let rust = std::process::Command::new(env::var_os("RUSTC").unwrap())
        .args([
            "--print",
            "target-libdir",
            "--target",
            "x86_64-unknown-linux-gnu",
        ])
        .output()
        .unwrap();
    assert!(
        rust.status.success(),
        "locate the pinned Rust target libraries"
    );
    let libraries = String::from_utf8(rust.stdout).unwrap();
    let archive = fs::read_dir(libraries.trim())
        .expect("the pinned Rust toolchain needs its x86_64-unknown-linux-gnu target")
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name().unwrap().to_str().is_some_and(|name| {
                name.starts_with("libcompiler_builtins-") && name.ends_with(".rlib")
            })
        })
        .expect("the pinned x86 Rust target has a compiler-builtins archive");
    println!("cargo:rerun-if-changed={}", archive.display());
    let llvm = env::var_os("LLVM_SYS_231_PREFIX")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("tools/buck2/toolchains/llvm-files"));
    let status = std::process::Command::new("python3")
        .arg(script)
        .arg(archive)
        .arg(output)
        .arg(llvm.join("bin"))
        .status()
        .unwrap();
    assert!(status.success(), "extract the pinned software FMA bodies");
}

fn main() {
    println!("cargo:rerun-if-env-changed=HIRSEL_RELEASE_VERSION");
    if let Some(version) = env::var("HIRSEL_RELEASE_VERSION")
        .ok()
        .map(|v| v.trim().strip_prefix('v').unwrap_or(v.trim()).to_owned())
        .filter(|v| !v.is_empty())
    {
        println!("cargo:rustc-env=HIRSEL_RELEASE_VERSION={version}");
    }
    let repository = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    baseline_fma(&repository, &out);
    let operator = repository.join("core/programs/platform/operator.hirsel");
    println!("cargo:rerun-if-changed={}", operator.display());
    let operator_wire = operator_schema::generate(&fs::read_to_string(operator).unwrap());
    fs::write(out.join("operator_wire.rs"), &operator_wire).unwrap();

    let (source, watched) =
        compiler_source::digest(&repository, "crates/hirsel-core-driver").unwrap();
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
