use crate::owner_publications::OwnerPublications;
use hirsel_compiler::{Caps, PublishRequest, Refusal};
use hirsel_core_driver::code_admission::limits::control_limits as limits;
use hirsel_core_driver::code_admission::{NativeSemantics, admit_bundle};
use hirsel_core_driver::test_fixtures::native_options;
use hirsel_core_driver::{Backend, CheckRequest, Driver, LibraryInput, Meter, PackageProduct};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{FuncId, address::Group};
use hirsel_core_layout::OutputKind;
use hirsel_core_resolve::CorpusManifest;
use hirsel_rt_kernel::{
    Context,
    run_stop::{Execution, run_contained_worker},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    mem::MaybeUninit,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy)]
#[repr(transparent)]
struct Answer(unsafe extern "C" fn(*mut Context, *mut u64, u64) -> u8);

// SAFETY: this is the PACK-15 C ABI for the closed fn(u64) -> u64 signature.
unsafe impl hirsel_code::Signature for Answer {
    const DIGEST: ContentHash = ContentHash([
        0x25, 0x1c, 0xec, 0xad, 0x48, 0x77, 0x97, 0x95, 0xf1, 0xb8, 0x92, 0xf4, 0x78, 0xfc, 0x6e,
        0x5a, 0xe2, 0xf9, 0xb8, 0xba, 0x9e, 0x3c, 0xab, 0x1f, 0xfc, 0xac, 0x67, 0x56, 0x84, 0x6a,
        0x4b, 0x71,
    ]);
}

/// The repository root, the dev driver, the `store_tool` helper and the `store_desk` helper.
fn store_tool(work: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let driver = root.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    let tool = build_helper(
        &root,
        &driver,
        work,
        "platform@1/store_tool/main",
        &[
            "--grant",
            "Clock",
            "--grant",
            "Random",
            "--grant",
            "Tasks",
            "--grant",
            "Stdout",
            "--grant",
            "Stderr",
            "--dir",
            "/dev/fd/8",
            "--dir",
            "/dev/fd/9",
        ],
        "store-tool",
    );
    let desk = build_helper(
        &root,
        &driver,
        work,
        "platform@1/store_desk/main",
        &[
            "--grant",
            "Clock",
            "--grant",
            "Stdin",
            "--grant",
            "Stdout",
            "--grant",
            "Stderr",
            "--grant",
            "ReadOnlyDir=/dev/fd/8",
        ],
        "store-desk",
    );
    (root, driver, tool, desk)
}

fn build_helper(
    root: &Path,
    driver: &Path,
    work: &Path,
    entry: &str,
    grants: &[&str],
    name: &str,
) -> PathBuf {
    let options = native_options(hirsel_compiler_id::IDENTITY, Backend::Cranelift, work);
    let tool = work.join(name);
    let output = Command::new(driver)
        .arg("build")
        .arg(root.join("core/programs/platform"))
        .args(["--entry", entry, "--source-core", "--source-std"])
        .arg("--libraries")
        .arg(root.join("core"))
        .arg("--runtime")
        .arg(&options.runtime)
        .args(grants)
        .args(["--set", "build.root_limit=2147483648", "--store"])
        .arg(work.join("build-cache"))
        .arg("-o")
        .arg(&tool)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    tool
}

