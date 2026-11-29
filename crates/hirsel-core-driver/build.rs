use hirsel_build_inputs::{compiler_source, operator_schema};
use object::read::archive::ArchiveFile;
use object::{Object, ObjectSymbol, SymbolKind};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

struct Body<'a> {
    fallback: &'static str,
    symbol: &'a str,
    object: &'a [u8],
}

fn software_fma_bodies(bytes: &[u8]) -> Vec<Body<'_>> {
    let archive = ArchiveFile::parse(bytes).expect("read the compiler-builtins archive");
    let mut bodies = Vec::new();
    for member in archive.members() {
        let member = member.expect("read a compiler-builtins archive member");
        let data = member
            .data(bytes)
            .expect("read a compiler-builtins archive member");
        let Ok(file) = object::File::parse(data) else {
            continue;
        };
        for symbol in file.symbols() {
            if symbol.kind() != SymbolKind::Text || !symbol.is_definition() || !symbol.is_local() {
                continue;
            }
            let Ok(name) = symbol.name() else {
                continue;
            };
            if !name.contains("compiler_builtins")
                || !name.contains("libm_math4arch3x863fma")
                || !(name.ends_with("fma_fallback") || name.ends_with("fmaf_fallback"))
            {
                continue;
            }
            let fallback = if name.ends_with("fmaf_fallback") {
                "fmaf"
            } else {
                "fma"
            };
            assert!(
                !bodies.iter().any(|body: &Body| body.fallback == fallback),
                "duplicate software body for {fallback}"
            );
            bodies.push(Body {
                fallback,
                symbol: name,
                object: data,
            });
        }
    }
    assert!(
        bodies.len() == 2
            && bodies.iter().any(|body| body.fallback == "fma")
            && bodies.iter().any(|body| body.fallback == "fmaf"),
        "runtime lacks the expected software FMA bodies"
    );
    bodies
}

fn passed(command: &mut Command, error: &str) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{error}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn extract_baseline_fma(archive: &Path, output: &Path, tool_dir: &Path) {
    let bytes = fs::read(archive).expect("read the compiler-builtins archive");
    let work = output.with_extension(format!("work-{}", std::process::id()));
    fs::create_dir(&work).unwrap();
    let mut objects = Vec::new();
    for body in software_fma_bodies(&bytes) {
        let whole = work.join(format!("{}.o", body.fallback));
        let section = work.join(format!("{}.part", body.fallback));
        let renamed = work.join(format!("{}.public", body.fallback));
        fs::write(&whole, body.object).unwrap();
        let text = format!(".text.{}", body.symbol);
        let mut copy = Command::new(tool_dir.join("llvm-objcopy"));
        copy.arg(format!("--only-section={text}"))
            .arg(format!("--only-section=.rela{text}"))
            .arg("--only-section=.rodata*")
            .arg("--redefine-sym")
            .arg(format!("{}={}", body.symbol, body.fallback))
            .arg(&whole)
            .arg(&section);
        passed(&mut copy, "extract a baseline software FMA body");
        let mut globalize = Command::new(tool_dir.join("llvm-objcopy"));
        globalize
            .arg(format!("--globalize-symbol={}", body.fallback))
            .arg(&section)
            .arg(&renamed);
        passed(&mut globalize, "publish a baseline software FMA body");
        objects.push(renamed);
    }
    let mut link = Command::new(tool_dir.join("ld.lld"));
    link.arg("-r").args(&objects).arg("-o").arg(output);
    passed(&mut link, "link the baseline software FMA bodies");
    fs::remove_dir_all(&work).unwrap();
    let written = fs::read(output).unwrap();
    let object = object::File::parse(written.as_slice()).unwrap();
    assert!(
        !object.symbols().any(|symbol| symbol.is_undefined()),
        "baseline helper requires another symbol"
    );
}

// Buck supplies the object from its pinned toolchain action. The Cargo build extracts
// it over the Rust and LLVM toolchains already selected for the build.
fn baseline_fma(root: &Path, out: &Path) {
    let output = out.join("baseline-fma.o");
    let staged = root.join(".hirsel-native-inputs/baseline-fma.o");
    if staged.is_file() {
        fs::copy(staged, output).unwrap();
        return;
    }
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
    extract_baseline_fma(&archive, &output, &llvm.join("bin"));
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
