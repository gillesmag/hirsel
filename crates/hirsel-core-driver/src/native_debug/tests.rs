mod darwin;
mod elf_cut;
mod macho_cut;

#[test]
fn interrupted_link_slots_are_swept() {
    use super::detached::{NativeImage, slots};
    use hirsel_core_ids::ContentHash;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    fn pause_at_step(step: &str, _: &std::path::Path) {
        if std::env::var("HIRSEL_LINK_CRASH_STEP").as_deref() == Ok(step) {
            // Libtest may have printed the test name without a newline.
            println!("\nstaged link {step}");
            std::io::stdout().flush().unwrap();
            std::io::stdin().read_exact(&mut [0]).unwrap();
        }
    }

    let keep = |store: &crate::store::Store, key| {
        let mut image = NativeImage::new(vec![0x7f, key].into(), vec![key], 0);
        slots::keep(Some(store), ContentHash::of_bytes(&[key]), &mut image).unwrap();
    };
    if let Some(root) = std::env::var_os("HIRSEL_LINK_CRASH_STORE") {
        let store = crate::store::Store::cas(root.as_ref()).unwrap();
        slots::STEP.set(Some(pause_at_step));
        let key = if std::env::var("HIRSEL_LINK_CRASH_STEP").unwrap() == "retired" {
            0 // Replace an existing slot, exercising the old-image rename.
        } else {
            slots::CAPACITY as u8
        };
        keep(&store, key);
        panic!("writer did not stop at the selected step");
    }

    for step in [
        "record",
        "image",
        "debug",
        "retired",
        "evicted",
        "published",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let store = crate::store::Store::cas(&root).unwrap();
        for key in 0..slots::CAPACITY as u8 {
            keep(&store, key);
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native_debug::tests::interrupted_link_slots_are_swept",
                "--nocapture",
            ])
            .env("HIRSEL_LINK_CRASH_STORE", &root)
            .env("HIRSEL_LINK_CRASH_STEP", step)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reached = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .any(|line| line.unwrap() == format!("staged link {step}"));
        if reached {
            child.kill().unwrap();
        }
        assert!(!child.wait().unwrap().success() && reached, "{step}");
        assert_eq!(std::fs::read_dir(root.join("tmp")).unwrap().count(), 1);
        let _reopened = crate::store::Store::cas(&root).unwrap();
        assert_eq!(std::fs::read_dir(root.join("tmp")).unwrap().count(), 0);
        let names: Vec<_> = std::fs::read_dir(slots::root(&root))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(names.len() <= slots::CAPACITY, "{step}: {names:?}");
        assert!(
            names
                .iter()
                .all(|name| !name.as_encoded_bytes().starts_with(b".")),
            "{step}"
        );
    }
}

#[test]
fn opening_the_store_keeps_a_live_link_stage() {
    use super::detached::{NativeImage, slots};
    use hirsel_core_ids::ContentHash;

    let dir = tempfile::tempdir().unwrap();
    let store = crate::store::Store::cas(&dir.path().join("store")).unwrap();
    slots::STEP.set(Some(|step, staged| {
        if step == "image" {
            let store =
                crate::store::Store::cas(staged.parent().unwrap().parent().unwrap()).unwrap();
            assert!(staged.starts_with(store.root().join("tmp")));
            assert!(staged.join("new/image").is_file());
        }
    }));
    let key = ContentHash::of_bytes(b"link");
    let mut image = NativeImage::new(b"linked image".to_vec().into(), b"debug".to_vec(), 0);
    slots::keep(Some(&store), key, &mut image).unwrap();
    slots::STEP.set(None);
    let loaded = slots::load(store.root(), key).unwrap().unwrap();
    assert_eq!(loaded.bytes, image.bytes);
    assert_eq!(loaded.debug, image.debug);
}

