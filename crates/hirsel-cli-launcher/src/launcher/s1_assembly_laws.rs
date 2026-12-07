//! S1 Runtime Slice laws:
//! 1. `STATE/objects/assemblies` cache lookup before assembling (hit + miss/invalidation).
//! 2. Single-executor compilation (`Packed` -> `hirsel_mod` ONLY, zero ELF; `Dedicated` ->
//!    standalone ELF ONLY, zero `hirsel_mod`).
use super::objects::{AssembledArtifact, Records};
use super::session::{Approvals, Event, Input, MAX_FRAME, Request, Wire, write_frame};
use hirsel_core_driver::AssemblyRecord;
use hirsel_core_ids::ContentHash;
use std::fs;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

fn count_entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| !e.file_name().as_encoded_bytes().starts_with(b".tmp"))
        .count()
}

/// Cache key & artifact-separation law for `AssemblyRecord` + `Records::find_cached`:
/// - Packed records store ONLY under `modules/<id>` + `assemblies/<id>` (zero `images/`).
/// - Dedicated records store ONLY under `images/<digest>` + `assemblies/<id>` (zero `modules/`).
/// - `find_cached` hits ONLY on exact `(recipe, toolchain, link_closure, recording, packed)`
///   AND valid on-disk digest; changing any dimension or corrupting the artifact misses cleanly.
#[test]
fn s1_assembly_cache_key_and_artifact_separation_law() {
    let dir = tempfile::tempdir().unwrap();
    let objects = dir.path().join("objects");
    fs::create_dir_all(&objects).unwrap();
    let records = Records::open(&objects).unwrap();

    let recipe = hirsel_core_ir::release_recipe::ObjectRef {
        hash: ContentHash([0x11; 32]),
        len: 0,
    };
    let other_recipe = ContentHash([0x12; 32]);
    let toolchain_a = ContentHash([0x21; 32]);
    let toolchain_b = ContentHash([0x22; 32]);
    let link_a = ContentHash([0x31; 32]);
    let link_b = ContentHash([0x32; 32]);

    // 1. Packed record writes ONLY `modules/` + `assemblies/`, zero `images/`.
    let decoded_limit =
        hirsel_core_driver::code_admission::limits::control_limits().decoded_bytes as u64;
    let mod_bytes = b"fake-hirsel-mod-payload";
    let packed = AssemblyRecord::new_packed(recipe, toolchain_a, decoded_limit, mod_bytes);
    assert!(packed.packed);
    assert!(!packed.recording);
    assert_eq!(packed.link_closure, ContentHash::default());
    assert_eq!(packed.decoded_bytes, decoded_limit);
    assert_eq!(packed.digest, hirsel_mod::digest(mod_bytes));
    let encoded = packed.encode();
    let decoded = AssemblyRecord::decode(packed.identity, &encoded).unwrap();
    assert!(decoded.packed);
    assert!(!decoded.recording);
    assert_eq!(decoded.decoded_bytes, decoded_limit);
    assert_eq!(decoded.digest, packed.digest);
    // A zero decoded_bytes field is refused as invalid data.
    let mut zeroed = encoded;
    zeroed[136..144].fill(0);
    assert!(AssemblyRecord::decode(packed.identity, &zeroed).is_none());

    records
        .put_assembly(&packed, AssembledArtifact::Packed(mod_bytes))
        .unwrap();
    assert_eq!(count_entries(&objects.join("assemblies")), 1);
    assert_eq!(count_entries(&objects.join("modules")), 1);
    assert_eq!(count_entries(&objects.join("images")), 0);

    // Exact cache hit.
    let hit = records
        .find_cached(
            recipe.hash,
            toolchain_a,
            ContentHash::default(),
            false,
            true,
        )
        .unwrap()
        .expect("packed cache must hit on exact key");
    assert_eq!(hit.identity, packed.identity);

    // Every cache-key mismatch must miss cleanly.
    assert!(
        records
            .find_cached(
                other_recipe,
                toolchain_a,
                ContentHash::default(),
                false,
                true
            )
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(
                recipe.hash,
                toolchain_b,
                ContentHash::default(),
                false,
                true
            )
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe.hash, toolchain_a, link_a, false, true)
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(recipe.hash, toolchain_a, ContentHash::default(), true, true)
            .unwrap()
            .is_none()
    );
    assert!(
        records
            .find_cached(
                recipe.hash,
                toolchain_a,
                ContentHash::default(),
                false,
                false
            )
            .unwrap()
            .is_none()
    );

    // Corrupting the on-disk module must cause `find_cached` to miss cleanly.
    let mod_path = records.module_path(packed.identity);
    let mut perms = fs::metadata(&mod_path).unwrap().permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o600);
        fs::set_permissions(&mod_path, perms).unwrap();
    }
    fs::write(&mod_path, b"corrupted-module-bytes").unwrap();
    assert!(
        records
            .find_cached(
                recipe.hash,
                toolchain_a,
                ContentHash::default(),
                false,
                true
            )
            .unwrap()
            .is_none(),
        "corrupted packed module must not hit cache"
    );
    records
        .put_assembly(&packed, AssembledArtifact::Packed(mod_bytes))
        .unwrap();
    assert_eq!(fs::read(mod_path).unwrap(), mod_bytes);

    // 2. Dedicated plain vs recording records write ONLY `images/` + `assemblies/`.
    let exe_plain = b"fake-dedicated-elf-plain";
    let exe_rec = b"fake-dedicated-elf-recording";
    let ded_plain =
        AssemblyRecord::new(recipe, toolchain_a, link_a, decoded_limit, exe_plain, false);
    let ded_rec = AssemblyRecord::new(recipe, toolchain_a, link_a, decoded_limit, exe_rec, true);
    assert!(!ded_plain.packed && !ded_plain.recording);
    assert!(!ded_rec.packed && ded_rec.recording);
    assert_ne!(ded_plain.identity, ded_rec.identity);

    records
        .put_assembly(&ded_plain, AssembledArtifact::Executable(exe_plain))
        .unwrap();
    records
        .put_assembly(&ded_rec, AssembledArtifact::Executable(exe_rec))
        .unwrap();
    assert_eq!(count_entries(&objects.join("modules")), 1);
    assert_eq!(count_entries(&objects.join("images")), 2);

    assert_eq!(
        records
            .find_cached(recipe.hash, toolchain_a, link_a, false, false)
            .unwrap()
            .unwrap()
            .identity,
        ded_plain.identity
    );
    assert_eq!(
        records
            .find_cached(recipe.hash, toolchain_a, link_a, true, false)
            .unwrap()
            .unwrap()
            .identity,
        ded_rec.identity
    );
    assert!(
        records
            .find_cached(recipe.hash, toolchain_a, link_b, false, false)
            .unwrap()
            .is_none()
    );

    let image = records.image_path(ded_plain.digest);
    let assembly = objects
        .join("assemblies")
        .join(ded_plain.identity.to_string());
    for path in [&image, &assembly] {
        fs::remove_file(path).unwrap();
        fs::write(path, b"damaged").unwrap();
        assert!(
            records
                .find_cached(recipe.hash, toolchain_a, link_a, false, false)
                .unwrap()
                .is_none()
        );
        records
            .put_assembly(&ded_plain, AssembledArtifact::Executable(exe_plain))
            .unwrap();
        assert_eq!(fs::read(&image).unwrap(), exe_plain);
        assert_eq!(
            records.assembly(ded_plain.identity).unwrap().digest,
            ded_plain.digest
        );
    }

    // A record of any other length (short, the 129-byte v4 or 137-byte v5 layout,
    // or one byte long) is refused by name by every named reader; the cache only misses.
    let mut record = ded_plain.encode().to_vec();
    for len in [
        0,
        7,
        129,
        137,
        AssemblyRecord::LEN - 1,
        AssemblyRecord::LEN + 1,
    ] {
        record.resize(len, 0);
        fs::remove_file(&assembly).unwrap();
        fs::write(&assembly, &record).unwrap();
        for refused in [
            records.assembly(ded_plain.identity).unwrap_err(),
            records.for_image(ded_plain.digest).unwrap_err(),
        ] {
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidData, "{len}");
            assert_eq!(refused.to_string(), "assembly record length", "{len}");
        }
        assert!(
            records
                .find_cached(recipe.hash, toolchain_a, link_a, false, false)
                .unwrap()
                .is_none()
        );
    }
}