#[test]
fn restored_publication_keeps_its_member_and_refuses_private_hashes() {
    crate::openat2_required::require();
    let work = tempfile::tempdir().unwrap();
    let work = work.path();
    let (root, driver, tool, desk) = store_tool(work);
    let store = work.join("store");
    fs::create_dir(&store).unwrap();
    let options = native_options(hirsel_compiler_id::IDENTITY, Backend::Cranelift, work);
    let helper = root.join(std::env::var_os("HIRSEL_STORE_RETAIN").unwrap());
    let publications = OwnerPublications::open_with_tool(
        hirsel_compiler_id::IDENTITY,
        &store,
        1 << 29,
        tool.clone(),
        helper.clone(),
    )
    .unwrap();
    let limits = limits();
    let (dependency, take_down) =
        hirsel_cli_package::registry_laws::publication_dependency(&work.join("registry-cache"));
    let checked_source = |label: &str, add: u64| {
        let directory = work.join(label);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("hirsel.hcfg"),
            r#"pkg_v1.Package(name: "local/app",
    version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [],
    program: Some(Program(exports: Some([("answer", Export(function: "answer", role: Publish))]))))
"#,
        )
        .unwrap();
        fs::write(
            directory.join("main.hirsel"),
            format!(
                "pub fn main() -> Result[(), Exit] {{ Error(Exit(status: 99u8)) }}\n\
             pub fn answer(x: u64) -> u64 {{ sibling(x) + leaf.library.value() + {add}u64 }}\n\
             fn sibling(x: u64) -> u64 {{ x + 1u64 }}\n"
            ),
        )
        .unwrap();
        let mut package = hirsel_pkg_registry::package_resolve::open_directory(
            &directory,
            None,
            hirsel_core_driver::installation::installed_packages,
        )
        .unwrap();
        package
            .package
            .dependencies
            .push(dependency.package.clone());
        package
            .package
            .namespace
            .as_mut()
            .unwrap()
            .aliases
            .insert("leaf".into(), dependency.package.clone());
        let entry = package.entry;
        let mut packages = vec![
            PackageProduct::bundled_manifest(&root.join("core/core")),
            PackageProduct::bundled_std_manifest(&root.join("core/std")),
        ];
        packages.extend(package.dependencies);
        packages.push(dependency.clone());
        packages.push(package.package);
        let checked = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                CheckRequest {
                    manifest: package.manifest,
                    inputs: CorpusManifest {
                        core: hirsel_core_driver::package("core"),
                        packages,
                    },
                    store: work.join("checker-cache"),
                    library: LibraryInput::Sources,
                    entry: Some(entry.clone()),
                },
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            checked.accepted(),
            "{:?}",
            checked.diagnostics.iter().take(5).collect::<Vec<_>>()
        );
        let code = hirsel_core_driver::code_store::CodeStore::new(
            work.join(label).join("original-objects"),
        );
        let reached = checked.reachable_recipe(&entry, &options).unwrap();
        let publication = checked
            .publish_release(&entry, &reached, &options, &code, 0)
            .unwrap();
        let (key, rows) = original_inventory(&publication, &code);
        drop(reached);
        (checked, entry, key, rows)
    };
    let (old, old_entry, old_key, old_rows) = checked_source("old", 10);
    let (new, new_entry, new_key, new_rows) = checked_source("new", 30);
    let publish = |checked, entry, create, expected: hirsel_pkg::publication_closure::Key| {
        let mut request = None;
        let held = publications
            .publish(
                checked,
                entry,
                &options,
                &limits,
                create,
                |root, exports| {
                    assert_eq!(root.0, expected.digest);
                    let [export] = exports else {
                        panic!("expected one declared Publish export")
                    };
                    request = Some(PublishRequest {
                        recipe: root,
                        name: export.name.clone(),
                        address: export.address,
                        signature: export.signature,
                    });
                    true
                },
            )
            .unwrap();
        (held, request.unwrap())
    };
    let (old_hold, old_request) = publish(&old, &old_entry, true, old_key);
    let before = store_account(&desk, &store);
    let denied = publications
        .publish(
            &new,
            &new_entry,
            &options,
            &limits,
            false,
            |root, exports| {
                assert_eq!(root.0, new_key.digest);
                assert_eq!(exports.len(), 1);
                assert_eq!(exports[0].name, "answer");
                false
            },
        )
        .unwrap_err();
    assert_eq!(denied.to_string(), "Publish authority denied");
    assert_eq!(store_account(&desk, &store), before);

    let omitted = *old_rows.keys().find(|&&key| key != old_key).unwrap();
    let mut missing = old_rows.clone();
    missing.remove(&omitted).unwrap();
    let (&unrelated, payload) = new_rows
        .iter()
        .find(|(key, _)| key.kind == 0 && !old_rows.contains_key(key))
        .unwrap();
    let mut extra = old_rows.clone();
    extra.insert(unrelated, payload.clone());
    refuse_bundle(
        &helper,
        &store,
        &limits,
        old_key,
        candidate(new_key, &new_rows),
        &format!("Hash({})", hirsel_core_ids::ContentHash(old_key.digest)),
    );
    refuse_bundle(
        &helper,
        &store,
        &limits,
        old_key,
        candidate(old_key, &missing),
        &format!("Missing({})", hirsel_core_ids::ContentHash(omitted.digest)),
    );
    refuse_bundle(
        &helper,
        &store,
        &limits,
        old_key,
        candidate(old_key, &extra),
        &format!("Extra({})", hirsel_core_ids::ContentHash(unrelated.digest)),
    );
    let reopened = OwnerPublications::open_with_tool(
        hirsel_compiler_id::IDENTITY,
        &store,
        1 << 29,
        tool.clone(),
        helper.clone(),
    )
    .unwrap();
    assert_eq!(store_account(&desk, &store), before);
    assert_inventory(
        &reopened.resolve(&old_hold, &limits).unwrap(),
        old_key,
        &old_rows,
    );
    let mut absent = old_hold.hold.clone();
    let version = u64::from_le_bytes(absent[16..].try_into().unwrap());
    absent[16..].copy_from_slice(&(version + 1).to_le_bytes());
    let absent = crate::owner_publications::RetainedPublication {
        recipe: old_hold.recipe,
        hold: absent,
    };
    assert_eq!(
        reopened.resolve(&absent, &limits).unwrap_err().to_string(),
        "RevisionUnknown"
    );
    drop(reopened);

    let (new_hold, new_request) = publish(&new, &new_entry, false, new_key);
    drop((old, new));
    drop(publications);
    for removed in [
        "old",
        "new",
        "build-cache",
        "checker-cache",
        "registry-cache",
    ] {
        if work.join(removed).exists() {
            fs::remove_dir_all(work.join(removed)).unwrap();
        }
    }
    let publications = OwnerPublications::open_with_tool(
        hirsel_compiler_id::IDENTITY,
        &store,
        1 << 29,
        tool,
        helper,
    )
    .unwrap();
    assert_inventory(
        &publications.resolve(&old_hold, &limits).unwrap(),
        old_key,
        &old_rows,
    );
    assert_inventory(
        &publications.resolve(&new_hold, &limits).unwrap(),
        new_key,
        &new_rows,
    );
    refuse_external_constructor(&root.join("core"), work);
    let policy = hirsel_compiler::ModulePolicy::bind(
        Caps::HOST,
        1,
        0,
        hirsel_compiler::DEFAULT_RETIRED_BYTES,
        hirsel_guard::limit().unwrap_or(hirsel_guard::DEFAULT_LIMIT),
    )
    .unwrap();
    let compiler = policy.service(driver, work.join("new-host"));
    let module_target = hirsel_code::TARGET.admits(OutputKind::Module);
    let start = |band_bytes| {
        hirsel_pack::start(hirsel_pack::config(
            0,
            hirsel_mod::Mask::PURE,
            band_bytes,
            8 << 20,
            policy.retired_code_bytes(),
        ))
    };
    let (loader, has_slab) = match module_target {
        Ok(()) => match start(16 << 20) {
            Ok(loader) => (loader, true),
            // PACK-5: a macOS process without a per-thread write window, such
            // as a virtual machine guest, has no slab and loads prelinked
            // images only.
            Err(hirsel_pack::Refused::Loader(hirsel_code::Refusal::Unsupported)) => {
                match hirsel_code::TARGET.os() {
                    hirsel_core_layout::Os::Macos => (start(0).unwrap(), false),
                    hirsel_core_layout::Os::Linux | hirsel_core_layout::Os::Ios => {
                        panic!("publication loader: Unsupported")
                    }
                }
            }
            Err(error) => panic!("publication loader: {error:?}"),
        },
        Err(_) => (start(0).unwrap(), false),
    };
    let run = |hold, request: &PublishRequest, expected| {
        let outcome = hirsel_pack::invoke_publication::<Answer, _, _>(
            &compiler,
            loader,
            request,
            |selected| selected == &old_request || selected == &new_request,
            |_| publications.resolve(hold, &limits),
            |code| {
                let mut value = MaybeUninit::<u64>::uninit();
                let status = run_u64(|ctx| {
                    code.with_entry(|adapter| {
                        // SAFETY: the result place and contained context live through the call.
                        unsafe { (adapter.0)(ctx, value.as_mut_ptr(), 5) }
                    })
                });
                assert_eq!(status, 0);
                // SAFETY: success initialized the typed result place.
                unsafe { value.assume_init() }
            },
        );
        match module_target {
            Ok(()) if has_slab => assert_eq!(outcome.unwrap(), expected),
            // The worker compiles the selected member; a host without a slab
            // refuses to load what no prelinked table holds.
            Ok(()) => assert!(
                matches!(
                    outcome,
                    Err(hirsel_pack::PublicationRefusal::Loader(
                        hirsel_code::Refusal::NotPrelinked
                    ))
                ),
                "expected the restored publication to compile and its load to be refused: {outcome:?}"
            ),
            // PACK-3 refuses a target the compiler does not build, after
            // checking the member selected from the restored publication.
            Err(reason) => assert!(
                matches!(
                    outcome,
                    Err(hirsel_pack::PublicationRefusal::Compiler(
                        Refusal::Unsupported(ref message)
                    )) if message.trim_end() == reason
                ),
                "expected a typed refusal for the module target: {outcome:?}"
            ),
        }
    };
    run(&new_hold, &new_request, 43);
    take_down(&work.join("fresh-registry-cache"));
    run(&old_hold, &old_request, 23);
    let bundle = publications.resolve(&old_hold, &limits).unwrap();
    let release = admit_bundle(
        hirsel_compiler_id::IDENTITY,
        &bundle,
        old_hold.recipe,
        &limits,
        &NativeSemantics,
    )
    .unwrap();
    let recipe = release.recipe();
    let private = release
        .groups()
        .iter()
        .enumerate()
        .find_map(|(g, group)| {
            group.members.iter().enumerate().find_map(|(i, member)| {
                let index = recipe
                    .bodies
                    .binary_search_by_key(&member.body, |row| row.body.hash)
                    .unwrap();
                let identity = release.body_identity(index).unwrap();
                (identity.definition.0.name == "sibling")
                    .then(|| Group::member_address(release.group_hash(g), i as u32))
            })
        })
        .unwrap();
    let private_request = PublishRequest {
        address: private,
        ..old_request.clone()
    };
    assert!(
        matches!(compiler.compile_publication(&private_request, &bundle),
        Err(Refusal::ToolRefusal(message)) if message.contains("requested hash is not a Publish export"))
    );
    let main = recipe
        .exports
        .iter()
        .find(|export| export.is_serve())
        .unwrap();
    let serve_request = PublishRequest {
        name: main.name.clone(),
        address: main.address,
        signature: main.signature,
        ..old_request.clone()
    };
    assert!(
        matches!(compiler.compile_publication(&serve_request, &bundle),
        Err(Refusal::ToolRefusal(message)) if message.contains("requested hash is not a Publish export"))
    );
    publications.release(&old_hold).unwrap();
    assert_eq!(
        publications
            .resolve(&old_hold, &limits)
            .unwrap_err()
            .to_string(),
        "RevisionUnknown"
    );
    run(&new_hold, &new_request, 43);
}