#[test]
fn native_symbol_tiers_follow_the_elf_identity() {
    use super::{detached::NativeImage, positions::bind_detached};
    use hirsel_core_ir::source::*;
    use hirsel_native_link::native_debug::{SymbolSource, resolve_symbols, source_positions};
    use object::{Object as _, ObjectSection as _};
    use std::{fs, path::PathBuf, process::Command};

    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let source = root.join("main.s");
    let object = root.join("main.o");
    let image = root.join("main");
    fs::write(
        &source,
        "\
        .text\n.globl start\n.type start, %function\n.globl __hirsel_debug_test\n\
        start:\n__hirsel_debug_test:\nret\n.size start, .-start\n",
    )
    .unwrap();
    assert!(
        Command::new(bin.join("clang"))
            .args(["--target=x86_64-unknown-linux-gnu", "-c"])
            .arg(&source)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap()
            .success()
    );
    let map = SourceMap {
        files: vec![SourceFile {
            path: "app@1/main.hirsel".into(),
            digest: hirsel_core_ids::ContentHash([0; 32]),
            text: "\n x".into(),
        }],
        items: [(
            hirsel_core_ids::DefPath::from_full("app@1/main/main").unwrap(),
            ItemSource {
                file: 0,
                file_offset: 0,
            },
        )]
        .into(),
        ..Default::default()
    };
    let debug = NativeDebug {
        items: map.items.keys().cloned().collect(),
        sections: vec![CodeSection {
            symbol: "__hirsel_debug_test".into(),
            size: 1,
        }],
        sequences: vec![LineSequence {
            range: CodeRange {
                section: 0,
                begin: 0,
                end: 1,
            },
            rows: vec![LineRow {
                offset: 0,
                source: Some(NativeLocation { item: 0, start: 2 }),
            }],
        }],
        ..Default::default()
    };
    let mut old_debug = None;
    for style in ["--build-id=0x123456", "--build-id=none"] {
        assert!(
            Command::new(bin.join("ld.lld"))
                .arg(style)
                .args(["-e", "start", "-o"])
                .arg(&image)
                .arg(&object)
                .status()
                .unwrap()
                .success()
        );
        let bytes = fs::read(&image).unwrap();
        let elf = object::File::parse(bytes.as_slice()).unwrap();
        assert!(
            elf.sections()
                .all(|s| !s.name().unwrap().starts_with(".debug"))
        );
        let explicit = root.join("saved.debug");
        if let Some(previous) = &old_debug {
            fs::write(&explicit, previous).unwrap();
            assert_eq!(
                resolve_symbols(&image, &bytes, Some(&explicit))
                    .unwrap()
                    .tier(),
                "symtab_only"
            );
        }
        let debug = bind_detached(
            [&std::sync::Arc::new(debug.clone())],
            &map,
            None,
            &[],
            &[],
            &bytes,
        )
        .unwrap();
        let binary = NativeImage::new(bytes.into(), debug, 0);
        binary.deliver(&image).unwrap();
        let SymbolSource::DetachedDwarf(rows) =
            resolve_symbols(&image, &binary.bytes, None).unwrap()
        else {
            panic!("missing side product for {style}")
        };
        assert_eq!(
            source_positions(&rows).unwrap(),
            [("/hirsel-source/app@1/main.hirsel".into(), 2, 2)]
        );
        if style.ends_with("123456") {
            assert_eq!(
                fs::read(root.join(".build-id/12/3456.debug")).unwrap(),
                rows
            );
        }
        old_debug = Some(rows);
    }
    let stripped = root.join("stripped");
    assert!(
        Command::new(bin.join("llvm-objcopy"))
            .arg("--strip-all")
            .arg(&image)
            .arg(&stripped)
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        resolve_symbols(&stripped, &fs::read(&stripped).unwrap(), None)
            .unwrap()
            .tier(),
        "offsets_only"
    );
}

