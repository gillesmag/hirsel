use crate::code_store::ObjectKind;
use crate::foreign_archive::LinkArchives;
use crate::tool_inputs::{LinkEditor, LinkRecipe, SystemInputs};
use hirsel_core_ids::{ContentHash, DefPath, ForeignThread};
use hirsel_core_ir::Identity;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::release_recipe::{
    ForeignCode, ForeignFunction, ForeignLeaf, ForeignTarget, ObjectRef,
};
use std::path::PathBuf;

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
                    target: target.into(),
                    archive: object,
                    system: system.iter().map(|name| (*name).to_owned()).collect(),
                }],
            },
            functions: vec![ForeignFunction {
                identity: Identity::plain(DefPath::from_full("ffi_laws@1/native/touch").unwrap()),
                header: "(core@1/core/Foreign[ffi_laws@1/laws/Laws])->i32".into(),
            }],
        };
        let recipe = LinkRecipe {
            system: SystemInputs::for_target(target),
            system_files: Default::default(),
            native_foreign: None,
            schema: 0,
            target: target.into(),
            linker: LinkEditor::named(PathBuf::from("unused"), "ld.lld"),
            args: vec![libc.to_str().unwrap().into()],
            files: vec![],
            source_files: vec![],
            absent: vec![],
            directories: vec![],
            binaries: vec![appkit.clone(), objc.clone()],
            identity: ContentHash::default(),
        };
        let mut staged = LinkArchives::default();
        staged.admit(
            object,
            &leaf,
            target,
            Some(file),
            &Debit::unlimited(),
            || Ok(bytes),
        )?;
        staged.append_link_inputs(&mut Vec::new(), &[], &runtime, &recipe)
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
