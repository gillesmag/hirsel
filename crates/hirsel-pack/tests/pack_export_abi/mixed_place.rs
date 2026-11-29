use super::*;
use hirsel_mod::{Class, Import, ROWS, RegistrationKind};
use std::process::{Command, Stdio};

fn fixture(dir: &std::path::Path) -> PathBuf {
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
    let bundle = std::env::var_os("HIRSEL_TOOLCHAIN_BUNDLE").expect("installed Hirsel toolchain");
    let driver = PathBuf::from(bundle).join("hirsel");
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