#[test]
fn llvm_unwind_covers_live_whole_split_and_reused_code() {
    use gimli::{BaseAddresses, CieOrFde, EhFrame, LittleEndian, UnwindSection as _};
    use hirsel_core_ids::ContentHash;
    use hirsel_core_layout::Target;
    use hirsel_llvm_lazy::{Held, Lend, Unit, core, emit_program_parts};
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    #[derive(Default)]
    struct Parts {
        keys: BTreeMap<String, (String, [u8; 32])>,
        reuse: bool,
    }
    impl Held for Parts {
        fn part(&mut self, name: &str, machine: &str, ir: &[u8; 32]) -> bool {
            if self.reuse {
                self.keys[name] == (machine.into(), *ir)
            } else {
                self.keys.insert(name.into(), (machine.into(), *ir));
                false
            }
        }

        fn tail(&mut self, _: &[u8], _: &[u8; 32]) -> Option<Vec<u8>> {
            None
        }

        fn keep_tail(&mut self, _: &[u8], _: &[u8; 32], _: &[u8], _: &[u8]) {}
    }

    let linker = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin/ld.lld");
    let dir = tempfile::tempdir().unwrap();
    for (target, return_register) in [(Target::X86_64Linux, 16), (Target::Aarch64Linux, 30)] {
        for (section, jobs, expected_parts) in match target {
            Target::X86_64Linux => &[("", 0, 3), ("", 2, 3), ("section \".text.start\"", 0, 1)][..],
            Target::Aarch64Linux => &[("", 0, 1)][..],
            Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => {
                panic!("no ELF link for {}", target.triple())
            }
        }
        .iter()
        .copied()
        {
            let ir = format!(
                "define i64 @hirsel_entry(ptr %p) {section} {{
                    %v = call i64 @hirsel_live(ptr %p)
                    ret i64 %v
                }}
                define i64 @hirsel_live(ptr %p) noinline {{
                    %v = load volatile i64, ptr %p
                    ret i64 %v
                }}
                define i64 @hirsel_dead() {{ ret i64 7 }}"
            );
            let exports = [
                "hirsel_entry".into(),
                "hirsel_live".into(),
                "hirsel_dead".into(),
            ];
            let mut parts = Parts::default();
            let emit = |held: &mut Parts| {
                emit_program_parts(&[Unit::Text(&ir)], &exports, target, jobs, held, Lend::None)
                    .unwrap()
            };
            let cold = emit(&mut parts);
            assert_eq!(cold.parts.len(), expected_parts);
            let names = cold
                .parts
                .iter()
                .map(|p| (p.name.as_str(), ContentHash::of_bytes(p.name.as_bytes())))
                .collect::<Vec<_>>();
            let objects = match cold.objects.as_slice() {
                [whole] => core::split_native_object(whole, &names, false, None).unwrap(),
                objects => objects
                    .iter()
                    .zip(&names)
                    .flat_map(|(bytes, name)| {
                        core::split_native_object(bytes, std::slice::from_ref(name), false, None)
                            .unwrap()
                    })
                    .collect(),
            };
            let paths = objects
                .iter()
                .enumerate()
                .map(|(i, object)| {
                    let path = dir.path().join(format!("part{i}.o"));
                    std::fs::write(&path, &object.bytes).unwrap();
                    path
                })
                .collect::<Vec<_>>();
            parts.reuse = true;
            let warm = emit(&mut parts);
            assert_eq!(warm.parts.len(), expected_parts);
            assert!(warm.parts.iter().all(|p| p.reused));
            assert!(warm.objects.is_empty());

            let image = dir.path().join("image");
            let link = std::process::Command::new(&linker)
                .args(["--gc-sections", "-e", "hirsel_entry", "-o"])
                .arg(&image)
                .args(&paths)
                .output()
                .unwrap();
            assert!(
                link.status.success(),
                "{}",
                String::from_utf8_lossy(&link.stderr)
            );
            let bytes = std::fs::read(image).unwrap();
            let elf = object::File::parse(bytes.as_slice()).unwrap();
            let frame = elf.section_by_name(".eh_frame").unwrap();
            let bases = BaseAddresses::default().set_eh_frame(frame.address());
            let eh = EhFrame::new(frame.data().unwrap(), LittleEndian);
            let mut records = eh.entries(&bases);
            let mut ranges = Vec::new();
            while let Some(record) = records.next().unwrap() {
                if let CieOrFde::Fde(fde) = record {
                    let fde = fde.parse(EhFrame::cie_from_offset).unwrap();
                    assert_eq!(fde.cie().return_address_register().0, return_register);
                    ranges.push((fde.initial_address(), fde.len()));
                }
            }
            assert!(elf.symbol_by_name("hirsel_dead").is_none());
            assert_eq!(ranges.len(), 2, "GC kept an FDE for dead code");
            for name in ["hirsel_entry", "hirsel_live"] {
                let symbol = elf.symbol_by_name(name).unwrap();
                assert!(
                    ranges.contains(&(symbol.address(), symbol.size())),
                    "missing FDE for {target:?} {name}"
                );
            }
        }
    }
    // Mach-O: LLVM gives each function a compact unwind entry of its own
    // (§5.4), never a DWARF-mode one, in an image the driver links.
    let ir = "define i64 @hirsel_entry(ptr %p) {
                %v = call i64 @hirsel_live(ptr %p)
                ret i64 %v
            }
            define i64 @hirsel_live(ptr %p) noinline {
                %v = load volatile i64, ptr %p
                ret i64 %v
            }
            define i64 @hirsel_dead() { ret i64 7 }";
    let exports = [
        "hirsel_entry".into(),
        "hirsel_live".into(),
        "hirsel_dead".into(),
    ];
    let emitted = emit_program_parts(
        &[Unit::Text(ir)],
        &exports,
        Target::Aarch64Darwin,
        0,
        &mut Parts::default(),
        Lend::None,
    )
    .unwrap();
    let objects = emitted
        .objects
        .iter()
        .flat_map(|whole| {
            core::split_native_object(whole, &[("", ContentHash::of_bytes(b"whole"))], false, None)
                .unwrap()
        })
        .map(|object| object.bytes.into())
        .collect();
    let image = dir.path().join("darwin");
    link_macho(&linker, objects, "_hirsel_entry", &image, true);
    let bytes = std::fs::read(&image).unwrap();
    macho_structure(&bytes);
    let macho = object::File::parse(bytes.as_slice()).unwrap();
    assert!(macho.symbol_by_name("_hirsel_dead").is_none());
    let (entries, dump) = compact_unwind(linker.parent().unwrap(), &image);
    let text = macho
        .segments()
        .find(|segment| object::ObjectSegment::name(segment) == Ok(Some("__TEXT")))
        .map(|segment| object::ObjectSegment::address(&segment))
        .unwrap();
    for name in ["_hirsel_entry", "_hirsel_live"] {
        let offset = macho.symbol_by_name(name).unwrap().address() - text;
        // The entry covering a function is the last one at or before it:
        // ld64 folds a run of functions with one encoding into its first.
        let (_, encoding) = entries.range(..=offset).next_back().unwrap();
        // UNWIND_ARM64_MODE_FRAMELESS or _FRAME (compact_unwind_encoding.h).
        let mode = encoding & 0x0f00_0000;
        assert!(
            [0x0200_0000, 0x0400_0000].contains(&mode),
            "{name}:\n{dump}"
        );
    }
}