type Key = hirsel_pkg::publication_closure::Key;
type Rows = BTreeMap<Key, Vec<u8>>;

fn original_inventory(
    publication: &hirsel_core_driver::Publication,
    code: &hirsel_core_driver::code_store::CodeStore,
) -> (Key, Rows) {
    use hirsel_core_driver::code_store::ObjectKind::{
        Annex, Body, ForeignArchive, Group, Recipe, Value,
    };
    let recipe = publication.recipe();
    let root = publication.root();
    let rows = recipe
        .groups
        .iter()
        .map(|row| (Group, row.hash))
        .chain(recipe.packs.iter().map(|row| (Body, row.hash)))
        .chain(
            recipe
                .bodies
                .iter()
                .filter(|row| row.pack.is_none())
                .flat_map(|row| [(Body, row.body.hash), (Annex, row.annex.hash)]),
        )
        .chain(recipe.values.iter().map(|row| (Value, row.hash)))
        .chain(
            recipe
                .foreign_archives
                .iter()
                .map(|row| (ForeignArchive, row.hash)),
        )
        .chain([(Recipe, root)])
        .map(|(kind, hash)| {
            (
                Key {
                    kind: kind.code(),
                    digest: hash.0,
                },
                fs::read(code.path(kind, hash)).unwrap(),
            )
        })
        .collect();
    (
        Key {
            kind: Recipe.code(),
            digest: root.0,
        },
        rows,
    )
}