struct LauncherProcess(Child);

impl Drop for LauncherProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn exchange(session: &mut UnixStream, request: Request) -> Event {
    write_frame(session, &request).unwrap();
    let mut length = [0; 4];
    session
        .read_exact(&mut length)
        .unwrap_or_else(|error| panic!("launcher frame length for {request:?}: {error}"));
    let length = u32::from_le_bytes(length) as usize;
    assert!((1..=MAX_FRAME).contains(&length));
    let mut frame = vec![0; length];
    session.read_exact(&mut frame).expect("launcher frame body");
    Event::decode(&frame).unwrap()
}

fn assemble_release(
    session: &mut UnixStream,
    n: u64,
    root: ContentHash,
    records: &Records,
) -> (AssemblyRecord, u64) {
    let attempt = super::laws::attempt(n);
    let admitted = exchange(
        session,
        Request::Admit(
            super::laws::group(),
            attempt,
            Input::Publication(root.0.to_vec()),
            Approvals::default(),
            super::admit::fixture_deadline_ms(),
        ),
    );
    let Event::Admitted(owner, admitted_root, ..) = admitted else {
        panic!("publication admission failed: {admitted:?}");
    };
    assert_eq!(owner, attempt);
    assert_eq!(admitted_root, root.0);
    let assembled = exchange(session, Request::Assemble(attempt, None));
    let Event::Assembled(owner, key, digest, _, assembly_ns) = assembled else {
        panic!("release assembly failed: {assembled:?}");
    };
    assert_eq!(owner, attempt);
    let record = records
        .assembly(ContentHash(key.try_into().unwrap()))
        .unwrap();
    assert_eq!(record.recipe, root);
    assert_eq!(record.digest.0.as_slice(), digest);
    assert!(!record.recording);
    write_frame(session, &Request::Release(attempt)).unwrap();
    (record, assembly_ns)
}