#[test]
fn cranelift_unwind_links_into_pie_from_whole_and_cached_objects() {
    use gimli::{BaseAddresses, EhFrame, LittleEndian, UnwindSection as _};
    use hirsel_core_ids::ContentHash;
    use hirsel_core_ir::text;
    use hirsel_core_layout::{ObjectFormat, Target};
    use object::{Object as _, ObjectSection as _, ObjectSegment as _, ObjectSymbol as _};
    use std::{path::PathBuf, process::Command};

    let dir = tempfile::tempdir().unwrap();
    let store = crate::Store::new(&dir.path().join("objects")).unwrap();
    let bin = PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").unwrap()).join("bin");
    let header = "core v1\nsig g0 = () -> (u64)\ninst n0 = app@1/main/live [] []\ninst n1 = app@1/main/dead [] []\n";
    let live = "fn f0 = n0 g0 {\nb0():\n  v0: u64 = const 11\n  return v0\n}\n";
    let dead = "fn f1 = n1 g0 {\nb0():\n  v0: u64 = const 29\n  return v0\n}\n";
    let whole = text::parse(&format!("{header}{live}{dead}")).unwrap();
    for target in [
        Target::X86_64Linux,
        Target::Aarch64Linux,
        Target::Aarch64Darwin,
    ] {
        // The linked image names a C symbol with the target's prefix.
        let linked_name = |instance| {
            format!(
                "{}{}",
                target.symbol_prefix(),
                whole.identity(instance).symbol()
            )
        };
        let live_name = linked_name(whole.functions[0].instance);
        let dead_name = linked_name(whole.functions[1].instance);
        let options = hirsel_cranelift::core::Options {
            target: target.triple(),
            codegen: hirsel_core_ids::CodegenProfile::Dev,
            debug_lines: false,
        };
        let modes: &[bool] = match target {
            Target::X86_64Linux => &[false, true],
            Target::Aarch64Linux
            | Target::Aarch64Darwin
            | Target::Aarch64Ios
            | Target::Aarch64IosSim => &[false],
        };
        for &split in modes {
            let input = if split {
                vec![
                    text::parse(&format!("{header}{live}")).unwrap(),
                    text::parse(&format!("{header}{}", dead.replace("fn f1", "fn f0"))).unwrap(),
                ]
            } else {
                vec![whole.clone()]
            };
            let mut keys = Vec::new();
            let mut cold = Vec::new();
            for (index, module) in input.iter().enumerate() {
                let key = ContentHash::of_bytes(format!("{target:?}/{split}/{index}").as_bytes());
                let object = hirsel_cranelift::core::emit_object(module, &options, key).unwrap();
                crate::native_object::publish(&store, key, &object).unwrap();
                let path = dir.path().join(format!("unit{index}.o"));
                std::fs::write(&path, object.bytes).unwrap();
                keys.push(key);
                cold.push(path);
            }
            let warm = (keys.into_iter().enumerate())
                .map(|(index, key)| {
                    let (_, object) = crate::native_object::load(&store, key).unwrap().unwrap();
                    let path = dir.path().join(format!("warm{index}.o"));
                    std::fs::write(&path, object.bytes).unwrap();
                    path
                })
                .collect::<Vec<_>>();
            for paths in [cold, warm] {
                let executable = dir.path().join("image");
                match target.object_format() {
                    ObjectFormat::Elf => {
                        let linked = Command::new(bin.join("ld.lld"))
                            .args(["-pie", "--gc-sections", "--eh-frame-hdr"])
                            .args(["-e", &live_name, "-o"])
                            .arg(&executable)
                            .args(paths)
                            .output()
                            .unwrap();
                        assert!(
                            linked.status.success(),
                            "{}",
                            String::from_utf8_lossy(&linked.stderr)
                        );
                    }
                    // The driver's own Mach-O link of its BSD bundle.
                    ObjectFormat::MachO => link_macho(
                        &bin.join("ld.lld"),
                        paths
                            .iter()
                            .map(|path| std::fs::read(path).unwrap().into())
                            .collect(),
                        &live_name,
                        &executable,
                        true,
                    ),
                }
                let bytes = std::fs::read(&executable).unwrap();
                let image = object::File::parse(bytes.as_slice()).unwrap();
                assert_eq!(
                    image.kind(),
                    match target.object_format() {
                        // A PIE is ET_DYN; a Mach-O executable is MH_EXECUTE.
                        ObjectFormat::Elf => object::ObjectKind::Dynamic,
                        ObjectFormat::MachO => object::ObjectKind::Executable,
                    }
                );
                let frame = image
                    .section_by_name(match target.object_format() {
                        ObjectFormat::Elf => ".eh_frame",
                        ObjectFormat::MachO => "__eh_frame",
                    })
                    .unwrap();
                let base = BaseAddresses::default().set_eh_frame(frame.address());
                let eh = EhFrame::new(frame.data().unwrap(), LittleEndian);
                // Cranelift emits each function in its own section, even in a
                // whole object, so the link collects the unreferenced function.
                assert!(image.symbol_by_name(&dead_name).is_none(), "{target:?}");
                let text = image.section_by_name(match target.object_format() {
                    ObjectFormat::Elf => ".text",
                    ObjectFormat::MachO => "__text",
                });
                let symbol = image.symbol_by_name(&live_name).unwrap();
                // Mach-O records no symbol sizes. A function runs to the
                // next symbol or the end of its section.
                let size = match target.object_format() {
                    ObjectFormat::Elf => symbol.size(),
                    ObjectFormat::MachO => {
                        let text = text.as_ref().unwrap();
                        image
                            .symbols()
                            .map(|other| other.address())
                            .filter(|&address| address > symbol.address())
                            .min()
                            .unwrap_or(text.address() + text.size())
                            .min(text.address() + text.size())
                            - symbol.address()
                    }
                };
                let fde = eh
                    .fde_for_address(&base, symbol.address(), EhFrame::cie_from_offset)
                    .unwrap();
                assert_eq!(
                    (fde.initial_address(), fde.len()),
                    (symbol.address(), size),
                    "{target:?} {live_name}"
                );
                assert_eq!(fde.cie().fde_address_encoding().unwrap().0, 0x1b);
                match target.object_format() {
                    ObjectFormat::Elf => {}
                    ObjectFormat::MachO => macho_structure(&bytes),
                }
                match target.object_format() {
                    ObjectFormat::Elf => {}
                    // The §5.4 oracle: lld gives each function a DWARF-mode
                    // compact unwind entry (mode 3) whose low 24 bits are the
                    // offset of that function's FDE in __eh_frame.
                    ObjectFormat::MachO => {
                        let (entries, dump) = compact_unwind(&bin, &executable);
                        let text_base = image
                            .segments()
                            .find(|segment| segment.name() == Ok(Some("__TEXT")))
                            .unwrap()
                            .address();
                        let address = symbol.address();
                        let encoding = entries[&(address - text_base)];
                        assert_eq!(encoding & 0x0f00_0000, 0x0300_0000, "{live_name}:\n{dump}");
                        let fde = eh
                            .fde_from_offset(
                                &base,
                                gimli::EhFrameOffset((encoding & 0x00ff_ffff) as usize),
                                EhFrame::cie_from_offset,
                            )
                            .unwrap();
                        assert_eq!(fde.initial_address(), address, "{live_name}");
                    }
                }
            }
        }
    }
}

