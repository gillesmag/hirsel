use std::{env, path::PathBuf, process::Command};

fn main() {
    let source = "src/show/abort.c";
    println!("cargo:rerun-if-changed={source}");
    println!("cargo:rerun-if-env-changed=HIRSEL_METADATA_CHECK");
    if !cfg!(feature = "abort-renderer") || env::var_os("HIRSEL_METADATA_CHECK").is_some() {
        return;
    }
    let target = env::var("TARGET").expect("Cargo target triple");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let llvm = env::var_os("LLVM_SYS_231_PREFIX").map(PathBuf::from);
    let tool = |name: &str| {
        llvm.as_ref()
            .map_or_else(|| PathBuf::from(name), |root| root.join("bin").join(name))
    };
    let object = out.join("abort.o");
    let archive = out.join("libhirsel_abort.a");
    let compile = Command::new(tool("clang"))
        .args([
            "-std=c11",
            "-Oz",
            "-fPIC",
            "-ffreestanding",
            "-ffunction-sections",
            "-fdata-sections",
            "-c",
            source,
            "-o",
        ])
        .arg(&object)
        .arg(format!("--target={target}"))
        .status()
        .expect("run clang for the portable abort renderer");
    assert!(compile.success(), "compile the portable abort renderer");
    let bundle = Command::new(tool("llvm-ar"))
        .arg("crs")
        .arg(&archive)
        .arg(&object)
        .status()
        .expect("run llvm-ar for the portable abort renderer");
    assert!(bundle.success(), "archive the portable abort renderer");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=hirsel_abort");
}
