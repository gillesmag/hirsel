use super::*;
use std::{
    fs,
    io::{Seek, Write},
    os::unix::fs::symlink,
};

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
    const CHILD: &str = "HIRSEL_PACKED_DESCRIBE_LAW_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let harness = home.join("hirsel");
        fs::copy(std::env::current_exe().unwrap(), &harness).unwrap();
        let output = Command::new(harness)
            .args([
                "--exact",
                "describe::packed_law::packed_describe_uses_the_grant_free_entry_and_reaps_early_exit",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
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
        let recipe_len = hirsel_core_driver::code_store::CodeStore::new(&code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, recipe)
            .unwrap()
            .len();
        let decoded_limit =
            hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
        let describe = |len: u64, decoded: u64| {
            let mut command = Command::new(&pack_host);
            command
                .env_clear()
                .arg("--describe")
                .arg(&code)
                .arg(recipe.to_string())
                .arg(len.to_string())
                .arg(decoded.to_string())
                .arg(&module)
                .arg(N_PLACE.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            run_bounded(command, N_PLACE, Duration::from_secs(10))
        };
        let result = describe(recipe_len, decoded_limit);
        if entry == "main" {
            let error = describe(recipe_len - 1, decoded_limit).unwrap_err();
            assert!(
                matches!(error, DescribeError::FailedExit { .. })
                    && error.to_string().contains("Limit(RecipeBytes")
                    && error
                        .to_string()
                        .contains(&format!("limit={}", recipe_len - 1)),
                "{error}"
            );
            let over_decode = describe(recipe_len, 1).unwrap_err();
            assert!(
                matches!(over_decode, DescribeError::FailedExit { .. })
                    && over_decode.to_string().contains("Limit(DecodeBytes")
                    && over_decode.to_string().contains("limit=1"),
                "{over_decode}"
            );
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
                    .starts_with(b"\x03local%2Fhosted_open_place@1/main/answer(")
            );
            describe_held_release(
                work.path(),
                &pack_host,
                &code,
                &module,
                recipe,
                decoded_limit,
                &describe_bytes,
            );
            let mut preview = Command::new(&pack_host);
            preview
                .env_clear()
                .arg("--preview")
                .arg(&code)
                .arg(recipe.to_string())
                .arg(recipe_len.to_string())
                .arg(decoded_limit.to_string())
                .arg(&module)
                .arg(N_PLACE.to_string())
                .stdin(Stdio::from(empty_preview_catalog()))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let preview = run_bounded(preview, N_PLACE, Duration::from_secs(10)).unwrap();
            let mut reader = hirsel_sdk::Reader::new(&preview);
            let tag = reader.byte().unwrap();
            assert_eq!(
                tag,
                0,
                "Preview refused: {:?}",
                hirsel_sdk::place_error(&preview)
            );
            let candidate = hirsel_sdk::Describe::read_from(&mut reader).unwrap();
            assert_eq!(candidate.digest, digest.0);
            assert_eq!(candidate.revision, description.revision);
            assert_eq!(candidate.n_place, N_PLACE);
            assert_eq!(
                candidate.exported[0].identity,
                description.exported[0].identity
            );
            assert_eq!(reader.bytes().unwrap().len(), 32);
            assert_eq!(reader.count().unwrap(), 0, "no old entries to answer");
            reader.done().unwrap();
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

fn describe_held_release(
    scratch: &Path,
    pack_host: &Path,
    code: &Path,
    module: &Path,
    root: hirsel_core_ids::ContentHash,
    decoded_limit: u64,
    standalone: &[u8],
) {
    use hirsel_core_driver::code_admission::{
        AdmissionStore, ControlConnection, NativeSemantics, Verdicts, limits::control_limits,
        send_release_until,
    };
    use hirsel_core_driver::code_store::CodeStore;
    use std::{os::unix::net::UnixStream, time::Instant};

    let staging = scratch.join("admitted");
    let verifier = AdmissionStore::open(&staging, 1 << 30).unwrap();
    let limits = control_limits();
    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut client, server) = UnixStream::pair().unwrap();
    let published = CodeStore::new(code);
    let admitted = std::thread::scope(|scope| {
        let sent =
            scope.spawn(|| send_release_until(&mut client, &published, root, &limits, deadline));
        let admitted = verifier
            .admit_for_runtime(
                &mut ControlConnection::local(server),
                &limits,
                deadline,
                &NativeSemantics,
                false,
                None,
                None,
                Some(root),
                None,
                &Verdicts::new(hirsel_compiler_id::IDENTITY),
            )
            .unwrap();
        sent.join().unwrap().unwrap();
        admitted
    });
    let (release, lease) = admitted.into_parts();
    let n_place = release.recipe().launch.n_place;
    let module_bytes = fs::read(module).unwrap();
    let record = hirsel_core_driver::AssemblyRecord::new_packed(
        hirsel_core_ir::release_recipe::ObjectRef {
            hash: root,
            len: release.recipe_bytes().len() as u64,
        },
        hirsel_core_ids::ContentHash::default(),
        decoded_limit,
        &module_bytes,
    );
    let file = fs::File::open(module).unwrap();
    let snapshot = tempfile::NamedTempFile::new_in(scratch).unwrap();
    let mut refused =
        hirsel_core_driver::AssemblyRecord::decode(record.identity, &record.encode()).unwrap();
    refused.digest.0[0] ^= 1;
    let mut bytes = Vec::new();
    let error = release
        .write_packed_describe(&lease, &refused, &file, &mut bytes, || Ok(()))
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not match the admitted release"),
        "{error}"
    );
    assert!(bytes.is_empty());
    let error = release
        .write_packed_describe(&lease, &record, &file, &mut bytes, || {
            Err(std::io::Error::other("cancelled Describe"))
        })
        .unwrap_err();
    assert!(error.to_string().contains("cancelled Describe"), "{error}");
    assert!(bytes.is_empty());

    release
        .write_packed_describe(
            &lease,
            &record,
            &file,
            std::io::BufWriter::new(snapshot.as_file()),
            || Ok(()),
        )
        .unwrap();
    drop((release, lease));
    assert!(
        fs::read_dir(staging.join("staging"))
            .unwrap()
            .next()
            .is_none()
    );
    let inspect = |digest: hirsel_core_ids::ContentHash| {
        let mut command = Command::new(pack_host);
        command
            .env_clear()
            .arg("--describe-admitted")
            .arg(snapshot.path())
            .arg(root.to_string())
            .arg(digest.to_string())
            .arg(snapshot.as_file().metadata().unwrap().len().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        run_bounded(command, n_place, Duration::from_secs(10))
    };
    let error = inspect(refused.digest).unwrap_err();
    assert!(
        error.to_string().contains("different packed assembly"),
        "{error}"
    );
    let bytes = inspect(record.digest).unwrap();
    let actual = hirsel_sdk::Describe::read(&bytes).unwrap();
    let expected = hirsel_sdk::Describe::read(standalone).unwrap();
    assert_eq!(actual.digest, record.digest.0);
    assert_eq!(actual.n_place, n_place);
    assert_eq!(actual.revision, expected.revision);
    assert_eq!(actual.target, expected.target);
    assert_eq!(actual.exported.len(), 1);
    assert_eq!(actual.exported[0].identity, expected.exported[0].identity);
}

fn empty_preview_catalog() -> fs::File {
    let mut snapshot = 25u64.to_le_bytes().to_vec();
    snapshot.extend(hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes());
    snapshot.extend(1u32.to_le_bytes());
    snapshot.push(0);
    snapshot.extend(0u32.to_le_bytes());
    let mut input = tempfile::tempfile().unwrap();
    input.write_all(&4u32.to_le_bytes()).unwrap();
    input.write_all(&0u32.to_le_bytes()).unwrap();
    input
        .write_all(&(snapshot.len() as u32).to_le_bytes())
        .unwrap();
    input.write_all(&snapshot).unwrap();
    input.rewind().unwrap();
    input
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

    let listed = hirsel_core_ir::release_recipe::ObjectRef {
        hash: recipe,
        len: CodeStore::new(code)
            .open(hirsel_core_driver::code_store::ObjectKind::Recipe, recipe)
            .unwrap()
            .len(),
    };
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let over_decode = read_packed_launch(
        &CodeStore::new(code),
        listed,
        1,
        hirsel_compiler_id::IDENTITY,
    )
    .unwrap_err();
    assert!(
        over_decode.to_string().contains("Bytes (used="),
        "{over_decode}"
    );
    let (serving, _plan) = read_packed_launch(
        &CodeStore::new(code),
        listed,
        decoded_limit,
        hirsel_compiler_id::IDENTITY,
    )
    .unwrap();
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
        listed,
        hirsel_core_ids::ContentHash::default(),
        decoded_limit,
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

    let removed = records
        .collect(&BTreeSet::new(), &BTreeSet::new(), &mut || {})
        .unwrap();
    assert_eq!(removed, 3);
}
