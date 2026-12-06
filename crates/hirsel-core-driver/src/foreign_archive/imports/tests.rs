use crate::code_admission::AdmissionError;
use crate::code_store::ObjectKind;
use crate::foreign_archive::LinkArchives;
use crate::tool_inputs::{LinkEditor, LinkRecipe, SystemInputs};
use hirsel_core_ids::{ContentHash, DefPath, ForeignThread};
use hirsel_core_ir::Identity;
use hirsel_core_ir::decode::DecodeBudget;
use hirsel_core_ir::release_recipe::{
    ForeignCode, ForeignFunction, ForeignLeaf, ForeignTarget, ObjectRef,
};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

fn append_archive(
    bytes: Vec<u8>,
    file: &str,
    system: &[&str],
    runtime: &Path,
    recipe: &LinkRecipe,
) -> Result<(), AdmissionError> {
    let target = &recipe.target;
    let object = ObjectRef {
        hash: ObjectKind::ForeignArchive.hash(&bytes),
        len: bytes.len() as u64,
    };
    let leaf = ForeignLeaf {
        module: DefPath::from_full("ffi_laws@1/native").unwrap(),
        symbols: "hfl_".into(),
        code: ForeignCode::Native {
            thread: ForeignThread::Any,
            targets: vec![ForeignTarget {
                target: target.clone(),
                archive: object,
                system: system.iter().map(|name| (*name).to_owned()).collect(),
            }],
        },
        functions: vec![ForeignFunction {
            identity: Identity::plain(DefPath::from_full("ffi_laws@1/native/touch").unwrap()),
            header: "(core@1/core/Foreign[ffi_laws@1/laws/Laws])->i32".into(),
        }],
    };
    let mut staged = LinkArchives::default();
    staged.admit(
        object,
        &leaf,
        target,
        Some(file),
        &DecodeBudget::fixture().debit(),
        || Ok(bytes),
    )?;
    staged.append_link_inputs(&mut Vec::new(), &[], runtime, recipe)
}

fn link_recipe(target: &str) -> LinkRecipe {
    LinkRecipe {
        system: SystemInputs::for_target(target),
        system_files: Default::default(),
        native_foreign: None,
        schema: 0,
        target: target.into(),
        linker: LinkEditor::named(PathBuf::from("unused"), "ld.lld"),
        args: vec![],
        files: vec![],
        source_files: vec![],
        absent: vec![],
        directories: vec![],
        binaries: vec![],
        identity: ContentHash::default(),
    }
}

#[test]
fn desktop_archives_are_refused_before_the_linker() {
    let fixtures =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../core/front/cases/ffi/admission");
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime.a");
    std::fs::write(&runtime, b"!<arch>\n").unwrap();
    let libc = dir.path().join("libc.a");
    std::fs::copy(fixtures.join("host_libc.a"), &libc).unwrap();
    let stub = |library: &str, symbols: &str| {
        let path = dir.path().join(format!("{library}.tbd"));
        std::fs::write(&path, format!("--- !tapi-tbd\nexports:\n  - targets: [ arm64-macos ]\n    symbols: [ {symbols} ]\n")).unwrap();
        path
    };
    let appkit = stub("AppKit", "'_OBJC_CLASS_$_NSApplication'");
    let objc = stub("objc", "'_objc_msgSend'");
    let linux = "x86_64-unknown-linux-gnu";
    let mac = "aarch64-apple-darwin";
    let link = |target: &str, file: &str, system: &[&str]| {
        let bytes = std::fs::read(fixtures.join(file)).unwrap();
        let mut recipe = link_recipe(target);
        recipe.args.push(libc.to_str().unwrap().into());
        recipe.binaries = vec![appkit.clone(), objc.clone()];
        append_archive(bytes, file, system, &runtime, &recipe)
    };
    for (target, file, system, refusal) in [
        (
            mac,
            "appkit.a",
            &[][..],
            ": member laws.o imports OBJC_CLASS_$_NSApplication of system library AppKit, which its row does not declare",
        ),
        (
            mac,
            "empty.a",
            &["AppKit"][..],
            " declares system library AppKit and imports nothing from it",
        ),
        (
            mac,
            "selector.a",
            &["objc"][..],
            ": member laws.o imports objc_msgSend$description, which no admitted input defines",
        ),
        (
            linux,
            "dlopen.a",
            &[][..],
            ": member laws.o imports dlopen, which no admitted input defines",
        ),
        (
            linux,
            "typed.a",
            &[][..],
            ": member laws.o imports malloc as data object, which the list of glibc gives as function",
        ),
        (
            linux,
            "versioned.a",
            &[][..],
            ": member laws.o imports malloc as GLIBC_999.0, which the list of glibc gives as GLIBC_2.2.5",
        ),
    ] {
        let error = link(target, file, system).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("FFI-3: archive {file} of ffi_laws@1/native for {target}{refusal}")
        );
    }
    link(mac, "appkit.a", &["AppKit"]).unwrap();
    link(linux, "versioned_ok.a", &[]).unwrap();
}

