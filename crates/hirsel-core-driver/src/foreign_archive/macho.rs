#[cfg(test)]
mod tests {
    /// FFI-3's Mach-O rows and its import check on Apple targets.
    /// Each expected line is the spec's diagnostic (docs/spec/foreign.md, FFI-3,
    /// "Mach-O members" and "Imports") filled in by hand: the C name without
    /// Mach-O's leading `_`, the feature named as LLVM's `MachO.h` names it.
    /// Bugs: a member admitted for the wrong CPU (arm64e) or a later macOS than
    /// the floor; a load command that loads a library (`LC_LINKER_OPTION`) or an
    /// initializer section passing as an object feature; the `_` of a Mach-O
    /// symbol breaking the definition or prefix rows; and an archive whose
    /// member calls `fsync`, which the libSystem allowlist leaves out, reaching
    /// the linker.
    #[test]
    fn macho_foreign_archives_check_the_mach_o_rows_and_imports() {
        use crate::code_store::ObjectKind;
        use crate::foreign_archive::LinkArchives;
        use crate::tool_inputs::{LinkRecipe, RecipeFile, RecipeStat, Trust};
        use hirsel_code_admission::foreign::SealedArchive;
        use hirsel_core_ids::ContentHash;
        use hirsel_core_ids::DefPath;
        use hirsel_core_ir::Identity;
        use hirsel_core_ir::decode::Debit;
        use hirsel_core_ir::release_recipe::{ForeignFunction, ForeignLeaf, ObjectRef};
        use std::path::PathBuf;
        use std::process::Command;

        let target = "aarch64-apple-darwin";
        let module = DefPath::from_full("ffi_laws@1/native").unwrap();
        let fixture = tempfile::tempdir().unwrap();
        let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
        let abi = r#"
int hfl_touch(void) { return 0; }
__attribute__((used, section("__TEXT,__hirsel_abi")))
static const char abi[sizeof("hfl_touch stack () -> i32\n") - 1] = "hfl_touch stack () -> i32\n";
"#;
        let run = |command: &mut Command| {
            let output = command.current_dir(fixture.path()).output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        // One member, laws.o, compiled for `triple` from `source`.
        let compile = |triple: &str, source: &str| {
            std::fs::write(fixture.path().join("laws.c"), source).unwrap();
            let _ = std::fs::remove_file(fixture.path().join("laws.a"));
            run(Command::new(llvm.join("clang"))
                .arg(format!("--target={triple}"))
                .args(["-std=c11", "-O2", "-c", "laws.c", "-o", "laws.o"]));
            run(Command::new(llvm.join("llvm-ar")).args([
                "--format=darwin",
                "rcs",
                "laws.a",
                "laws.o",
            ]));
            let bytes = std::fs::read(fixture.path().join("laws.a")).unwrap();
            let object = ObjectRef {
                hash: ObjectKind::ForeignArchive.hash(&bytes),
                len: bytes.len() as u64,
            };
            (bytes, object)
        };
        let build = |triple: &str, extra: &str| compile(triple, &format!("{abi}{extra}"));
        let leaf = ForeignLeaf {
            module: module.clone(),
            symbols: "hfl_".into(),
            code: hirsel_core_ir::release_recipe::ForeignCode::Native {
                thread: hirsel_core_ids::ForeignThread::Any,
                targets: vec![],
            },
            functions: vec![ForeignFunction {
                identity: Identity::plain(DefPath::from_full("ffi_laws@1/native/touch").unwrap()),
                header: "(core@1/core/Foreign[ffi_laws@1/laws/Laws])->i32".into(),
            }],
        };
        // The class and metaclass match the module prefix, so it is the metadata
        // check that keeps Objective-C's +load from entering archive code.
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../core/front/cases/ffi/admission/load.a");
        let bytes = std::fs::read(source).unwrap();
        let object = ObjectRef {
            hash: ObjectKind::ForeignArchive.hash(&bytes),
            len: bytes.len() as u64,
        };
        let mut class = leaf.clone();
        class.symbols = "OBJC_".into();
        let archive = SealedArchive::open(
            bytes,
            object,
            &module,
            target,
            Some("load.a"),
            &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
        )
        .unwrap();
        assert_eq!(
            archive
                .check_headers(object, &class, target, Some("load.a"))
                .unwrap_err()
                .to_string(),
            "FFI-3: archive load.a of ffi_laws@1/native for aarch64-apple-darwin: member laws.o has section __DATA,__objc_classlist, which defines Objective-C metadata, which is not an admitted object feature",
        );
        let prefix_for = |target: &str, object: ObjectRef| {
            format!(
                "FFI-3: archive object {} of ffi_laws@1/native for {target}",
                object.hash
            )
        };
        let prefix = |object| prefix_for(target, object);
        let admit_for = |target: &str, (bytes, object): (Vec<u8>, ObjectRef)| {
            SealedArchive::open(
                bytes,
                object,
                &module,
                target,
                None,
                &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
            )
            .and_then(|archive| archive.check_headers(object, &leaf, target, None))
            .map_err(|error| error.to_string())
        };
        let admit = |built| admit_for(target, built);
        use hirsel_core_layout::Target;
        for (target, other, earlier) in [
            (
                Target::Aarch64Ios,
                Target::Aarch64IosSim,
                "arm64-apple-ios17.0",
            ),
            (
                Target::Aarch64IosSim,
                Target::Aarch64Ios,
                "arm64-apple-ios17.0-simulator",
            ),
        ] {
            let triple = target.triple();
            let apple = target.apple().unwrap();
            let later = apple
                .llvm_triple
                .replacen(apple.floor, &format!("{}.1", apple.floor), 1);
            admit_for(triple, build(apple.llvm_triple, "")).unwrap();
            admit_for(triple, build(earlier, "")).unwrap();
            for rejected in [other.llvm_triple(), &later] {
                let archive = build(rejected, "");
                let expected = format!(
                    "{}: member laws.o is not a relocatable object for {triple}",
                    prefix_for(triple, archive.1),
                );
                assert_eq!(
                    admit_for(triple, archive).unwrap_err(),
                    expected,
                    "{rejected}"
                );
            }
        }
        let apple = Target::Aarch64Darwin.apple().unwrap();
        let arm64 = apple.llvm_triple;
        let arm64e = arm64.replacen("arm64", "arm64e", 1);
        let x86 = arm64.replacen("arm64", "x86_64", 1);
        let later = format!("{arm64}.1");
        admit(build(arm64, "")).unwrap();
        for (triple, extra, feature) in [
            (arm64e.as_str(), "", None),
            (later.as_str(), "", None),
            (x86.as_str(), "", None),
            (
                arm64,
                "__asm__(\".linker_option \\\"-lz\\\"\");\n",
                Some("load command LC_LINKER_OPTION"),
            ),
            (
                arm64,
                "static volatile int flag;\n\
                 __attribute__((constructor)) static void initialize(void) { flag = 1; }\n",
                Some("section __DATA,__mod_init_func of type S_MOD_INIT_FUNC_POINTERS"),
            ),
            (
                arm64,
                "__asm__(\".text\\n.globl _hfl_pick\\n.symbol_resolver _hfl_pick\\n_hfl_pick: ret\\n\");\n",
                Some("symbol resolver hfl_pick"),
            ),
            (
                arm64,
                "__asm__(\".section __LLVM,__bitcode\\n.byte 0\\n\");\n",
                Some("section __LLVM,__bitcode of type S_REGULAR"),
            ),
        ] {
            let built = build(triple, extra);
            let object = built.1;
            let expected = match feature {
                None => format!(
                    "{}: member laws.o is not a relocatable object for {target}",
                    prefix(object)
                ),
                Some(feature) => format!(
                    "{}: member laws.o has {feature}, which is not an admitted object feature",
                    prefix(object)
                ),
            };
            assert_eq!(admit(built).unwrap_err(), expected, "{triple} {extra}");
        }
        let built = build(arm64, "int other(void) { return 1; }\n");
        let object = built.1;
        assert_eq!(
            admit(built).unwrap_err(),
            format!(
                "{}: member laws.o defines other, which does not start with the prefix hfl_",
                prefix(object)
            )
        );
        let common = build(arm64, "__asm__(\".comm _counter,4,2\");\n");
        let error = admit(common).unwrap_err();
        assert!(
            error.contains("defines counter") && error.contains("-fno-common"),
            "{error}"
        );
        // ABI text in a section other than __TEXT,__hirsel_abi is no ABI text.
        let built = compile(
            arm64,
            "int hfl_touch(void) { return 0; }\n\
             __attribute__((used, section(\"__DATA,__hirsel_abi\")))\n\
             static const char abi[sizeof(\"hfl_touch stack () -> i32\\n\") - 1] = \"hfl_touch stack () -> i32\\n\";\n",
        );
        let object = built.1;
        assert_eq!(
            admit(built).unwrap_err(),
            format!("{} has no ABI text", prefix(object))
        );

        // Imports: the recipe's text stub is the only system library.
        let stub = fixture.path().join("libSystem.tbd");
        let tbd_target = format!("arm64-{}", apple.platform_version_name);
        std::fs::write(
            &stub,
            format!(
                "--- !tapi-tbd\ntbd-version: 4\ntargets: [ {tbd_target} ]\n\
             install-name: '/usr/lib/libSystem.B.dylib'\ncurrent-version: 1\nexports:\n  \
             - targets: [ {tbd_target} ]\n    symbols: [ '_fcntl' ]\n\
             undefineds:\n  - targets: [ {tbd_target} ]\n    symbols: [ '_fsync' ]\n...\n"
            ),
        )
        .unwrap();
        let runtime = fixture.path().join("runtime.o");
        std::fs::write(fixture.path().join("runtime.c"), "int hirsel_runtime;\n").unwrap();
        run(Command::new(llvm.join("clang"))
            .arg(format!("--target={arm64}"))
            .args(["-c", "runtime.c", "-o", "runtime.o"]));
        let recorded = |path: &std::path::Path| RecipeFile {
            path: path.to_owned(),
            content: ContentHash::default(),
            stat: RecipeStat {
                dev: 0,
                ino: 0,
                len: 0,
                mode: 0,
                mtime: 0,
                mtime_nsec: 0,
                ctime: 0,
                ctime_nsec: 0,
            },
            trust: Trust::Settled,
        };
        let plan = LinkRecipe {
            native_foreign: None,
            schema: 0,
            target: target.into(),
            linker: crate::tool_inputs::LinkEditor::named(llvm.join("ld.lld"), "ld64.lld"),
            args: vec![],
            files: vec![recorded(&llvm.join("ld.lld")), recorded(&stub)],
            source_files: vec![],
            absent: vec![],
            directories: vec![],
            binaries: vec![stub.clone()],
            system: crate::tool_inputs::SystemInputs::for_target(target),
            system_files: Default::default(),
            identity: ContentHash::default(),
        };
        let link = |extra: &str| {
            let (bytes, object) = build(arm64, extra);
            let mut staged = LinkArchives::default();
            staged
                .admit(
                    object,
                    &leaf,
                    target,
                    Some("laws.a"),
                    &hirsel_core_ir::decode::DecodeBudget::fixture().debit(),
                    || Ok(bytes),
                )
                .unwrap();
            let mut inputs = vec![];
            staged
                .append_link_inputs(&mut inputs, &[], &runtime, &plan)
                .map_err(|error| error.to_string())
        };
        link("extern int fcntl(int, int, ...);\nint hfl_sync(int fd) { return fcntl(fd, 51); }\n")
            .unwrap();
        assert_eq!(
            link("extern int fsync(int);\nint hfl_sync(int fd) { return fsync(fd); }\n")
                .unwrap_err(),
            format!(
                "FFI-3: archive laws.a of ffi_laws@1/native for {target}: member laws.o imports fsync, which no admitted input defines"
            )
        );
    }
}