fn candidate(root: Key, rows: &Rows) -> Vec<u8> {
    use hirsel_pkg::publication_closure::{write_bundle_prefix, write_member_prefix};
    let mut bundle = Vec::new();
    write_bundle_prefix(&mut bundle, root, rows.len()).unwrap();
    for (key, row) in rows {
        write_member_prefix(&mut bundle, *key, row.len()).unwrap();
        bundle.extend_from_slice(row);
    }
    bundle
}

fn assert_inventory(bundle: &[u8], root: Key, expected: &Rows) {
    use hirsel_pkg::publication_closure::BundleReader;
    let mut reader = BundleReader::open(bundle, bundle.len()).unwrap();
    assert_eq!(reader.key(|_| true).unwrap(), root);
    assert_eq!(reader.number().unwrap(), expected.len());
    for (key, original) in expected {
        let (found, width, mut payload) = reader.entry(|_| true).unwrap();
        assert_eq!(found, *key);
        assert_eq!(width, original.len());
        let mut stored = Vec::new();
        payload.read_to_end(&mut stored).unwrap();
        assert_eq!(&stored, original, "payload at {key:?}");
    }
    assert_eq!(reader.end().unwrap(), bundle.len());
}

fn refuse_bundle(
    helper: &Path,
    store: &Path,
    limits: &hirsel_core_driver::code_admission::AdmissionLimits,
    root: Key,
    bundle: Vec<u8>,
    refusal: &str,
) {
    let directory = fs::File::open(store).unwrap();
    directory.lock().unwrap();
    let mut child = crate::operator_cli::store_process::retain_command(helper, &directory)
        .unwrap()
        .args(hirsel_core_driver::store_retain::protocol::arguments(
            hirsel_compiler_id::IDENTITY,
            root,
            1 << 29,
            limits,
            false,
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&bundle).unwrap();
    let outcome = child.wait_with_output().unwrap();
    assert_eq!(outcome.status.code(), Some(65), "{outcome:?}");
    assert!(outcome.stdout.is_empty(), "{outcome:?}");
    assert_eq!(
        String::from_utf8(outcome.stderr).unwrap().trim(),
        format!("CAC-2: {refusal}")
    );
}

fn store_account(desk: &Path, store: &Path) -> [String; 2] {
    let directory = fs::File::open(store).unwrap();
    let output = crate::operator_cli::store_process::desk_command_for(desk, &directory)
        .unwrap()
        .arg("stats")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let stats = String::from_utf8(output.stdout).unwrap();
    ["store ", "table hirsel.publications"].map(|prefix| {
        stats
            .lines()
            .find(|line| line.starts_with(prefix))
            .unwrap_or_else(|| panic!("{stats}"))
            .into()
    })
}

fn refuse_external_constructor(libraries: &Path, work: &Path) {
    let probe = work.join("opaque-probe");
    fs::create_dir(&probe).unwrap();
    fs::write(
        probe.join("hirsel.hcfg"),
        r#"pkg_v1.Package(
    name: "local/opaque", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
)"#,
    )
    .unwrap();
    fs::write(
        probe.join("main.hirsel"),
        r#"pub fn main() -> Result[(), Exit] { Ok(()) }

pub fn construct(root: store.PublicationKey) -> store.AdmittedPublication {
    store.AdmittedPublication(root, members: list.new())
}

pub fn decode(wire: Bytes) -> store.AdmittedPublication {
    let codec: std.codec.Codec[store.AdmittedPublication] = std.codec.of()
    result.unwrap(std.codec.decode(codec, wire))
}
"#,
    )
    .unwrap();
    let store = hirsel_pkg_registry::package_resolve::open_directory(
        &libraries.join("programs/store"),
        Some(libraries),
        hirsel_core_driver::installation::installed_packages,
    )
    .unwrap();
    let mut app = hirsel_pkg_registry::package_resolve::open_directory(
        &probe,
        None,
        hirsel_core_driver::installation::installed_packages,
    )
    .unwrap();
    for name in [
        hirsel_core_driver::package("std"),
        store.package.package.clone(),
    ] {
        app.package.dependencies.push(name.clone());
        app.package
            .namespace
            .as_mut()
            .unwrap()
            .aliases
            .insert(name.name.clone(), name);
    }
    let mut packages = vec![
        PackageProduct::bundled_manifest(&libraries.join("core")),
        PackageProduct::bundled_std_manifest(&libraries.join("std")),
    ];
    packages.extend(store.dependencies);
    packages.extend([store.package, app.package]);
    let checked = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            CheckRequest {
                manifest: app.manifest,
                inputs: CorpusManifest {
                    core: hirsel_core_driver::package("core"),
                    packages,
                },
                store: work.join("opaque-checker"),
                library: LibraryInput::Sources,
                entry: Some(app.entry),
            },
            &mut Meter::new(false),
        )
        .unwrap();
    let diagnostics = checked.machine_diagnostics().unwrap();
    let reported = || serde_json::to_string(&diagnostics).unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|row| row.rule.as_deref() == Some("PROG-2")
                && row.primary.as_ref().and_then(|p| p.line) == Some(4)),
        "{}",
        reported()
    );
    assert!(
        diagnostics.iter().any(|row| matches!(
            row.primary.as_ref().and_then(|p| p.line),
            Some(8 | 9)
        ) && row.message.to_ascii_lowercase().contains("codec")),
        "{}",
        reported()
    );
}

