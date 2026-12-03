hirsel_guard::install!();

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn run(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    output.stdout
}

#[test]
fn sdk_ts_describes_a_library_place() {
    let package_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package_dir.join("../..").canonicalize().unwrap();
    let hirsel = package_dir
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let work = tempfile::tempdir().unwrap();
    let libraries = work.path().join("libraries");
    let fixture = packed_consumer_workspace(&root, &libraries);
    let source = root.join("sdk/client/tests/packed_consumer");
    let consumer = std::fs::read_to_string(source.with_extension("hirsel")).unwrap();
    let library = consumer
        .split_once("type Publisher:")
        .unwrap()
        .0
        .replace("type Handles", "pub type Handles")
        .replace("type Item", "pub type Item")
        .replace("fn place(", "pub fn place(");
    let place = fixture.join("place.hirsel");
    let config = fixture.join("hirsel.hcfg");
    let manifest = std::fs::read_to_string(source.with_extension("hcfg"))
        .unwrap()
        .replace("main.hirsel", "place.hirsel");
    let lock = || run(Command::new(&hirsel).arg("lock").arg(&fixture));
    std::fs::write(&place, &library).unwrap();
    std::fs::write(&config, &manifest).unwrap();
    lock();

    let sdk = |kind| {
        let mut command = Command::new(&hirsel);
        command
            .current_dir(&root)
            .args(["sdk", kind])
            .arg(&fixture)
            .args([
                "--locked",
                "--source-core",
                "--source-std",
                "--backend",
                "cranelift",
            ])
            .arg("--libraries")
            .arg(&libraries)
            .arg("--runtime")
            .arg(&runtime)
            .arg("--store")
            .arg(work.path().join("store"));
        command
    };
    let bindings = work.path().join("library");
    run(sdk("ts").arg("-o").arg(&bindings));
    let bytes = std::fs::read(bindings.join("manifest.json")).unwrap();
    assert_eq!(run(&mut sdk("json")), bytes);
    for (kind, directory, file) in [
        ("hirsel", "hirsel_place", "place.hirsel"),
        ("rust-remote", "rust_place", "Cargo.toml"),
        ("swift-remote", "SwiftPlace", "Package.swift"),
    ] {
        let out = work.path().join(directory);
        run(sdk(kind).arg("-o").arg(&out));
        assert!(out.join(file).is_file());
    }

    let wrapper = r#"
pub fn serve(a: Args, c: Clock) -> Result[(), Exit] waits {
    runner.launch_server(a, c, code.describe(place), code.describe(schema),
        scoped fn() -> Result[(), Exit] { fail("unexpected serving launch") })
}
"#;
    let program = |function: &str| {
        manifest.replacen(
            "    dependencies:",
            &format!("    program: Some(Program(module: Some(\"packed_consumer\"), function: Some(\"{function}\"), grants: Some([Clock]))),\n    dependencies:"),
            1,
        )
    };
    std::fs::write(&place, format!("{library}{wrapper}")).unwrap();
    std::fs::write(&config, program("serve")).unwrap();
    lock();
    let wrapped = work.path().join("wrapped");
    run(sdk("ts").arg("-o").arg(&wrapped));
    let read = |dir: &Path| -> Value {
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap()
    };
    let direct = read(&bindings);
    let via_wrapper = read(&wrapped);
    assert_eq!(direct["tables"], via_wrapper["tables"]);
    assert_eq!(direct["entries"], via_wrapper["entries"]);
    for file in ["codec.js", "codec.d.ts", "entries.d.ts", "place.d.ts"] {
        assert_eq!(
            std::fs::read(bindings.join(file)).unwrap(),
            std::fs::read(wrapped.join(file)).unwrap(),
            "{file}"
        );
    }

    let alternative = r#"
pub fn another(mut _registry: runner.Registry[(), Handles]) -> Result[(), runner.RegisterError] {
    Ok(())
}
"#;
    std::fs::write(&place, format!("{library}{alternative}")).unwrap();
    std::fs::write(&config, &manifest).unwrap();
    lock();
    let refused = work.path().join("refused");
    let result = sdk("ts").arg("-o").arg(&refused).output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("ambiguous Place registration; use --entry")
            && stderr.contains("local/sdk_test@1/packed_consumer/another")
            && stderr.contains("local/sdk_test@1/packed_consumer/place"),
        "{stderr}"
    );
    assert!(!refused.exists());
    let selected = run(sdk("json").args(["--entry", "local/sdk_test@1/packed_consumer/another"]));
    let selected: Value = serde_json::from_slice(&selected).unwrap();
    assert_eq!(selected["entries"], json!([]));
    assert_eq!(selected["tables"], direct["tables"]);

    std::fs::write(&config, program("place")).unwrap();
    lock();
    let named = run(&mut sdk("json"));
    let named: Value = serde_json::from_slice(&named).unwrap();
    assert_eq!(named["entries"], direct["entries"]);

    std::fs::write(&place, library.replace("pub fn place(", "fn place(")).unwrap();
    std::fs::write(&config, &manifest).unwrap();
    lock();
    let result = sdk("json").output().unwrap();
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success());
    assert!(
        stderr.contains("has no executable entry or public Runner Place registration"),
        "{stderr}"
    );
}