/// Each function's compact unwind encoding in the Mach-O image at `image`,
/// by its offset from `__TEXT`, as `llvm-objdump --unwind-info` prints the
/// second-level rows ("[k]: function offset=F, encoding[i]=E" or
/// "encoding=E"); and the dump.
fn compact_unwind(
    bin: &std::path::Path,
    image: &std::path::Path,
) -> (std::collections::BTreeMap<u64, u64>, String) {
    let dump = std::process::Command::new(bin.join("llvm-objdump"))
        .args(["--macho", "--unwind-info"])
        .arg(image)
        .output()
        .unwrap();
    let dump = String::from_utf8(dump.stdout).unwrap();
    let hex = |text: &str| u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap();
    let common = dump
        .lines()
        .filter_map(|line| line.trim().strip_prefix("encoding["))
        .map(|rest| hex(rest.split_once("]: ").unwrap().1))
        .collect::<Vec<_>>();
    let entries = dump
        .lines()
        .filter_map(|line| {
            let (_, row) = line.split_once("]: function offset=")?;
            let (function, encoding) = row.split_once(", encoding")?;
            let encoding = match encoding.strip_prefix('=') {
                Some(direct) => hex(direct),
                None => {
                    common
                        [hex(encoding.trim_start_matches('[').split_once(']').unwrap().0) as usize]
                }
            };
            Some((hex(function), encoding))
        })
        .collect();
    (entries, dump)
}

