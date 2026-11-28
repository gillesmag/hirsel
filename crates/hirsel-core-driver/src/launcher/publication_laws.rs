use crate::code_admission::{NativeSemantics, OwnerPublications, admit_bundle};
use crate::launcher::admit::limits;
use crate::native::tests::native_options;
use crate::{Backend, CheckRequest, Driver, LibraryInput, Meter, PackageProduct};
use hirsel_compiler::{Caps, PublishRequest, Refusal, Service};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{FuncId, address::Group, release_recipe::Role};
use hirsel_core_resolve::CorpusManifest;
use hirsel_core_rt::{
    Context, process,
    run_stop::{Execution, run_contained_worker},
};
use std::{
    fs,
    mem::MaybeUninit,
    path::{Path, PathBuf},
    process::Command,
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

pub(in crate::launcher) fn store_tool(work: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let driver = root.join(std::env::var_os("HIRSEL_DEV_TEST_DRIVER").unwrap());
    let options = native_options(Backend::Cranelift, work);
    let tool = work.join("store-tool");
    let output = Command::new(&driver)
        .arg("build")
        .arg(root.join("core/programs/platform"))
        .args([
            "--entry",
            "platform@1/store_tool/main",
            "--source-core",
            "--source-std",
        ])
        .arg("--libraries")
        .arg(root.join("core"))
        .arg("--runtime")
        .arg(&options.runtime)
        .args([
            "--grant", "Clock", "--grant", "Random", "--grant", "Tasks", "--grant", "Stdout",
            "--grant", "Stderr",
        ])
        .args(["--dir", "/dev/fd/3", "--dir", "/dev/fd/4"])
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
    (root, driver, tool)
}

#[test]
fn restored_publication_keeps_its_member_and_refuses_private_hashes() {
    let work = tempfile::tempdir().unwrap();
    let work = work.path();
    let (root, driver, tool) = store_tool(work);
    let store = work.join("store");
    fs::create_dir(&store).unwrap();
    let options = native_options(Backend::Cranelift, work);
    let publications = OwnerPublications::open_with_tool(&store, 1 << 29, tool.clone()).unwrap();
    let limits = limits();
    let (dependency, take_down) =
        crate::registry_route::laws::publication_dependency(&work.join("registry-cache"));
    let publish = |label: &str, add: u64, create: bool| {
        let directory = work.join(label);
        fs::create_dir(&directory).unwrap();
        fs::write(
            directory.join("hirsel.hcfg"),
            r#"pkg_v1.Package(name: "local/app",
    version: "1.0.0", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [],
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
        let mut package = crate::package_dir::PackageDir::open(&directory).unwrap();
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
        let checked = Driver::default()
            .check(
                CheckRequest {
                    manifest: package.manifest,
                    inputs: CorpusManifest {
                        core: crate::package("core"),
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
        let mut request = None;
        let held = publications
            .publish(
                &checked,
                &entry,
                &options,
                &limits,
                create,
                |root, exports| {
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
    let (old_hold, old_request) = publish("old", 10, true);
    let (new_hold, new_request) = publish("new", 30, false);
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
    let publications = OwnerPublications::open_with_tool(&store, 1 << 29, tool).unwrap();
    let compiler = Service::new(driver, work.join("new-host"), Caps::HOST, 1, 0);
    let loader = hirsel_pack::start(hirsel_pack::config(
        0,
        hirsel_mod::Mask::PURE,
        16 << 20,
        8 << 20,
    ))
    .unwrap();
    let run = |hold, request: &PublishRequest| {
        hirsel_pack::invoke_publication::<Answer, _, _>(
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
        )
        .unwrap()
    };
    assert_eq!(run(&new_hold, &new_request), 43);
    take_down(&work.join("fresh-registry-cache"));
    assert_eq!(run(&old_hold, &old_request), 23);
    let bundle = publications.resolve(&old_hold, &limits).unwrap();
    let release = admit_bundle(&bundle, old_hold.recipe, &limits, &NativeSemantics).unwrap();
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
                let (body, _) = release.bodies().nth(index).unwrap();
                (body
                    .identity(FuncId(0), &hirsel_core_ir::decode::Debit::unlimited())
                    .unwrap()
                    .definition
                    .0
                    .name
                    == "sibling")
                    .then(|| Group::member_address(recipe.groups[g].hash, i as u32))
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
        .find(|export| export.role == Role::Serve)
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
    assert_eq!(run(&new_hold, &new_request), 43);
}

fn run_u64<F: FnOnce(*mut Context) -> u8>(body: F) -> u8 {
    unsafe extern "C" fn call<F: FnOnce(*mut Context) -> u8>(
        ctx: *mut Context,
        config: *const process::Config,
        _: *mut process::MainResult,
    ) -> u8 {
        // SAFETY: config is the live config below and state points to its closure.
        unsafe { (&mut *(*config).state.cast::<Option<F>>()).take().unwrap()(ctx) }
    }
    unsafe extern "C" fn silent(_: *mut u8, _: *const u8, _: usize) {}
    let mut body = Some(body);
    let config = process::Config {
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