fn packed_consumer_workspace(root: &Path, libraries: &Path) -> std::path::PathBuf {
    let programs = libraries.join("programs");
    let fixture = programs.join("client");
    std::fs::create_dir_all(&fixture).unwrap();
    for name in ["core", "std"] {
        std::os::unix::fs::symlink(root.join("core").join(name), libraries.join(name)).unwrap();
    }
    for name in ["store", "runner"] {
        copy_tree(&root.join("core/programs").join(name), &programs.join(name));
    }
    std::fs::write(
        programs.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"store\", \"runner\", \"client\"])\n",
    )
    .unwrap();
    fixture
}

#[test]
fn sdk_manifest_round_trips_the_packed_consumer() {
    let package_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package_dir.join("../..").canonicalize().unwrap();
    let work = tempfile::tempdir().unwrap();
    let store = work.path().join("store");
    let libraries = work.path().join("libraries");
    let fixture = packed_consumer_workspace(&root, &libraries);
    let source = root.join("sdk/client/tests/packed_consumer");
    std::fs::copy(source.with_extension("hirsel"), fixture.join("main.hirsel")).unwrap();
    std::fs::copy(source.with_extension("hcfg"), fixture.join("hirsel.hcfg")).unwrap();

    let hirsel = package_dir
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let executable = work.path().join("server");
    run(Command::new(&hirsel)
        .current_dir(&root)
        .args([
            "build",
            "--source-core",
            "--source-std",
            "--backend",
            "cranelift",
        ])
        .arg(&fixture)
        .arg("--libraries")
        .arg(&libraries)
        .arg("--runtime")
        .arg(runtime)
        .args(["--entry", "local/sdk_test@1/packed_consumer/main"])
        .args([
            "--grant",
            "Stdout",
            "--grant",
            "Clock",
            "--grant",
            "Random",
            "--grant",
            "Tasks",
            "--grant",
            "Telemetry",
        ])
        .arg("--store")
        .arg(&store)
        .arg("-o")
        .arg(&executable));

    let bindings = work.path().join("bindings");
    run(Command::new(&hirsel)
        .args(["sdk", "ts"])
        .arg(&executable)
        .arg("-o")
        .arg(&bindings));
    let bytes = run(Command::new(&hirsel).args(["sdk", "json"]).arg(&executable));
    assert_eq!(
        bytes,
        std::fs::read(bindings.join("manifest.json")).unwrap()
    );

    let manifest: Value = serde_json::from_slice(&bytes).unwrap();
    let mut round_trip = serde_json::to_vec(&manifest).unwrap();
    round_trip.push(b'\n');
    assert_eq!(bytes, round_trip);

    assert_eq!(manifest["version"], 2);
    assert_eq!(manifest["launch"]["n_place"], "16777216");
    let tables = manifest["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 2);
    assert!(tables.iter().any(|table| table["name"] == "items"));
    let entries = manifest["entries"].as_array().unwrap();
    assert!(entries.iter().all(|entry| {
        entry["module"] == json!(["packed_consumer"])
            && entry["args_fp"].as_str().unwrap().parse::<u64>().is_ok()
            && entry["result_fp"].as_str().unwrap().parse::<u64>().is_ok()
    }));

    let unit = json!({"key": false, "root": [0], "definitions": []});
    let [reply, rows, room, recovered] = entries.as_slice() else {
        panic!("expected the four packed consumer entries: {entries:?}")
    };
    assert_eq!(recovered["name"], "packed_recovered");
    assert_eq!(recovered["kind"], "transact");
    assert_eq!(reply["name"], "packed_reply");
    assert_eq!(reply["kind"], "compute");
    assert_eq!(reply["args"], unit);
    assert_eq!(reply["slots"], json!([]));
    assert_eq!(
        reply["result"],
        json!({
            "key": false,
            "root": [19, 0],
            "definitions": [{
                "name": "local/sdk_test.packed_consumer.Reply",
                "arguments": [[5]],
                "kind": 1,
                "body": [
                    {"name": "Value", "removed": false, "fields": [[16, [16, [5]]], [6]]},
                    {"name": "Missing", "removed": false, "fields": []},
                    {"name": "Old", "removed": true, "fields": [[10], [14, [3]], [15, [6], [13]]]}
                ]
            }]
        })
    );
    assert_eq!(rows["name"], "packed_rows");
    assert_eq!(rows["kind"], "query");
    assert_eq!(rows["args"], unit);
    assert_eq!(rows["result"], unit);
    assert_eq!(
        rows["slots"],
        json!([{
            "name": "items",
            "kind": "table",
            "key": {"key": true, "root": [6], "definitions": []},
            "key_json": {"key": false, "root": [6], "definitions": []},
            "value": {
                "key": false,
                "root": [19, 0],
                "definitions": [{
                    "name": "local/sdk_test.packed_consumer.Item",
                    "arguments": [],
                    "kind": 0,
                    "body": [
                        {"name": "title", "removed": false, "type": [13]},
                        {"name": "done", "removed": false, "type": [1]}
                    ]
                }]
            }
        }])
    );
    // docs/spec/sdk.md: a room's slots are its declared slots, as for a
    // query, and only a room has `room` with its state and message value
    // codecs and the bounds packed_consumer.hirsel passes to runner.room.
    assert_eq!(room["name"], "packed_room");
    assert_eq!(room["kind"], "room");
    assert_eq!(room["args"], unit);
    assert_eq!(room["slots"], rows["slots"]);
    assert!(reply.get("room").is_none() && rows.get("room").is_none());
    assert_eq!(
        room["room"],
        json!({
            "state": {
                "key": false,
                "root": [19, 0],
                "definitions": [{
                    "name": "local/sdk_test.packed_consumer.Cursor",
                    "arguments": [],
                    "kind": 0,
                    "body": [
                        {"name": "x", "removed": false, "type": [5]},
                        {"name": "y", "removed": false, "type": [5]}
                    ]
                }]
            },
            "message": {
                "key": false,
                "root": [19, 0],
                "definitions": [{
                    "name": "local/sdk_test.packed_consumer.Note",
                    "arguments": [],
                    "kind": 1,
                    "body": [
                        {"name": "Ping", "removed": false, "fields": [[6]]},
                        {"name": "Text", "removed": false, "fields": [[13]]}
                    ]
                }]
            },
            "peers": 4,
            "spokes": 0,
            "state_max": 8,
            "message_max": 64
        })
    );
}

struct SwiftSdkFixture {
    work: tempfile::TempDir,
    root: PathBuf,
    path: PathBuf,
    source: String,
}

impl SwiftSdkFixture {
    fn command(&self, output: &Path) -> Command {
        let work = self.work.path();
        let mut command = Command::new(work.join("prefix/hirsel"));
        command
            .current_dir(&self.root)
            .env("XDG_CACHE_HOME", work.join("cache"))
            .args(["sdk", "swift"])
            .arg(self.path.parent().unwrap())
            .arg("--libraries")
            .arg(work.join("workspace/libraries"))
            .arg("--store")
            .arg(work.join("compiler-store"))
            .args(["--set", "build.root_limit=1073741824", "-o"])
            .arg(output);
        command
    }
}

fn swift_sdk_fixture() -> SwiftSdkFixture {
    use hirsel_core_layout::Target;
    use std::{fs, os::unix::fs::symlink};

    let package_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package_dir.join("../..").canonicalize().unwrap();
    let input = |name| {
        root.join(std::env::var_os(name).unwrap())
            .canonicalize()
            .unwrap()
    };
    let hirsel = package_dir
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap();
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("prefix");
    let kit = input("HIRSEL_SWIFT_LINK_KIT");
    let mac_embed = input("HIRSEL_SWIFT_MAC_EMBED");
    let mac_runtime = input("HIRSEL_SWIFT_MAC_RUNTIME");
    let ios = input("HIRSEL_SWIFT_IOS_EMBED");
    for apple in Target::ALL.into_iter().filter_map(Target::apple) {
        let mut install = Command::new(&hirsel);
        install
            .current_dir(&root)
            .args(["core-product", "--install"])
            .arg(&prefix)
            .args(["--target", apple.triple, "--link-kit"])
            .arg(&kit);
        if apple.family == "macos" {
            install
                .arg("--runtime")
                .arg(&mac_runtime)
                .arg("--embed-runtime")
                .arg(&mac_embed);
        } else {
            install
                .arg("--embed-runtime")
                .arg(ios.join(apple.triple).join("libhirsel_core_rt.a"));
        }
        run(&mut install);
    }

    let workspace = work.path().join("workspace");
    let package = workspace.join("app");
    let libraries = workspace.join("libraries");
    let programs = libraries.join("programs");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir_all(&programs).unwrap();
    for name in ["core", "std"] {
        symlink(root.join("core").join(name), libraries.join(name)).unwrap();
    }
    fs::write(
        workspace.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"store\", \"runner\", \"app\"])\n",
    )
    .unwrap();
    for name in ["runner", "store"] {
        let staged = workspace.join(name);
        copy_tree(&root.join("core/programs").join(name), &staged);
        symlink(staged, programs.join(name)).unwrap();
    }
    let manifest = fs::read_to_string(root.join("sdk/client/tests/packed_consumer.hcfg"))
        .unwrap()
        .replace("name: \"local/sdk_test\"", "name: \"local/swift_law\"")
        .replace(
            "(\"main.hirsel\", \"packed_consumer\")",
            "(\"main.hirsel\", \"main\")",
        );
    fs::write(package.join("hirsel.hcfg"), manifest).unwrap();
    let source = fs::read_to_string(root.join("sdk/client/tests/packed_consumer.hirsel")).unwrap();
    let path = package.join("main.hirsel");
    fs::write(&path, &source).unwrap();
    SwiftSdkFixture {
        work,
        root,
        path,
        source,
    }
}

#[test]
fn swift_sdk_writes_one_projection() {
    use hirsel_core_ids::embed::binding_projection;
    use hirsel_core_layout::Target;
    use sha2::{Digest, Sha256};
    use std::fs;

    let fixture = swift_sdk_fixture();
    let out = fixture.work.path().join("out");
    run(&mut fixture.command(&out));
    let apple_targets = Target::ALL.into_iter().filter_map(Target::apple);

    let projection = fs::read(out.join("projection.json")).unwrap();
    let decoded: Value = serde_json::from_slice(&projection).unwrap();
    assert_eq!(decoded["version"], 2);
    assert_eq!(decoded.as_object().unwrap().len(), 3);
    assert!(decoded.get("launch").is_none());
    let entries = decoded["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|e| e.get("revision").is_none()));
    assert_eq!(entries[0]["name"], "packed_reply");
    let enums = &entries[0]["result"]["definitions"][0]["body"];
    assert_eq!(enums[0]["fields"][0], json!([16, [16, [5]]]));

    let source_dir = out.join("Sources/SwiftLaw");
    let generated_entries = fs::read_to_string(source_dir.join("Entries.swift")).unwrap();
    let fingerprint: &[u8] = &Sha256::digest(&projection)[..];
    assert!(generated_entries.contains(&format!("let manifest_fp = Data({fingerprint:?})")));
    let codec = fs::read_to_string(source_dir.join("Place.swift")).unwrap();
    assert!(codec.contains("HirselNestedOption<Optional<UInt32>>"));
    assert!(codec.contains("RoomBinding(query: QueryBinding("));
    let runtime = fs::read_to_string(source_dir.join("EmbeddedPlace.swift")).unwrap();
    assert!(runtime.contains("client_bytes: UInt64 = 67_108_864"));
    assert!(runtime.contains("start_timeout_ms: UInt32 = 10_000"));

    let bundle = out.join("SwiftLawCore.xcframework");
    assert_eq!(
        fs::read_to_string(bundle.join("Info.plist")).unwrap(),
        include_str!("sdk_manifest/ExpectedInfo.plist")
    );
    for apple in apple_targets {
        let file = format!("manifests/{}.json", apple.xcframework_slice);
        let manifest = fs::read(out.join(file)).unwrap();
        let decoded: Value = serde_json::from_slice(&manifest).unwrap();
        assert_eq!(decoded["version"], 2);
        assert_eq!(decoded["launch"]["target"], apple.triple);
        assert_eq!(decoded["launch"]["digest"], json!([]));
        assert!(decoded["entries"].as_array().unwrap().iter().all(|entry| {
            entry["revision"]
                .as_array()
                .is_some_and(|bytes| bytes.len() == 32)
        }));
        assert_eq!(projection, binding_projection(&manifest).unwrap());
        let slice = bundle.join(apple.xcframework_slice);
        let archive = fs::read(slice.join("libswift_law.a")).unwrap();
        let embedded_manifest = manifest_in_archive(&archive);
        assert_eq!(manifest, embedded_manifest);
        let digest: &[u8] = &Sha256::digest(&archive)[..];
        assert!(generated_entries.contains(&format!("Data({digest:?})")));
        let header = fs::read_to_string(slice.join("Headers/hirsel_product.h")).unwrap();
        assert!(header.contains("(const volatile uint8_t *)"));
        let helper = header
            .lines()
            .find_map(|line| line.strip_prefix("static inline void "))
            .unwrap()
            .split_once('(')
            .unwrap()
            .0;
        assert!(generated_entries.contains(&format!("{helper}()")));
        let prefix = helper
            .strip_prefix("hirsel_embed_v3_require_anchor_")
            .unwrap();
        check_archive_exports(&archive, prefix);
        let module = fs::read_to_string(slice.join("Headers/module.modulemap")).unwrap();
        assert!(module.contains("link framework \"CoreFoundation\""));
        assert!(module.contains("link framework \"Security\""));
    }
}

#[test]
fn swift_sdk_refuses_target_dependent_entries() {
    let fixture = swift_sdk_fixture();
    let changed = fixture.source.replace(
        "    runner.compute(mut registry, code.describe(packed_reply), 1024u64, runner.DEFAULT_STEPS)?",
        "    if target.os == (Macos : target.Os) {\n        runner.compute(mut registry, code.describe(packed_reply), 1024u64, runner.DEFAULT_STEPS)?\n    }",
    );
    assert_ne!(changed, fixture.source);
    std::fs::write(&fixture.path, changed).unwrap();
    let refused = fixture.work.path().join("refused");
    let result = fixture.command(&refused).output().unwrap();
    assert!(!result.status.success());
    let error = String::from_utf8_lossy(&result.stderr);
    assert!(
        error.contains("TargetDependentEntries(aarch64-apple-darwin, aarch64-apple-ios)"),
        "{error}"
    );
    assert!(!refused.exists());
}

fn check_archive_exports(archive: &[u8], prefix: &str) {
    use hirsel_core_ids::embed::EXPORTS_V2;
    use object::read::archive::ArchiveFile;
    use object::{Object, ObjectSymbol};

    let file = ArchiveFile::parse(archive).unwrap();
    for member in file.members() {
        let member = member.unwrap();
        let object = object::File::parse(member.data(archive).unwrap()).unwrap();
        assert!(
            !object.symbols().any(|symbol| {
                symbol.is_undefined() && matches!(symbol.name(), Ok("_hirsel_core_sites_origin"))
            }),
            "unscoped Mach-O subtractor in {:?}",
            member.name(),
        );
    }
    let anchor = format!("_hirsel_embed_v3_anchor_{prefix}");
    let member = file
        .members()
        .map(Result::unwrap)
        .find(|member| member.name() == b"exports.o")
        .unwrap();
    let object = object::File::parse(member.data(archive).unwrap()).unwrap();
    let symbols = object
        .symbols()
        .filter(|symbol| symbol.is_definition())
        .map(|symbol| symbol.name().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(symbols.contains(anchor.as_str()));
    for name in EXPORTS_V2 {
        assert!(
            symbols.contains(format!("_{name}").as_str()),
            "missing {name}"
        );
    }
}

fn manifest_in_archive(archive: &[u8]) -> &[u8] {
    use object::read::archive::ArchiveFile;
    use object::{Object, ObjectSection};
    let file = ArchiveFile::parse(archive).unwrap();
    for member in file.members() {
        let member = member.unwrap();
        let object = object::File::parse(member.data(archive).unwrap()).unwrap();
        if let Some(section) = object.section_by_name("__hirsel_sdk") {
            return section.data().unwrap();
        }
    }
    panic!("archive has no SDK manifest")
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn sdk_hirsel_compiles_and_round_trips_a_real_place() {
    let package_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = package_dir.join("../..").canonicalize().unwrap();
    let hirsel = package_dir
        .join(env!("CARGO_BIN_EXE_hirsel"))
        .canonicalize()
        .unwrap();
    let runtime = root.join(std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").unwrap());
    let work = tempfile::tempdir().unwrap();
    let store = work.path().join("store");
    let libraries = work.path().join("libraries");
    let place_dir = packed_consumer_workspace(&root, &libraries);

    let place_src = r#"
pub type Item: codec + key + shareable + send {
    title: String,
    done: bool,
}

pub type UpdateEvent: codec + key + shareable + send {
    id: u32,
    note: String,
}

type ServerOnlySecret: shareable + send {
    clock: Clock,
    salt: u64,
}

pub type Handles: shareable + send {
    ranked: store.Table[(u32, std.codec.Desc[String]), Item],
    counter: store.Cell[u64],
    notes: store.Table[u32, Option[String]],
}

pub fn schema(mut declaration: store.Declare) -> Result[Handles, store.Error] {
    let ranked_decl = store.declare_table(mut declaration, "ranked", (std.codec.key_of() : std.codec.Key[(u32, std.codec.Desc[String])]), (std.codec.of() : std.codec.Codec[Item]))?
    let ranked = store.finish(mut declaration, take ranked_decl)?
    let counter = store.declare_cell(mut declaration, "counter", (std.codec.of() : std.codec.Codec[u64]))?
    let notes_decl = store.declare_table(mut declaration, "notes", std.codec.key_u32(), (std.codec.of() : std.codec.Codec[Option[String]]))?
    let notes = store.finish(mut declaration, take notes_decl)?
    Ok(Handles(ranked: take ranked, counter: take counter, notes: take notes))
}

fn ranked_table(h: Handles) -> store.Table[(u32, std.codec.Desc[String]), Item] { clone(h.ranked) }
fn counter_cell(h: Handles) -> store.Cell[u64] { clone(h.counter) }
fn notes_table(h: Handles) -> store.Table[u32, Option[String]] { clone(h.notes) }

fn board_slots() -> Result[runner.Slots[Handles], runner.RegisterError] {
    let mut s: runner.Slots[Handles] = runner.slots()
    runner.slot(mut s, "ranked", code.describe(ranked_table))?
    runner.slot_cell(mut s, "counter", code.describe(counter_cell))?
    runner.slot(mut s, "notes", code.describe(notes_table))?
    Ok(take s)
}

fn board(_tx: store.Tx, h: Handles, take _arg: ()) -> Result[runner.Answer[()], Capacity] {
    let mut c = runner.covers()
    result.unwrap(runner.cover(mut c, "ranked", h.ranked, Unbounded, Unbounded))
    result.unwrap(runner.cover_cell(mut c, "counter", h.counter))
    result.unwrap(runner.cover(mut c, "notes", h.notes, Unbounded, Unbounded))
    Ok(runner.Answer(value: (), covers: take c))
}

fn add_item(mut _tx: store.Tx, _h: Handles, _c: runner.Caller, take item: Item) -> Result[u32, String] {
    if item.done {
        return Ok(2u32)
    }
    Ok(1u32)
}

fn updates(_tx: store.Tx, _h: Handles, _c: runner.Caller, take _topic: ()) -> Result[runner.Access[()], Capacity] {
    Ok(Allow(runner.Answer(value: (), covers: runner.covers())))
}

fn secret_salt(s: ServerOnlySecret) -> u64 { s.salt + 41u64 }

fn secret_ping(g: ServerOnlySecret, _c: runner.Caller, take x: u64) -> Result[u64, Capacity] waits {
    host.sleep_until(g.clock, 1u64)
    Ok(x + secret_salt(g))
}

pub fn place(mut r: runner.Registry[ServerOnlySecret, Handles]) -> Result[(), runner.RegisterError] {
    let slots = board_slots()?
    runner.query(mut r, code.describe(board), take slots, 65536u64, runner.DEFAULT_STEPS)?
    runner.transact_recovered(mut r, code.describe(add_item), 65536u64, runner.DEFAULT_STEPS)?
    runner.event(mut r, runner.feed(code.describe(updates), (std.codec.of() : std.codec.Codec[UpdateEvent])), runner.slots(), 65536u64, runner.DEFAULT_STEPS)?
    runner.granted(mut r, code.describe(secret_ping), 65536u64, runner.DEFAULT_STEPS)
}
"#;
    let place_manifest = r#"pkg_v1.Package(
    name: "local/server_place",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("place.hirsel", "main")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Path(package: "store", major: 1, path: "../store", authority: [Dir, Clock, Random, Telemetry, Tasks])),
        ("runner", Path(package: "runner", major: 1, path: "../runner", authority: [Dir, Net, Clock, Random, Stderr, Process, Tasks, Args, Secret, Cred, Telemetry])),
    ],
)
"#;
    std::fs::write(place_dir.join("place.hirsel"), place_src).unwrap();
    std::fs::write(place_dir.join("hirsel.hcfg"), place_manifest).unwrap();
    run(Command::new(&hirsel).arg("lock").arg(&place_dir));

    // Generate native Hirsel bindings into an isolated remote workspace (no server_place, no store!).
    let remote_ws = work.path().join("remote_ws");
    let place_sdk = remote_ws.join("place_sdk");
    run(Command::new(&hirsel)
        .current_dir(&root)
        .args(["sdk", "hirsel"])
        .arg(&place_dir)
        .args([
            "--locked",
            "--source-core",
            "--source-std",
            "--backend",
            "cranelift",
        ])
        .arg("--libraries")
        .arg(&libraries)
        .arg("--runtime")
        .arg(&runtime)
        .arg("--store")
        .arg(&store)
        .arg("-o")
        .arg(&place_sdk));

    let gen_manifest = std::fs::read_to_string(place_sdk.join("hirsel.hcfg")).unwrap();
    let gen_source = std::fs::read_to_string(place_sdk.join("place.hirsel")).unwrap();
    assert!(gen_manifest.contains("name: \"local/place_sdk\""));
    assert!(!gen_manifest.contains("store"));
    assert!(!gen_manifest.contains("server_place"));
    for forbidden in [
        "type ServerOnlySecret",
        "type Handles",
        "secret_salt",
        "runner.Slots",
        "runner.table_slot",
        "store.",
    ] {
        assert!(
            !gen_source.contains(forbidden),
            "leaked {forbidden} into generated Hirsel SDK"
        );
    }

    // Separate remote UI consumer workspace compiled against the installed toolchain:
    // ONLY std, runner, and generated place_sdk (no server_place, no store).
    let install_seed = root
        .join(std::env::var_os("HIRSEL_PLACE_TEST_INSTALL").unwrap())
        .canonicalize()
        .unwrap();
    let install_prefix = work.path().join("install");
    run(Command::new("/bin/sh")
        .args([
            "-c",
            "mkdir -p \"$2\" && cp -R --reflink=auto \"$1\"/. \"$2\" && chmod -R u+w \"$2\"",
            "install",
        ])
        .arg(&install_seed)
        .arg(&install_prefix));
    let installed_hirsel = install_prefix.join("hirsel");

    let consumer_dir = remote_ws.join("remote_ui");
    std::fs::create_dir_all(&consumer_dir).unwrap();
    std::fs::write(
        remote_ws.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"place_sdk\", \"remote_ui\"])\n",
    )
    .unwrap();
    let consumer_manifest = r#"pkg_v1.Package(
    name: "local/remote_ui",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("runner", Toolchain(package: "runner", major: 1, authority: [])),
        ("place_sdk", Path(package: "local/place_sdk", major: 1, path: "../place_sdk", authority: [Net, Clock, Random, Tasks, Secret])),
    ],
)
"#;
    let pure_consumer_src = r#"
fn prefixed_key[K](k: K) -> Bytes {
    let mut raw: Bytes = list.new()
    list.put_word_be(mut raw, 7u32)
    let ordered: std.codec.Key[K] = std.codec.key_of()
    std.codec.encode_key(ordered, mut raw, k)
    take raw
}

fn encode_val[V: codec](v: V) -> Bytes {
    let mut raw: Bytes = list.new()
    let codec: std.codec.Codec[V] = std.codec.of()
    result.unwrap(std.codec.encode(codec, mut raw, v))
    take raw
}

pub fn main() -> Result[(), Exit] {
    // 1. Entry keys and entry descriptors exist without linking server_place or store.
    let keys = place_sdk.place.entry_keys()
    if list.len(keys) != 4u64 {
        fail("expected 4 remote entry keys")
    }
    let _ = place_sdk.place.board_entry()
    let _ = place_sdk.place.add_item_entry()
    let _ = place_sdk.place.updates_entry()
    let _ = place_sdk.place.secret_ping_entry()

    // 2. Pure decoded slot round-trip: composite Desc[String] key, Cell[u64], Option[String] None vs delete.
    let k_alpha = (1u32, std.codec.Desc(value: string.from("alpha")))
    let k_zeta = (1u32, std.codec.Desc(value: string.from("zeta")))
    let mut rows: List[runner.Row] = list.new()
    list.push(mut rows, runner.Row(slot: 0u16, key: prefixed_key(k_alpha),
        value: Some(encode_val(place_sdk.place.Item(title: string.from("alpha"), done: false)))))
    list.push(mut rows, runner.Row(slot: 0u16, key: prefixed_key(k_zeta),
        value: Some(encode_val(place_sdk.place.Item(title: string.from("zeta"), done: true)))))
    list.push(mut rows, runner.Row(slot: 1u16, key: b"\x00\x00\x00\x07",
        value: Some(encode_val(42u64))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(10u32),
        value: Some(encode_val((None : Option[String])))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(11u32),
        value: Some(encode_val(Some(string.from("temp"))))))
    list.push(mut rows, runner.Row(slot: 2u16, key: prefixed_key(11u32), value: None))

    let restored = result.unwrap(place_sdk.place.board_decode_rows((), rows, None))
    if place_sdk.place.board_version(restored) != None {
        fail("restored snapshot should have version None")
    }
    let ranked = place_sdk.place.ranked_rows(restored)
    if list.len(ranked) != 2u64 || ranked[0u64].key.1.value != "zeta" || ranked[1u64].key.1.value != "alpha" {
        fail("Desc[String] composite slot ordering failed")
    }
    let Some(zeta_item) = place_sdk.place.get_ranked(restored, (1u32, std.codec.Desc(value: string.from("zeta")))) else {
        fail("get_ranked missed zeta")
    }
    if !zeta_item.done || map.len(place_sdk.place.ranked_map(restored)) != 2u64 {
        fail("ranked_map / get_ranked mismatch")
    }
    let Some(cnt) = place_sdk.place.get_counter(restored, ()) else {
        fail("get_counter missed cell")
    }
    if cnt != 42u64 {
        fail("cell value mismatch")
    }
    let Some(note10) = place_sdk.place.get_notes(restored, 10u32) else {
        fail("present Option::None note was lost")
    }
    if note10 != None {
        fail("expected None value for note 10")
    }
    if let Some(_) = place_sdk.place.get_notes(restored, 11u32) {
        fail("deleted note 11 was not removed")
    }

    // 3. Event payload decode + transact outcome decode.
    let ev_bytes = encode_val(place_sdk.place.UpdateEvent(id: 9u32, note: string.from("hi")))
    let ev = result.unwrap(place_sdk.place.decode_updates_event(ev_bytes))
    if ev.id != 9u32 || ev.note != "hi" {
        fail("decode_updates_event failed")
    }
    let tx_out = encode_val((Ok(7u32) : Result[u32, String]))
    let decoded_tx = result.unwrap(place_sdk.place.decode_add_item_outcome(Returned(take tx_out)))
    if let Returned(Ok(7u32)) = decoded_tx {} else {
        fail("decode_add_item_outcome failed")
    }
    Ok(())
}
"#;
    std::fs::write(consumer_dir.join("hirsel.hcfg"), consumer_manifest).unwrap();
    std::fs::write(consumer_dir.join("main.hirsel"), pure_consumer_src).unwrap();
    let xdg_cache = work.path().join("cache");
    run(Command::new(&installed_hirsel)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .arg("lock")
        .arg(&remote_ws));

    let consumer_exe = work.path().join("remote_ui_exe");
    run(Command::new(&installed_hirsel)
        .env("XDG_CACHE_HOME", &xdg_cache)
        .args(["build", "--locked", "--backend", "cranelift"])
        .arg(&consumer_dir)
        .args(["--entry", "local/remote_ui@1/main/main"])
        .arg("-o")
        .arg(&consumer_exe));
    run(&mut Command::new(&consumer_exe));
}