/// Link `objects` into `executable` with the driver's Mach-O link of its
/// bundle, with no libSystem, entering at `entry`; a dev link unless `optimize`.
fn link_macho(
    linker: &std::path::Path,
    objects: Vec<std::sync::Arc<[u8]>>,
    entry: &str,
    executable: &std::path::Path,
    optimize: bool,
) {
    use hirsel_core_layout::{ObjectFormat, Target};
    let held = crate::native::link_input::Bundle::of(&objects, ObjectFormat::MachO).unwrap();
    let bundle = held.path().unwrap();
    let recipe = crate::tool_inputs::LinkRecipe {
        native_foreign: None,
        schema: 0,
        target: Target::Aarch64Darwin.triple().into(),
        linker: crate::tool_inputs::LinkEditor::named(linker.to_owned(), "ld64.lld"),
        args: ["-arch", "arm64"]
            .into_iter()
            .chain(
                Target::Aarch64Darwin
                    .apple()
                    .unwrap()
                    .platform_version_args(),
            )
            .chain(["-adhoc_codesign", "-e"])
            .chain([entry, crate::tool_inputs::INPUT_MARKER])
            .map(str::to_owned)
            .collect(),
        files: Vec::new(),
        source_files: Vec::new(),
        absent: Vec::new(),
        directories: vec![],
        binaries: vec![],
        system: Default::default(),
        system_files: Default::default(),
        identity: hirsel_core_ids::ContentHash::of_bytes(b"recipe"),
    };
    crate::native::direct_link(
        &recipe,
        std::slice::from_ref(&bundle),
        Some(&bundle),
        executable,
        optimize,
        false,
        false,
    )
    .unwrap();
}