#[test]
fn linux_archives_admit_glibc_math_and_abi_imports_but_refuse_dlsym() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("runtime.a");
    std::fs::write(&runtime, b"!<arch>\n").unwrap();
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let link = |target: &str, archive: &str, imports: &str| {
        std::fs::write(
            dir.path().join("laws.s"),
            format!(
                r#"
.text
.globl hfl_touch
.type hfl_touch,%function
hfl_touch:
    ret
.section .hirsel_abi,"a",%progbits
.ascii "hfl_touch stack () -> i32\n"
.section .note.GNU-stack,"",%progbits
.data
{imports}
"#
            ),
        )
        .unwrap();
        let target_arg = format!("--target={target}");
        for (program, args) in [
            (
                "clang",
                &[target_arg.as_str(), "-c", "laws.s", "-o", "laws.o"][..],
            ),
            ("llvm-ar", &["rcs", archive, "laws.o"][..]),
        ] {
            let result = Command::new(llvm.join(program))
                .current_dir(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{program} for {target}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
        let bytes = std::fs::read(dir.path().join(archive)).unwrap();
        append_archive(bytes, archive, &[], &runtime, &link_recipe(target))
    };
    for (target, base, auxv, tls, eventfd_ver, pipe2_ver) in [
        (
            "x86_64-unknown-linux-gnu",
            "2.2.5",
            "2.16",
            "2.3",
            "2.7",
            "2.9",
        ),
        (
            "aarch64-unknown-linux-gnu",
            "2.17",
            "2.17",
            "2.17",
            "2.17",
            "2.17",
        ),
    ] {
        for refused in [
            "dlsym",
            "_setjmp",
            "longjmp",
            "ceilf",
            "getaddrinfo",
            "open",
            "mprotect",
            "getenv",
            "strcpy",
        ] {
            let archive = format!("{refused}.a");
            let error = link(target, &archive, &format!(".quad {refused}")).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "FFI-3: archive {archive} of ffi_laws@1/native for {target}: member laws.o imports {refused}, which no admitted input defines"
                )
            );
        }
        let mut imports = String::new();
        for (symbol, version) in [
            ("logf", "2.27"),
            ("sqrtf", base),
            ("roundf", base),
            ("llrint", base),
            ("getauxval", auxv),
            ("__tls_get_addr", tls),
            ("eventfd", eventfd_ver),
            ("memfd_create", "2.27"),
            ("pipe", base),
            ("pipe2", pipe2_ver),
        ] {
            writeln!(
                imports,
                ".type {symbol},%function\n.quad {symbol}\n.type pinned_{symbol},%function\n.quad pinned_{symbol}\n.symver pinned_{symbol},{symbol}@GLIBC_{version}"
            )
            .unwrap();
        }
        link(target, "glibc-math-abi.a", &imports).unwrap();
    }
}
