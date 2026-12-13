// Contained foreign laws (docs/spec/foreign.md, "Contained laws"). The refusal
// modules are written here byte by byte from the WebAssembly binary format, so
// each one holds exactly the construct its law names.

struct ContainedExecution {
    target: &'static str,
    runtime: PathBuf,
    cc: PathBuf,
    runner: hirsel_test_runner::test_run::Runner,
}

impl ContainedExecution {
    fn new(law: &PackageLaw) -> Self {
        if let Some(runtime) = std::env::var_os("HIRSEL_CONTAINED_RUNTIME") {
            let input = |name| PathBuf::from(std::env::var_os(name).unwrap());
            let target = hirsel_core_layout::Target::Aarch64Linux.triple();
            let runner = hirsel_test_runner::test_run::Runner::qemu(
                &input("HIRSEL_QEMU_AARCH64"),
                &input("HIRSEL_AARCH64_SYSROOT"),
                target,
            )
            .unwrap();
            Self {
                target,
                runtime: runtime.into(),
                cc: input("HIRSEL_AARCH64_CC"),
                runner,
            }
        } else {
            let options = native_options(Backend::Cranelift, law.dir.path());
            let Link::Driver(cc) = options.link else {
                unreachable!()
            };
            Self {
                target: crate::host::HOST_TARGET.triple(),
                runtime: options.runtime.canonicalize().unwrap(),
                cc: cc.canonicalize().unwrap(),
                runner: hirsel_test_runner::test_run::Runner::Native,
            }
        }
    }

    fn engines() -> &'static [&'static str] {
        match std::env::var("HIRSEL_CONTAINED_TEST_ENGINE").as_deref() {
            Ok("cranelift") => &["cranelift"],
            Ok("llvm") => &["llvm"],
            Err(std::env::VarError::NotPresent) => &["cranelift", "llvm"],
            other => panic!("unknown contained test engine: {other:?}"),
        }
    }

    fn link_args<'a>(&'a self, runtime: &'a Path) -> [&'a str; 4] {
        [
            "--runtime",
            runtime.to_str().unwrap(),
            "--cc",
            self.cc.to_str().unwrap(),
        ]
    }
}

/// A core module: the preamble, then each section as its id and framed body.
fn wasm_module(sections: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    for (id, body) in sections {
        module.push(*id);
        wasm_frame(&mut module, body);
    }
    module
}

fn wasm_frame(out: &mut Vec<u8>, bytes: &[u8]) {
    let mut n = bytes.len();
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        out.push(if n == 0 { byte } else { byte | 0x80 });
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(bytes);
}

fn wasm_name(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    wasm_frame(&mut out, text.as_bytes());
    out
}

/// One function type per entry, each `(params, results)` as value type bytes.
fn wasm_types(types: &[(&[u8], &[u8])]) -> (u8, Vec<u8>) {
    let mut body = vec![types.len() as u8];
    for (params, results) in types {
        body.push(0x60);
        wasm_frame(&mut body, params);
        wasm_frame(&mut body, results);
    }
    (1, body)
}

/// One memory of one page, exported as `memory`, then function exports.
fn wasm_memory() -> (u8, Vec<u8>) {
    (5, vec![1, 0, 1])
}

fn wasm_exports(functions: &[&str]) -> (u8, Vec<u8>) {
    let mut body = vec![functions.len() as u8 + 1];
    body.extend(wasm_name("memory"));
    body.extend([2, 0]);
    for (index, name) in functions.iter().enumerate() {
        body.extend(wasm_name(name));
        body.extend([0, index as u8]);
    }
    (7, body)
}

/// A code section of bodies with no locals.
fn wasm_code(bodies: &[&[u8]]) -> (u8, Vec<u8>) {
    let mut body = vec![bodies.len() as u8];
    for code in bodies {
        wasm_frame(&mut body, &[&[0u8][..], code].concat());
    }
    (10, body)
}

/// One `[] -> []` function whose body is `code`, beside `extra` sections.
fn wasm_function(extra: &[(u8, Vec<u8>)], code: &[u8]) -> Vec<u8> {
    let mut sections = vec![wasm_types(&[(&[], &[])]), (3, vec![1, 0])];
    sections.extend_from_slice(extra);
    sections.push(wasm_code(&[code]));
    wasm_module(&sections)
}

fn wasm_import(module: &str, name: &str) -> Vec<u8> {
    let mut body = vec![1];
    body.extend(wasm_name(module));
    body.extend(wasm_name(name));
    body.extend([0, 0]);
    wasm_module(&[
        wasm_types(&[(&[], &[])]),
        (2, body),
        wasm_memory(),
        wasm_exports(&[]),
    ])
}