/// The linked image and its dSYM retain the same arm64 CPU and UUID.
fn macho_structure(bytes: &[u8]) {
    use object::{Object as _, ObjectSection as _};
    let uuid = hirsel_native_link::native_debug::executable_uuid(bytes).unwrap();
    let dsym = hirsel_native_link::native_debug::dsym(bytes, &elf_debug_object()).unwrap();
    let dword = |at: usize| u32::from_le_bytes(dsym[at..at + 4].try_into().unwrap());
    // MH_DSYM of the image's CPU.
    assert_eq!(
        [dword(0), dword(4), dword(12)],
        [0xfeed_facf, 0x0100_000c, 0xa]
    );
    let parsed = object::File::parse(dsym.as_slice()).unwrap();
    assert_eq!(parsed.mach_uuid().unwrap(), Some(uuid));
    let line = parsed.section_by_name("__debug_line").unwrap();
    assert_eq!(line.data().unwrap(), b"line rows");
}

/// A detached debug object with one `.debug_line` section.
fn elf_debug_object() -> Vec<u8> {
    let mut object = object::write::Object::new(
        object::BinaryFormat::Elf,
        object::Architecture::Aarch64,
        object::Endianness::Little,
    );
    let section = object.add_section(
        Vec::new(),
        b".debug_line".to_vec(),
        object::SectionKind::Debug,
    );
    object.append_section_data(section, b"line rows", 1);
    object.write().unwrap()
}