fn run_u64<F: FnOnce(*mut Context) -> u8>(body: F) -> u8 {
    unsafe extern "C" fn call<F: FnOnce(*mut Context) -> u8>(
        ctx: *mut Context,
        config: *const hirsel_rt_kernel::process::Config,
        _: *mut hirsel_rt_kernel::process::MainResult,
    ) -> u8 {
        // SAFETY: config is the live config below and state points to its closure.
        unsafe { (&mut *(*config).state.cast::<Option<F>>()).take().unwrap()(ctx) }
    }
    unsafe extern "C" fn silent(_: *mut u8, _: *const u8, _: usize) {}
    let mut body = Some(body);
    let config = hirsel_rt_kernel::process::Config {
        launch: std::ptr::null(),
        describe_output: None,
        root_limit: 1 << 20,
        args: std::ptr::null(),
        args_len: 0,
        grants: std::ptr::null(),
        grants_len: 0,
        provider: std::ptr::null(),
        state: (&raw mut body).cast(),
        diagnostic: silent,
        describe: None,
        scheduler: Default::default(),
        stop_fd: 2,
        capabilities: std::ptr::null(),
        capabilities_len: 0,
        close_grants: None,
    };
    // SAFETY: body and config live until the contained runtime returns.
    unsafe { run_contained_worker(&Execution::contained(), &config, call::<F>).unwrap() }
}
