use super::*;
use hirsel_mod::{Class, Import, ROWS, RegistrationKind};
use std::process::{Command, Stdio};

fn fixture(dir: &std::path::Path) -> PathBuf {
    let input = |name| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(std::env::var_os(name).unwrap());
        path.canonicalize()
            .unwrap_or_else(|error| panic!("{name} {}: {error}", path.display()))
    };
    let prefix = dir.join("toolchain");
    let install = Command::new(input("HIRSEL_COMPILER_WORKER"))
        .args(["std-product", "--install"])
        .arg(&prefix)
        .arg("--runtime")
        .arg(input("HIRSEL_CORE_RT_ARCHIVE"))
        .arg("--link-kit")
        .arg(input("HIRSEL_LINK_KIT"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .output()
        .unwrap();
    assert!(
        install.status.success(),
        "{}",
        String::from_utf8_lossy(&install.stderr)
    );
    for name in ["store-1.hpkg", "runner-1.hpkg"] {
        std::fs::copy(
            input("HIRSEL_PLACE_TEST_PACKAGES").join(name),
            prefix.join("core-packages").join(name),
        )
        .unwrap();
    }

    let fixture = dir.join("mixed");
    std::fs::create_dir(&fixture).unwrap();
    for (name, contents) in [
        ("main.hirsel", include_str!("mixed_place/main.hirsel")),
        ("hirsel.hcfg", include_str!("mixed_place/hirsel.hcfg")),
    ] {
        std::fs::write(fixture.join(name), contents).unwrap();
    }

    fixture
}

fn compile(
    dir: &std::path::Path,
    fixture: &std::path::Path,
    backend: &str,
    selection: &hirsel_core_driver::ExportSelection,
) -> Result<Vec<u8>, (String, String)> {
    let driver = dir.join("toolchain/hirsel");
    let request = dir.join("selection");
    hirsel_compiler::write_export_selection(std::fs::File::create(&request).unwrap(), selection)
        .unwrap();
    let path = dir.join("image.mod");
    let built = Command::new(&driver)
        .arg(hirsel_core_ids::module_build::WORKER)
        .arg(fixture)
        .args(["--backend", backend, "--emit", "module", "-o"])
        .arg(&path)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .stdin(Stdio::from(std::fs::File::open(request).unwrap()))
        .output()
        .unwrap();
    if built.status.success() {
        Ok(std::fs::read(path).unwrap())
    } else {
        Err((
            String::from_utf8_lossy(&built.stdout).into_owned(),
            String::from_utf8_lossy(&built.stderr).into_owned(),
        ))
    }
}

#[test]
fn closed_generic_registration_keys() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let fixture = fixture(dir.path());
    let generic = hirsel_core_driver::ExportSelection::plain(
        DefPath::from_full("local/mixed@1/main/generic_place").unwrap(),
    );
    for backend in ["cranelift", "llvm"] {
        let mut builds = Vec::new();
        for ty in ["()", "u64"] {
            let selected = hirsel_core_driver::ExportSelection {
                definition: generic.definition.clone(),
                arguments: vec![ty.to_owned()],
                dictionaries: vec![format!("send[{ty}]")],
            };
            let bytes = compile(dir.path(), &fixture, backend, &selected).unwrap();
            let module = Module::parse(&bytes).unwrap();
            let entry = module.entries().next().unwrap();
            assert_eq!(entry.role, hirsel_mod::EntryRole::Activation);
            let mask =
                hirsel_mod::Mask::of(&[Class::Pure, Class::Metered, Class::Task, Class::Provider]);
            static LOADER: OnceLock<&'static Loader> = OnceLock::new();
            let loader = LOADER.get_or_init(|| {
                hirsel_pack::start(hirsel_pack::config(
                    0,
                    mask,
                    64 << 20,
                    32 << 20,
                    hirsel_compiler::DEFAULT_RETIRED_BYTES,
                ))
                .unwrap()
            });
            loader.admit_module(&bytes).unwrap();
            let installed = loader.image(&bytes, true).unwrap();
            let ptr = installed.descriptor(&entry.identity).unwrap();
            // SAFETY: installed owns the validated descriptor for this call.
            assert!(unsafe { hirsel_core_rt::code::hirsel_core_code_bind(ptr) }.is_null());
            assert!(matches!(
                loader.load_entry_raw(&bytes, &entry.identity, &entry.signature, entry.waits, true),
                Err(hirsel_code::Refusal::NoEntry)
            ));
            let descriptor = module.descriptor(&entry).unwrap().unwrap();
            assert_eq!(
                hirsel_core_driver::ExportSelection::from_descriptor(descriptor.identity),
                Some(selected)
            );
            builds.push((module.header.key(), entry.identity));
        }
        assert_ne!(builds[0].0, builds[1].0);
        assert_ne!(builds[0].1, builds[1].1);
        let (reply, diagnostic) = compile(dir.path(), &fixture, backend, &generic).unwrap_err();
        assert!(reply.contains("Unsupported"), "{reply} {diagnostic}");
    }
}

#[test]
fn mixed_place_registration_uses_its_activation_budget() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let fixture = fixture(dir.path());
    let root = hirsel_core_driver::ExportSelection::plain(
        DefPath::from_full("local/mixed@1/main/place").unwrap(),
    );
    let mut directories = Vec::new();
    for backend in ["cranelift", "llvm"] {
        let bytes = compile(dir.path(), &fixture, backend, &root).unwrap();
        let module = Module::parse(&bytes).unwrap();
        assert_eq!(module.entries().len(), 1, "{backend} exported extra roots");
        for import in module.imports() {
            if let Import::Row(i) = import {
                let (symbol, class) = ROWS[i as usize];
                assert_ne!(class, Class::Launch, "{backend} linked {symbol}");
            }
        }
        let candidates = module
            .binding_candidates()
            .unwrap()
            .unwrap_or_else(|| panic!("{backend} mixed Place has no private binding directory"))
            .collect::<Vec<_>>();
        for kind in [
            RegistrationKind::Compute,
            RegistrationKind::Granted,
            RegistrationKind::Transact,
            RegistrationKind::Query,
            RegistrationKind::FencedAttempt,
        ] {
            assert!(
                candidates.iter().any(|row| row.kind == kind),
                "{backend} missing {kind:?}"
            );
        }
        directories.push(
            candidates
                .iter()
                .map(|r| {
                    (
                        r.kind,
                        r.identity,
                        r.signature,
                        r.capture,
                        r.size,
                        r.align,
                        r.waits,
                        r.cleanup.is_some(),
                    )
                })
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        directories[0], directories[1],
        "backends disagree on checked candidates"
    );
}
