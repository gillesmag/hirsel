//! One multicall executable, selected through each native link route.
use super::*;
use hirsel_core_layout::Arch;
use object::{Object as _, ObjectKind};
use std::os::unix::fs::symlink;

#[test]
fn image_unit_near_extended_section_numbering_links() {
    use object::write::{Object, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, SectionKind, SymbolFlags, SymbolKind, SymbolScope,
    };

    let work = tempfile::tempdir().unwrap();
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap());
    let linker = LinkEditor::installed(llvm.join("bin/ld.lld"), ObjectFormat::Elf);
    let store = Store::cas(&work.path().join("units")).unwrap();
    // The frozen Registry law had 65,275 output sections. Just below SHN_LORESERVE,
    // lld's section estimate before pruning can exceed the actual output count.
    let mut object = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
    for index in 0..65_269 {
        let text = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
        object.append_section_data(text, &[0xc3], 1);
        if index == 0 {
            object.add_symbol(Symbol {
                name: b"_start".to_vec(),
                value: 0,
                size: 1,
                kind: SymbolKind::Text,
                scope: SymbolScope::Linkage,
                weak: false,
                section: SymbolSection::Section(text),
                flags: SymbolFlags::None,
            });
        }
    }
    let member = object.write().unwrap().into();
    let bundle = crate::native::link_input::Bundle::of(&[member], ObjectFormat::Elf).unwrap();
    let (_, bytes) =
        crate::image_unit::prelink(&store, ContentHash([0; 32]), &linker, &bundle).unwrap();
    let unit = work.path().join("unit.o");
    std::fs::write(&unit, bytes).unwrap();
    crate::native::command(
        linker
            .command()
            .arg("--gc-sections")
            .arg(unit)
            .arg("-o")
            .arg(work.path().join("image")),
    )
    .unwrap();
}