/// The `wasm_laws` package as the repository holds it, in the workspace its
/// manifest's member dependencies need.
fn stage_wasm_laws(law: &PackageLaw) {
    const PACKAGES: [&str; 3] = ["wasm_laws", "checkbox_rules", "wasm_numbers"];
    law.write(
        "hirsel.hcfg",
        format!("pkg_v1.Workspace(members: {PACKAGES:?})\n"),
    );
    for package in PACKAGES {
        let from = law.libraries.join("programs").join(package);
        for entry in std::fs::read_dir(&from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                law.write(
                    &format!("{package}/{}", entry.file_name().to_str().unwrap()),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
    }
}

#[test]
fn contained_apple_recipe_admits_macos_and_refuses_ios() {
    use crate::code_store::{CodeStore, ObjectKind};
    use crate::testing::foreign::contained;
    use hirsel_core_ir::{decode::DecodeBudget, release_recipe::Recipe};
    use hirsel_core_layout::Target;
    use hirsel_core_resolve::ForeignArchiveCapture;

    let law = PackageLaw::new();
    stage_wasm_laws(&law);
    let mac = Target::Aarch64Darwin.triple();
    // Both requests go to one resident server, so the second is served from
    // the first's working sets; it must still check and bind the import
    // targets' bodies (FFI-12, FFI-16), and name the same closure.
    let runtime = law.path("runtime");
    let shared = |cmd: &mut std::process::Command| {
        cmd.env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_CACHE_HOME", law.path("cache"))
            .env("HIRSEL_NO_RESIDENT", "0");
    };
    let server = start_resident(&runtime, law.dir.path(), shared);
    let recipe = || {
        let args = [
            "build",
            "wasm_laws",
            "--emit",
            "recipe",
            "--target",
            mac,
            "--grant",
            "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
        ];
        let mut cmd = law.command(&args, "packages");
        shared(&mut cmd);
        PackageLaw::output(cmd)
    };
    let (first, second) = (recipe(), recipe());
    stop_resident(&runtime, law.dir.path(), server);
    let root = PackageLaw::pass(first);
    assert_eq!(
        PackageLaw::pass(second),
        root,
        "the unchanged program's second recipe"
    );
    let root = crate::native::recipe_build::parse_root(root.trim()).unwrap();
    let store = CodeStore::new(law.path("code-store"));
    let bytes = std::fs::read(store.path(ObjectKind::Recipe, root)).unwrap();
    let recipe = Recipe::decode(&bytes, &DecodeBudget::fixture().debit()).unwrap();
    assert_eq!(recipe.launch.target, mac);
    let [leaf] = recipe.foreign_modules.as_slice() else {
        panic!("expected wasm_laws")
    };
    let module = leaf.wasm().unwrap();
    let capture = ForeignArchiveCapture {
        path: "box.wasm".into(),
        pin: hirsel_core_ids::Sha256Digest(module.hash.0),
        bytes: std::fs::read(store.path(ObjectKind::ForeignArchive, module.hash))
            .unwrap()
            .into(),
        system: Vec::new(),
    };
    contained::validate_module(leaf, &capture, mac).unwrap();
    for target in [Target::Aarch64Ios, Target::Aarch64IosSim] {
        let target = target.triple();
        let refusal = format!("FFI-10: no contained foreign code for {target}");
        assert_eq!(
            contained::validate_module(leaf, &capture, target)
                .unwrap_err()
                .to_string(),
            refusal
        );
        assert_eq!(
            contained::compile_fixture(leaf, &capture, target)
                .unwrap_err()
                .to_string(),
            refusal
        );
    }
}

#[test]
fn contained_modules_are_admitted_before_anything_compiles() {
    use sha2::{Digest, Sha256};
    use std::fs;

    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const MODULE: &str = "FFI-11: module box.wasm of hirsel.ai/wasm_laws@1/native";
    const I32: u8 = 0x7f;
    const I64: u8 = 0x7e;

    let law = PackageLaw::new();
    let fixture = law.libraries.join("programs/wasm_laws");
    stage_wasm_laws(&law);
    law.write(
        "wasm_laws/main.hirsel",
        r#"
pub fn main(f: Foreign[laws.Box]) -> Result[(), Exit] {
    let mut b: Bytes = list.with_capacity(4)
    let _ = native.fill(f, mut b)
    Ok(())
}
"#,
    );
    // Targets that FFI-12 refuses, beside the fixture's two WASI answers.
    let wasi = fs::read_to_string(fixture.join("wasi.hirsel")).unwrap();
    law.write(
        "wasm_laws/wasi.hirsel",
        format!(
            "{wasi}
pub fn stateful(s: u32, mut m: foreign.GuestMemory) -> () {{}}

pub fn waiting(mut m: foreign.GuestMemory) -> () waits {{}}

pub fn queued(mut m: foreign.GuestMemory) -> () {{
    open()
}}

fn open() {{
    let _pair: (Sender[u64], Receiver[u64]) = channel.new(1u64)
}}
"
        ),
    );
    let original = fs::read_to_string(fixture.join("hirsel.hcfg")).unwrap();
    let original_pin =
        hirsel_core_ids::hex::encode(&Sha256::digest(fs::read(fixture.join("box.wasm")).unwrap()));
    assert!(original.contains(&original_pin));
    const BINDING: &str = "imports: Some([(\"wasi_snapshot_preview1\", \"wasi\")]),";
    // The manifest without its one namespace mapping, for an import-free module.
    let bare = original.replace(BINDING, "");
    assert_ne!(bare, original);
    let manifest = |text| law.write("wasm_laws/hirsel.hcfg", text);
    let pin_of = |bytes: &[u8]| hirsel_core_ids::hex::encode(&Sha256::digest(bytes));
    let repin_with = |text: &str, bytes: &[u8], pin: Option<&str>| {
        law.write("wasm_laws/box.wasm", bytes);
        let pin = pin.map_or_else(|| pin_of(bytes), str::to_owned);
        manifest(text.replace(&original_pin, &pin));
    };
    let repin = |bytes: &[u8], pin: Option<&str>| repin_with(&bare, bytes, pin);
    let execution = ContainedExecution::new(&law);
    let build = |engine: &str| {
        let request = [
            "build",
            "wasm_laws",
            "--backend",
            engine,
            "--target",
            execution.target,
            "--libraries",
            law.libraries.to_str().unwrap(),
            "--store",
            law.path("build").to_str().unwrap(),
            "--package-store",
            law.path("packages").to_str().unwrap(),
            "-o",
            "image",
            "--grant",
            "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
        ]
        .into_iter()
        .chain(execution.link_args(&execution.runtime))
        .map(str::to_owned)
        .collect::<Vec<_>>();
        hirsel_native_fixtures::process::tape_request(&request, law.dir.path())
    };
    let refused = |engine: &str, expected: &dyn Fn(&str) -> bool, what: &str| {
        let (status, output, error) = build(engine);
        assert_eq!(status, Some(2), "{what}\n{output}\n{error}");
        let mut refusals =
            (error.lines()).map(|line| line.strip_prefix("hirsel: ").unwrap_or(line));
        assert!(refusals.any(expected), "{what}: {error}");
        assert!(!law.path("image").exists(), "{what}: an image was written");
    };
    let line = |want: String| move |line: &str| line == want;
    let invalid = |line: &str| {
        line.starts_with(&format!(
            "{MODULE} is not valid with the admitted features: "
        ))
    };

    // A one-page memory exported as `memory`, `hwl_fill` and `hwl_loan_area`.
    let fill_types = wasm_types(&[(&[I32, I32], &[I64]), (&[I32], &[I32])]);
    let fill = [0x42, 0x00, 0x0b]; // i64.const 0
    let area = [0x41, 0x08, 0x0b]; // i32.const 8
    let no_abi = wasm_module(&[
        fill_types,
        (3, vec![2, 0, 1]),
        wasm_memory(),
        wasm_exports(&["hwl_fill", "hwl_loan_area"]),
        wasm_code(&[&fill, &area]),
    ]);
    let wrong_type = wasm_module(&[
        wasm_types(&[(&[I32], &[I64])]),
        (3, vec![1, 0]),
        wasm_memory(),
        wasm_exports(&["hwl_fill"]),
        wasm_code(&[&fill]),
    ]);
    // i32.const 0; i32.const 1; i32.atomic.rmw.add; drop, on a shared memory.
    let atomic = wasm_function(
        &[(5, vec![1, 3, 1, 1])],
        &[0x41, 0, 0x41, 1, 0xfe, 0x1e, 2, 0, 0x1a, 0x0b],
    );
    // Three v128.const zeros, f32x4.relaxed_madd and drop.
    let mut relaxed = Vec::new();
    for _ in 0..3 {
        relaxed.extend([0xfd, 0x0c]);
        relaxed.extend([0; 16]);
    }
    relaxed.extend([0xfd, 0x85, 0x02, 0x1a, 0x0b]);
    let relaxed = wasm_function(&[], &relaxed);
    let memory64 = wasm_module(&[(5, vec![1, 4, 1])]);
    let externref = wasm_module(&[(4, vec![1, 0x6f, 0, 1])]);
    let component = b"\0asm\x0d\0\x01\0".to_vec();

    for &engine in ContainedExecution::engines() {
        // FW1: the pin is checked before a byte is parsed.
        repin(b"abc", Some(EMPTY));
        refused(
            engine,
            &line(format!(
                "{MODULE} does not match its pin: expected sha256 {EMPTY}, found sha256 {ABC}"
            )),
            "FW1 pin",
        );
        repin(b"abc", Some(ABC));
        refused(
            engine,
            &line(format!("{MODULE} is not a core WebAssembly module")),
            "FW1 bytes",
        );
        // FW2: a component, and each disabled proposal.
        repin(&component, None);
        refused(
            engine,
            &line(format!("{MODULE} is not a core WebAssembly module")),
            "FW2 component",
        );
        for (module, what) in [
            (&atomic, "atomics"),
            (&relaxed, "relaxed SIMD"),
            (&memory64, "memory64"),
            (&externref, "externref"),
        ] {
            repin(module, None);
            refused(engine, &invalid, what);
        }
        // FW3: each import is bound explicitly to a checked target, here as
        // a `[] -> []` import of `wasi_snapshot_preview1` bound to `wasi`.
        const WASI: &str = "wasi_snapshot_preview1";
        const TARGET: &str = "hirsel.ai/wasm_laws@1/wasi";
        for (module, name, reason) in [
            ("env", "getenv", "the namespace is not bound".to_owned()),
            (
                WASI,
                "path_open",
                "wasi has no function \"path_open\"".to_owned(),
            ),
            (
                WASI,
                "proc_exit",
                "the binding expects (u32) -> () as [i32] -> [], but the import has type [] -> []"
                    .to_owned(),
            ),
            (
                WASI,
                "stateful",
                format!(
                    "{TARGET}/stateful takes host state, which contained imports do not admit yet"
                ),
            ),
            (WASI, "waiting", format!("{TARGET}/waiting is waits")),
            (
                WASI,
                "queued",
                format!(
                    "the core function channel.new is forbidden: {TARGET}/queued -> {TARGET}/open"
                ),
            ),
        ] {
            let module_bytes = wasm_import(module, name);
            repin_with(&original, &module_bytes, None);
            let pin = pin_of(&module_bytes);
            refused(
                engine,
                &line(format!(
                    "{MODULE} imports ({module:?}, {name:?}): {reason} (import 0 of sha256 {pin})"
                )),
                name,
            );
        }
        // A mapping of a namespace the module never imports.
        repin_with(&original, &no_abi, None);
        refused(
            engine,
            &line(format!(
                "{MODULE} binds the namespace {WASI:?}, which it does not import"
            )),
            "FW3 unused namespace",
        );
        // FW4: an export of the wrong type, and a module with no ABI text.
        repin(&wrong_type, None);
        refused(
            engine,
            &line(format!(
                "{MODULE} exports hwl_fill as [i32] -> [i64], but its header gives [i32 i32] -> [i64]"
            )),
            "FW4 type",
        );
        repin(&no_abi, None);
        refused(
            engine,
            &line(format!("{MODULE} has no ABI text")),
            "FW4 ABI",
        );
    }

    // FW20 checks the typed foreign case and its case-specific fields.
    law.write(
        "wasm_laws/box.wasm",
        fs::read(fixture.join("box.wasm")).unwrap(),
    );
    law.write("wasm_laws/hirsel.hcfg", original.as_str());
    for &engine in ContainedExecution::engines() {
        let (status, output, error) = build(engine);
        assert_eq!(status, Some(0), "FW20 builds\n{output}\n{error}");
        assert!(law.path("image").exists(), "FW20: no image");
        fs::remove_file(law.path("image")).unwrap();
    }
    manifest(original.replace("Contained(", "Native("));
    refused(
        ContainedExecution::engines()[0],
        &|line| line.ends_with(": foreign: unknown field `file`"),
        "FW20 native with contained fields",
    );
    manifest(original.replace("Contained(", "Other("));
    refused(
        ContainedExecution::engines()[0],
        &|line| line.ends_with(": foreign: unexpected data case"),
        "FW20 variant",
    );
    manifest(original.replace("file: \"box.wasm\"", "archives: []"));
    refused(
        ContainedExecution::engines()[0],
        &|line| line.ends_with(": foreign: unknown field `archives`"),
        "FW20 fields",
    );
}

include!("test_run_contained_execution.rs");
