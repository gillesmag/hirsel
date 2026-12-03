use super::*;
use std::{fs, os::unix::fs::symlink};

const N_PLACE: u64 = 1 << 20;

#[test]
fn packed_describe_uses_the_grant_free_entry_and_reaps_early_exit() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let install = repo
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let helper = repo.join(std::env::var_os("HIRSEL_PACK_HOST_TEST_HELPER").unwrap());
    let work = tempfile::tempdir().unwrap();
    let home = work.path().join("install");
    let libexec = home.join("libexec/hirsel");
    fs::create_dir_all(&libexec).unwrap();
    for item in ["hirsel-core-toolchain.json", "core-packages"] {
        symlink(install.join(item), home.join(item)).unwrap();
    }
    let pack_host = libexec.join("pack_host");
    fs::copy(helper, &pack_host).unwrap();
    let source = work.path().join("source");
    fs::create_dir(&source).unwrap();
    let manifest = include_str!("testdata/hosted_open_place/hirsel.hcfg")
        .replace("Dir(\".\"), Clock, Random, Tasks", "Clock");
    fs::write(source.join("hirsel.hcfg"), manifest).unwrap();
    fs::write(
        source.join("main.hirsel"),
        include_str!("testdata/packed_describe.hirsel"),
    )
    .unwrap();

    for entry in ["main", "early"] {
        let code = work.path().join(format!("{entry}-code"));
        let module = work.path().join(format!("{entry}.mod"));
        let built = Command::new(install.join("hirsel"))
            .arg("build")
            .arg(&source)
            .args(["--emit", "module", "--backend", "cranelift", "--entry"])
            .arg(format!("local/hosted_open_place@1/main/{entry}"))
            .arg("--code-store")
            .arg(&code)
            .arg("-o")
            .arg(&module)
            .env("HIRSEL_JOBS", "1")
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let recipe = packed_module_recipe(&module).expect("a Packed Place");
        let mut command = Command::new(&pack_host);
        command
            .env_clear()
            .arg("--describe")
            .arg(&code)
            .arg(recipe.to_string())
            .arg(&module)
            .arg(N_PLACE.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let result = run_bounded(command, N_PLACE, Duration::from_secs(10));
        if entry == "main" {
            let describe_bytes = result.unwrap();
            let module_bytes = fs::read(&module).unwrap();
            let digest = hirsel_mod::digest(&module_bytes);
            let description = hirsel_sdk::Describe::read(&describe_bytes).unwrap();
            assert_eq!(description.digest, digest.0);
            assert_eq!(description.n_place, N_PLACE);
            assert_eq!(description.exported.len(), 1);
            assert!(
                description.exported[0]
                    .identity
                    .starts_with(b"\x02local%2Fhosted_open_place@1/main/answer(")
            );
            verify_packed_launch_and_cached_describe(
                work.path(),
                &code,
                recipe,
                &module_bytes,
                digest,
                &describe_bytes,
            );
        } else {
            let error = result.unwrap_err();
            assert!(matches!(error, DescribeError::FailedExit { .. }), "{error}");
            assert!(
                error.to_string().contains("Serve exited with status 63"),
                "{error}"
            );
        }
    }
}

fn verify_packed_launch_and_cached_describe(
    work: &Path,
    code: &Path,
    recipe: hirsel_core_ids::ContentHash,
    module_bytes: &[u8],
    digest: hirsel_core_ids::ContentHash,
    describe_bytes: &[u8],
) {
    use crate::launcher::objects::{AssembledArtifact, Records};
    use hirsel_core_driver::code_store::CodeStore;
    use hirsel_core_driver::native::recipe_build::read_packed_launch;
    use std::collections::BTreeSet;

    let (serving, _plan) =
        read_packed_launch(&CodeStore::new(code), recipe, hirsel_compiler_id::IDENTITY).unwrap();
    assert_eq!(serving.root, recipe);

    let installer = hirsel_code::ServingInstaller::new(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PROVIDER,
        1 << 30,
        256 << 20,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
    ))
    .unwrap();
    let mut wrong_digest = digest;
    wrong_digest.0[0] ^= 1;
    assert!(matches!(
        installer.install_place(&serving, module_bytes, wrong_digest),
        Err(hirsel_code::Refusal::NotAdmitted)
    ));
    let installed = installer
        .install_place(&serving, module_bytes, digest)
        .unwrap();
    assert_eq!(installed.release(), recipe);

    let objects_dir = work.join("objects");
    fs::create_dir(&objects_dir).unwrap();
    let records = Records::open(&objects_dir).unwrap();
    let record = hirsel_core_driver::AssemblyRecord::new_packed(
        recipe,
        hirsel_core_ids::ContentHash::default(),
        module_bytes,
    );
    records
        .put_assembly(&record, AssembledArtifact::Packed(module_bytes))
        .unwrap();
    records.put_description(&record, describe_bytes).unwrap();
    let retained = records.module_path(record.identity);
    let cached = Records::read_module_description(&retained, N_PLACE).unwrap();
    assert_eq!(cached.digest, digest.0);
    assert_eq!(cached.n_place, N_PLACE);
    assert_eq!(cached.exported.len(), 1);
    assert!(Records::read_module_description(&retained, N_PLACE + 1).is_none());

    fs::remove_file(&retained).unwrap();
    fs::write(&retained, &module_bytes[..module_bytes.len() - 1]).unwrap();
    assert!(Records::read_module_description(&retained, N_PLACE).is_none());

    let removed = records.collect(&BTreeSet::new(), &BTreeSet::new()).unwrap();
    assert_eq!(removed, 3);
}