#[test]
fn multicall_editor_links_cold_and_warm_recipes() {
    match crate::host::HOST_TARGET.object_format() {
        ObjectFormat::Elf => {}
        ObjectFormat::MachO => return,
    }
    let work = tempfile::tempdir().unwrap();
    let root = work.path();
    let llvm = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let kit = PathBuf::from(std::env::var_os("HIRSEL_LINK_KIT").unwrap());
    // Like the distribution's multicall binary, the resolved name is "lld".
    let lld = root.join("lld");
    std::fs::copy(llvm.join("ld.lld"), &lld).unwrap();
    let source = root.join("main.c");
    std::fs::write(&source, "int main(void) { return 0; }\n").unwrap();
    let runtime = root.join("runtime.a");
    std::fs::write(&runtime, b"!<arch>\n").unwrap();
    let supports = root.join("support");
    std::fs::create_dir(&supports).unwrap();
    for name in ["gcc_s", "pthread", "dl", "m", "rt", "util"] {
        std::fs::write(supports.join(format!("lib{name}.a")), b"!<arch>\n").unwrap();
    }
    let units = Store::cas(&root.join("units")).unwrap();

    for target in [
        Target::X86_64Linux,
        Target::Aarch64Linux,
        Target::Aarch64Darwin,
    ] {
        let triple = target.triple();
        let target_root = root.join(triple);
        std::fs::create_dir(&target_root).unwrap();
        let object = target_root.join("main.o");
        crate::native::command(
            Command::new(llvm.join("clang"))
                .arg(format!("--target={}", target.llvm_triple()))
                .args(["-fPIC", "-c"])
                .arg(&source)
                .arg("-o")
                .arg(&object),
        )
        .unwrap();
        let format = target.object_format();
        let elf = match format {
            ObjectFormat::Elf => true,
            ObjectFormat::MachO => false,
        };
        let (editor, expected_format, flags) = match format {
            ObjectFormat::Elf => {
                let machine = match target.arch() {
                    Arch::X86_64 => "elf_x86_64",
                    Arch::Aarch64 => "aarch64linux",
                };
                (
                    "ld.lld",
                    object::BinaryFormat::Elf,
                    format!(
                        r#""-m" "{machine}" "-pie" "-e" "main" "-L{}""#,
                        supports.display()
                    ),
                )
            }
            ObjectFormat::MachO => {
                let stubs = kit.join(triple);
                let frameworks = target_root.join("Frameworks");
                for name in ["CoreFoundation", "Security"] {
                    let framework = frameworks.join(format!("{name}.framework"));
                    std::fs::create_dir_all(&framework).unwrap();
                    symlink(
                        stubs.join(format!("{name}.tbd")),
                        framework.join(format!("{name}.tbd")),
                    )
                    .unwrap();
                }
                (
                    "ld64.lld",
                    object::BinaryFormat::MachO,
                    format!(
                        r#""-arch" "arm64" "-platform_version" "macos" "14.0" "14.0" "-L{}" "-F{}" "-lSystem""#,
                        stubs.display(),
                        frameworks.display(),
                    ),
                )
            }
        };
        let expected_arch = match target.arch() {
            Arch::X86_64 => object::Architecture::X86_64,
            Arch::Aarch64 => object::Architecture::Aarch64,
        };
        let link = |recipe: &LinkRecipe, output: &Path, runtime: Option<&Path>| {
            let mut input = object.clone();
            if elf {
                let member = std::fs::read(&object).unwrap().into();
                let bundle = crate::native::link_input::Bundle::of(&[member], format).unwrap();
                let key = crate::image_unit::key(recipe.identity, recipe, triple, &[]).unwrap();
                let (_, bytes) =
                    crate::image_unit::prelink(&units, key, &recipe.linker, &bundle).unwrap();
                assert_eq!(
                    object::File::parse(bytes.as_slice()).unwrap().kind(),
                    ObjectKind::Relocatable
                );
                input = output.with_extension("o");
                std::fs::write(&input, bytes).unwrap();
            }
            let inputs: Vec<_> = std::iter::once(input)
                .chain(runtime.map(Path::to_owned))
                .collect();
            crate::native::direct_link(recipe, &inputs, None, output, false, false, false).unwrap();
            let bytes = std::fs::read(output).unwrap();
            let image = object::File::parse(bytes.as_slice()).unwrap();
            assert_eq!(image.format(), expected_format);
            assert_eq!(image.architecture(), expected_arch);
            assert_eq!(
                image.kind(),
                match format {
                    ObjectFormat::Elf => ObjectKind::Dynamic,
                    ObjectFormat::MachO => ObjectKind::Executable,
                }
            );
        };

        for (route, alias) in [
            ("explicit", false),
            ("explicit", true),
            ("adjacent", false),
            ("adjacent", true),
            ("path", false),
            ("path", true),
        ] {
            let dir = target_root.join(format!("{route}-alias-{alias}"));
            let cc = dir.join("bin/cc");
            let search_dir = dir.join("search");
            let editor_dir = match route {
                "adjacent" => cc.parent().unwrap(),
                "path" => &search_dir,
                _ => &dir,
            };
            std::fs::create_dir_all(cc.parent().unwrap()).unwrap();
            std::fs::create_dir_all(&search_dir).unwrap();
            let selected = editor_dir.join(editor);
            if alias {
                symlink(&lld, &selected).unwrap();
            } else {
                std::fs::copy(&lld, &selected).unwrap();
            }
            let mut select = match route {
                "explicit" => format!("selected='{}'", selected.display()),
                "adjacent" => format!("selected=\"${{0%/*}}/{editor}\""),
                _ => format!(
                    "selected=\"${{0%/*}}/{editor}\"\n[ -x \"$selected\" ] || selected=$(command -v {editor})"
                ),
            };
            select.push_str("\ninvocation=$selected");
            let choice = dir.join("flavor");
            if route == "path" && alias && elf {
                select.push_str(&format!(
                    "\nif [ -f '{0}' ]; then\n  read -r name < '{0}'\n  selected=$(command -v \"$name\")\n  invocation=/gcc/collect2\nfi",
                    choice.display(),
                ));
            }
            let runs = dir.join("captures");
            crate::executable::write(
                &cc,
                format!(
                    "#!/bin/sh\n{select}\ncase \"$1\" in -print-prog-name=*) printf '%s\\n' \"$selected\"; exit 0;; esac\n\
                     echo run >> '{}'\n\
                     printf '\"%s\" %s \"%s\"\\n' \"$invocation\" '{flags}' '{}' >&2\n",
                    runs.display(), dir.join("synthetic.o").display(),
                )
                .as_bytes(),
                0o755,
            )
            .unwrap();
            let search = std::env::join_paths([&search_dir]).unwrap();
            let capture = || capture_link_recipe(&cc, triple, false, &search).unwrap();
            let cold = capture();
            link(&cold, &dir.join("cold"), None);
            let warm = capture();
            link(&warm, &dir.join("warm"), None);
            assert_eq!(cold.identity, warm.identity);
            assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
            if route == "path" && alias && elf {
                symlink(&lld, search_dir.join("wasm-ld")).unwrap();
                std::fs::write(&choice, "wasm-ld\n").unwrap();
                let other = capture_link_recipe(&cc, triple, true, &search).unwrap();
                assert_eq!(other.linker.path, cold.linker.path);
                assert_eq!(other.args, cold.args);
                assert_ne!(other.identity, cold.identity);
                assert_eq!(capture().identity, other.identity);
                let refused = crate::native::direct_link(
                    &other,
                    std::slice::from_ref(&object),
                    None,
                    &dir.join("wrong-format"),
                    false,
                    false,
                    false,
                );
                assert!(
                    matches!(refused, Err(crate::native::NativeStop::Link(_))),
                    "{refused:?}"
                );
                std::fs::remove_file(choice).unwrap();
                capture_link_recipe(&cc, triple, true, &search).unwrap();
            }
            if route == "path" && alias {
                let replacement = dir.join("replacement");
                let mut edited = std::fs::read(&lld).unwrap();
                edited.push(0);
                crate::executable::write(&replacement, &edited, 0o755).unwrap();
                std::fs::remove_file(&selected).unwrap();
                symlink(&replacement, &selected).unwrap();
                let changed = capture();
                assert_ne!(changed.identity, warm.identity);
                link(&changed, &dir.join("changed"), None);
                symlink(&lld, cc.with_file_name(editor)).unwrap();
                let adjacent = capture();
                assert_eq!(adjacent.identity, cold.identity);
                link(&adjacent, &dir.join("now-adjacent"), None);
            }
        }

        let prefix = target_root.join("install");
        let recipe =
            install_recipe(&kit, &std::fs::read(&lld).unwrap(), &llvm, triple, &prefix).unwrap();
        // The installed static Linux recipe gets compiler builtins from the runtime.
        let installed_runtime = match target {
            Target::X86_64Linux => Some("HIRSEL_CORE_RT_ARCHIVE"),
            Target::Aarch64Linux => Some("HIRSEL_LINK_TEST_AARCH64_RUNTIME"),
            Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => None,
        }
        .map(|input| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(std::env::var_os(input).unwrap())
                .canonicalize()
                .unwrap()
        });
        let installed_linker = prefix.join(INSTALLED_LINKER);
        for alias in [false, true] {
            if alias {
                let real = installed_linker.with_file_name("lld");
                std::fs::rename(&installed_linker, &real).unwrap();
                symlink(real, &installed_linker).unwrap();
            }
            let before = installed_toolchain(&prefix.join(&recipe), triple, &runtime)
                .unwrap()
                .1;
            let after = installed_toolchain(&prefix.join(&recipe), triple, &runtime)
                .unwrap()
                .1;
            assert_eq!(before.identity, after.identity);
            link(&before, &prefix.join("cold"), installed_runtime.as_deref());
            link(&after, &prefix.join("warm"), installed_runtime.as_deref());
        }
        let other = match format {
            ObjectFormat::Elf => Target::Aarch64Darwin,
            ObjectFormat::MachO => Target::Aarch64Linux,
        };
        assert!(installed_toolchain(&prefix.join(&recipe), other.triple(), &runtime).is_err());
    }
}
