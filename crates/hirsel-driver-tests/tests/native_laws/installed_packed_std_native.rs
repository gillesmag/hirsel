#[test]
fn installed_packed_std_owners_match_recipe() {
    use std::fs;

    const WORK: &str = "HIRSEL_TEST_INSTALLED_STD_WORK";
    if let Some(work) = std::env::var_os(WORK) {
        installed_packed_std_members(Path::new(&work));
        return;
    }
    let law = PackageLaw::new();
    let cli = installed_compiler(&law);
    let worker = cli.with_file_name("std-law");
    fs::copy(std::env::current_exe().unwrap(), &worker).unwrap();
    let run = Command::new(worker)
        .args([
            "--exact",
            "native::tests::installed_packed_std_owners_match_recipe",
            "--nocapture",
        ])
        .env(WORK, law.dir.path())
        .env("HIRSEL_JOBS", "2")
        .env("HIRSEL_NO_RESIDENT", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success() && String::from_utf8_lossy(&run.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
}

fn installed_packed_std_members(work: &Path) {
    use super::std_release::{INSTALLED_REFUSED, capture_installed, capture_std_only};
    use crate::installation::{Flavour, Installed};
    use hirsel_pack::packed_place::{PackedImage, PackedSlot};
    use hirsel_rt_kernel::run_stop::ContainedWorker;
    use std::fs;

    let compiler = hirsel_compiler_id::IDENTITY;
    let cli = work.join("install/hirsel");
    let installed = Installed::discover(&cli).unwrap().unwrap();
    let caller = Identity::plain(DefPath::from_full("std@1/float/shortest32").unwrap());
    let core = Identity::plain(DefPath::from_full("core@1/core_ryu/shortest32").unwrap());
    let runner = Identity::plain(DefPath::from_full("runner@1/room_client/tick_after").unwrap());
    let store = Identity::plain(DefPath::from_full("store@1/manifest/manifest_slot_name").unwrap());
    let source = include_str!("installed_packed_std/main.hirsel");
    let manifest = include_str!("installed_packed_std/hirsel.hcfg");
    let installer = hirsel_pack::start_serving(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PROVIDER,
        1 << 30,
        1 << 30,
        256 << 20,
    ))
    .unwrap();
    let restricted = hirsel_pack::start_serving(hirsel_pack::config(
        0,
        hirsel_mod::Mask::of(&[]),
        1 << 30,
        1 << 30,
        256 << 20,
    ))
    .unwrap();
    let mut previous = None;
    let mut previous_parts = None;
    for (name, source) in [
        ("first", source.to_owned()),
        (
            "second",
            source.replace("answer", "other").replace("1u64", "2u64"),
        ),
    ] {
        let member = work.join(name);
        fs::create_dir(&member).unwrap();
        fs::write(member.join("main.hirsel"), source).unwrap();
        fs::write(member.join("hirsel.hcfg"), manifest).unwrap();
        let code_dir = member.join("code");
        let code = crate::code_store::CodeStore::new(&code_dir);
        let command = || {
            let mut command = Command::new(&cli);
            command.current_dir(&member);
            command
        };
        let locked = command().args(["lock", ".", "--offline"]).output().unwrap();
        assert!(locked.status.success(), "{locked:?}");
        let built = command()
            .args([
                "build",
                ".",
                "--frozen",
                "--backend",
                "llvm",
                "--emit",
                "recipe",
                "--code-store",
            ])
            .arg(&code_dir)
            .arg("--store")
            .arg(work.join("compiler-store"))
            .output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        let root =
            super::recipe_build::parse_root(std::str::from_utf8(&built.stdout).unwrap().trim())
                .unwrap();
        let receiver =
            crate::code_admission::AdmissionStore::open(&member.join("host"), 1 << 30).unwrap();
        let admitted = admit_packed_std_member(&receiver, &code, root);
        let (release, lease) = admitted.into_parts();
        assert!(release.serves_place());
        assert!(!release.recipe().packs.is_empty());
        let target = &release.recipe().launch.target;
        let host = crate::code_store::CodeStore::new(member.join("host"));
        let mut options = NativeOptions::development(
            compiler,
            target.clone(),
            installed.runtime(target, Flavour::PLAIN).unwrap(),
            Link::Installed(installed.link(target).unwrap()),
            member.join("place.mod"),
            member.join("cas"),
        );
        options.backend = Backend::Llvm;
        let (build, selection) = capture_installed(None, || {
            release.assemble_place_module(&host, &lease, &options)
        });
        let built = build
            .unwrap_or_else(|error| panic!("{error:?}, differing owner {:?}", selection.mismatch));
        assert_eq!(selection.mismatch, None);
        assert!(selection.installed_reads > 0);
        assert_eq!(built.reach.std_lowered, 0);
        assert!(built.compiled > 0);
        assert!(selection.packed_roots.contains(&runner));
        assert!(selection.packed_roots.contains(&store));
        assert!(
            selection
                .packed_roots
                .is_disjoint(&selection.residual_roots)
        );
        assert!(
            selection
                .residual_roots
                .iter()
                .any(|id| { id.definition.package_is("local/installed_packed_std", "1") })
        );
        let owners = (selection.matched[&caller], selection.matched[&core]);
        if let Some((previous_root, previous_owners)) = previous {
            assert_ne!(root, previous_root);
            assert_eq!(owners, previous_owners);
        }
        previous = Some((root, owners));
        if let Some(part_rows) = previous_parts.replace(selection.parts) {
            assert_eq!(previous_parts.as_ref(), Some(&part_rows));
        }

        let std_source = fs::read_to_string("../../core/std/float.hirsel").unwrap();
        let caller_line = std_source
            .lines()
            .position(|line| line.contains("core_ryu.shortest32(float.to_bits32(x))"))
            .unwrap()
            + 1;
        let observe = |build: &BuildProduct| {
            let bytes = fs::read(&build.executable).unwrap();
            let parsed = hirsel_mod::Module::parse(&bytes).unwrap();
            assert_eq!(parsed.header.backend, hirsel_mod::Backend::Llvm);
            let recipe = runtime_serving_recipe(&release);
            let digest = hirsel_mod::digest(&bytes);
            let denied = PackedImage::open(restricted, recipe, &bytes, digest)
                .err()
                .expect("registration requires runtime imports");
            let image = PackedImage::open(installer, recipe, &bytes, digest).unwrap();
            let (site, bytes) = ContainedWorker::scope(|worker| {
                let slot = PackedSlot::new(installer.loader());
                let staged = slot.stage(worker, 0, &image, 64 << 20, 1 << 20).unwrap();
                let [entry] = staged.entries() else {
                    panic!("application registration did not run");
                };
                let receipt = (entry.steps, entry.bytes);
                staged.abandon(worker).unwrap();
                receipt
            })
            .unwrap();
            assert_eq!(
                packed_std_site(parsed.sites(), site),
                ("@toolchain/std@1/float.hirsel", caller_line)
            );
            assert!(bytes > 65536, "the fixed calls must spend steps");
            (
                parsed.imports().collect::<BTreeSet<_>>(),
                denied,
                bytes - 65536,
            )
        };
        let (built_imports, built_denied, built_steps) = observe(&built);
        if name == "first" {
            let mut reference = options.clone();
            reference.cas = member.join("core-ir-cas");
            reference.output = member.join("core-ir.mod");
            let (reference, trace) =
                capture_std_only(|| release.assemble_place_module(&host, &lease, &reference));
            let reference = reference.unwrap();
            assert!(trace.residual_roots.contains(&runner));
            assert!(trace.residual_roots.contains(&store));
            assert!(reference.compiled > 0);
            let (ref_imports, ref_denied, ref_steps) = observe(&reference);
            assert_eq!(built_denied, ref_denied);
            assert_eq!(built_steps, ref_steps);
            let class_mask = |rows: &BTreeSet<u32>| {
                let classes: Vec<_> = rows
                    .iter()
                    .map(|&row| hirsel_mod::ROWS[row as usize].1)
                    .collect();
                hirsel_mod::Mask::of(&classes)
            };
            let is_authority_row = |row: u32| {
                !matches!(
                    hirsel_mod::ROWS[row as usize].1,
                    hirsel_mod::Class::Pure | hirsel_mod::Class::Metered
                ) || hirsel_mod::private_runner_row(row)
            };
            let authority_rows = |rows: &BTreeSet<u32>| {
                rows.iter()
                    .copied()
                    .filter(|&row| is_authority_row(row))
                    .collect::<BTreeSet<_>>()
            };
            assert_eq!(class_mask(&built_imports), class_mask(&ref_imports));
            assert_eq!(authority_rows(&built_imports), authority_rows(&ref_imports));
            assert!(
                ref_imports.is_subset(&built_imports),
                "prebuilt packed partitions dropped reference imports: {:?}",
                ref_imports.difference(&built_imports).collect::<Vec<_>>(),
            );
            for &extra in built_imports.difference(&ref_imports) {
                assert!(
                    !is_authority_row(extra),
                    "unexpected non-pure/metered extra import row {extra} ({:?})",
                    hirsel_mod::ROWS[extra as usize],
                );
            }
        }

        if name == "second" {
            let (refused, trace) = capture_installed(Some(caller.clone()), || {
                release.assemble_place_module(&host, &lease, &options)
            });
            assert!(
                matches!(refused, Err(NativeStop::Entry(reason)) if reason == INSTALLED_REFUSED)
            );
            assert_eq!(trace.mismatch.as_ref(), Some(&caller));
            assert_eq!(trace.installed_reads, 0);
        }
    }
}

fn admit_packed_std_member<'a>(
    receiver: &'a crate::code_admission::AdmissionStore,
    code: &crate::code_store::CodeStore,
    root: ContentHash,
) -> crate::code_admission::AdmittedRelease<'a, crate::code_admission::RuntimeRelease> {
    use crate::code_admission::{ControlConnection, NativeSemantics, Verdicts, send_release_until};
    use std::{
        os::unix::net::UnixStream,
        time::{Duration, Instant},
    };

    let limits = crate::code_admission::limits::control_limits();
    let deadline = Instant::now() + Duration::from_secs(120);
    let (client, peer) = UnixStream::pair().unwrap();
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            let mut client = client;
            send_release_until(&mut client, code, root, &limits, deadline)
        });
        let mut connection = ControlConnection::local(peer);
        let admitted = receiver
            .admit_for_runtime(
                &mut connection,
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
        connection.finished(deadline).unwrap();
        sender.join().unwrap().unwrap();
        admitted
    })
}

fn packed_std_site(table: &[u8], site: u64) -> (&str, usize) {
    use hirsel_core_layout::source_positions::{
        POINTS_TAG, SOURCE_ROW_BYTES, point_position, validate_source_table,
    };
    let (count, body) = validate_source_table(table).unwrap();
    let (rows, _) = body[..count * SOURCE_ROW_BYTES].as_chunks::<SOURCE_ROW_BYTES>();
    let word = |row: &[u8], at: usize| u64::from_le_bytes(row[at..at + 8].try_into().unwrap());
    let row = &rows[rows.partition_point(|row| word(row, 32) <= site) - 1];
    let view = |at| {
        let start = word(row, at) as usize;
        &body[start..start + word(row, at + 8) as usize]
    };
    let path = std::str::from_utf8(view(0)).unwrap();
    let (&tag, points) = view(16).split_first().unwrap();
    assert_eq!(tag, POINTS_TAG);
    let (line, _) = point_position(points, (site - word(row, 32)) as usize).unwrap();
    (path, line)
}