#[test]
fn s1_launcher_single_executor_and_assembly_cache_law() {
    use hirsel_core_driver::native::recipe_build::parse_root;
    use object::Object;

    let install = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (name, manifest, main, packed) in [
        (
            "packed",
            include_str!("../testdata/hosted_open_place/hirsel.hcfg"),
            include_str!("../testdata/hosted_open_place/main.hirsel"),
            true,
        ),
        (
            "dedicated",
            r#"pkg_v1.Package(name: "local/s1_dedicated", version: "1.0.0",
                min_hirsel: "0.4.4", charge: ChargeV1,
                sources: [("main.hirsel", "main")], dependencies: [])"#,
            "pub fn main() -> Result[(), Exit] { Ok(()) }\n",
            false,
        ),
    ] {
        let app = dir.path().join(name);
        fs::create_dir(&app).unwrap();
        let state = super::private_dir(app.join("state")).unwrap();
        fs::write(app.join("hirsel.hcfg"), manifest).unwrap();
        fs::write(app.join("main.hirsel"), main).unwrap();
        let command = || {
            let mut command = Command::new(install.join("hirsel"));
            command
                .current_dir(&app)
                .env("XDG_RUNTIME_DIR", app.join("run"))
                .env("HIRSEL_JOBS", "2")
                .env("HIRSEL_MEMORY_LIMIT", "2G");
            command
        };
        let locked = command()
            .args(["lock", ".", "--offline", "--package-store"])
            .arg(state.join("packages"))
            .output()
            .unwrap();
        assert!(locked.status.success(), "{locked:?}");
        // Build only the recipe. The launcher owns native assembly on both attempts.
        let built = command()
            .args([
                "build",
                ".",
                "--emit",
                "recipe",
                "--backend",
                "cranelift",
                "--frozen",
                "--package-store",
            ])
            .arg(state.join("packages"))
            .arg("--code-store")
            .arg(state.join("code"))
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let root = parse_root(std::str::from_utf8(&built.stdout).unwrap().trim()).unwrap();

        let control = state.join("control.sock");
        let mut launcher = LauncherProcess(
            command()
                .args(["dev", "launcher", "--state"])
                .arg(&state)
                .arg("--control")
                .arg(&control)
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut session = loop {
            match UnixStream::connect(&control) {
                Ok(stream) => break stream,
                Err(error) => {
                    assert!(launcher.0.try_wait().unwrap().is_none(), "{error}");
                    assert!(
                        Instant::now() < deadline,
                        "launcher control socket: {error}"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        };
        session
            .set_read_timeout(Some(Duration::from_secs(240)))
            .unwrap();
        let group = super::laws::group();
        let bound = exchange(
            &mut session,
            Request::Bind(group.clone(), "127.0.0.1:0".into()),
        );
        assert!(matches!(bound, Event::Bound(owner, _) if owner == group));

        let objects = state.join("objects");
        let records = Records::read_only(&objects).unwrap();
        assert_eq!(count_entries(&objects.join("assemblies")), 0);
        let (cold, cold_ns) = assemble_release(&mut session, 1, root, &records);
        assert_eq!(cold.packed, packed);
        assert_eq!(count_entries(&objects.join("assemblies")), 1);
        assert_eq!(count_entries(&objects.join("modules")), usize::from(packed));
        assert_eq!(count_entries(&objects.join("images")), usize::from(!packed));

        if packed {
            let module =
                fs::read(records.open_module(cold.identity, cold.digest).unwrap()).unwrap();
            let module = hirsel_mod::Module::parse(&module).unwrap();
            assert_eq!(module.header.coreir, cold.recipe);
            assert_eq!(module.header.backend, hirsel_mod::Backend::Cranelift);
            let (warm, warm_ns) = assemble_release(&mut session, 2, root, &records);
            assert_eq!(warm.identity, cold.identity);
            assert_eq!(warm.digest, cold.digest);
            assert!(
                warm_ns < cold_ns / 4,
                "cached assembly took {warm_ns} ns after a {cold_ns} ns cold assembly"
            );
            assert_eq!(count_entries(&objects.join("assemblies")), 1);
            assert_eq!(count_entries(&objects.join("modules")), 1);
            assert_eq!(count_entries(&objects.join("images")), 0);
        } else {
            records.open_image(cold.digest).unwrap();
            let bytes = fs::read(records.image_path(cold.digest)).unwrap();
            let image = object::File::parse(bytes.as_slice()).unwrap();
            assert_ne!(
                image.entry(),
                0,
                "Dedicated image must have a native entry point"
            );
        }
    }
}
