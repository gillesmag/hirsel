// Request sequences (L0). Law: a request served from a store that earlier requests
// of the sequence primed answers as the same request against an empty store. It has
// the same diagnostics, incomplete and resource rows, the same check root and, for a
// build, the same executable bytes and exit. Both primed paths are held to it: one
// driver across the sequence (memory and disk) and a new driver per request (disk
// alone). Sources are edited in place, as an editor does. Oracle: the empty store,
// which no earlier request can reach. Each sequence is primed as A, A', B...: A' is
// A with a newline appended to every source outside core and std, the same shape in
// other bytes, so a store that publishes on the second request with one shape holds
// a generation before B. Cases: the programs of option-l-review-1034, the request
// sequences of l-body-review-1036 and the shapes of l-body-review-1039 (fixtures
// and RUN receipts in the corresponding review's evidence directory).

/// A source's text: literal, or a file of this checkout with one replacement
/// (`find` empty: `with` appended).
enum Text {
    Lit(&'static str),
    Repo(&'static str, &'static str, &'static str),
}
struct Src {
    modules: &'static str,
    file: String,
    signatures: bool,
    text: Text,
}
/// A package: `core` and `std` are the bundled packages, `core` with its sources
/// replacing bundled modules of the same name and the rest added. Two sources of
/// one module are both kept.
struct Pkg {
    name: &'static str,
    deps: &'static [&'static str],
    sources: Vec<Src>,
}
struct Req {
    packages: Vec<Pkg>,
    entry: Option<&'static str>,
    build: bool,
    /// The directory under the sequence's root that holds the sources.
    dir: &'static str,
    /// This request's directory is a link to the named directory.
    link: Option<&'static str>,
    /// A change to the native options of a build.
    native: Option<fn(&mut NativeOptions)>,
    /// Where the libraries come from.
    product: Product,
}
/// The libraries of a request: checked from source, or installed from a
/// package product cache kept beside the store.
#[derive(Clone, Copy, PartialEq)]
enum Product {
    Sources,
    /// Core from its product, as `check --core-product` does.
    Core,
    /// Core and std from the bundled libraries' image.
    Libraries,
}
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The selected check root's record is removed before the first request after A'.
    MissingRoot,
    /// An unpublished partial record sits in the store's temporary directory.
    TornTemp,
}
/// The gate decision OPTION-L v3.1 predicts for a sequence's last request after
/// its priming: l-body-review-1039's settled column, falling back where a module of
/// the generation before it is refused (v3.1 gate condition 4).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gate {
    Fast,
    Fallback,
}
struct Seq {
    name: &'static str,
    steps: Vec<Req>,
    fault: Fault,
    gate: Gate,
}
fn lit(text: &'static str) -> Text {
    Text::Lit(text)
}
fn repo(path: &'static str, find: &'static str, with: &'static str) -> Text {
    Text::Repo(path, find, with)
}
fn src(modules: &'static str, file: &str, signatures: bool, text: Text) -> Src {
    Src {
        modules,
        file: file.into(),
        signatures,
        text,
    }
}
fn core(sources: Vec<Src>) -> Pkg {
    Pkg {
        name: "core",
        deps: &[],
        sources,
    }
}
fn std_pkg() -> Pkg {
    Pkg {
        name: "std",
        deps: &["core"],
        sources: vec![],
    }
}
fn pkg(name: &'static str, deps: &'static [&'static str], sources: Vec<Src>) -> Pkg {
    Pkg {
        name,
        deps,
        sources,
    }
}
fn check(packages: Vec<Pkg>) -> Req {
    Req {
        packages,
        entry: None,
        build: false,
        dir: "src",
        link: None,
        native: None,
        product: Product::Sources,
    }
}
fn build(packages: Vec<Pkg>) -> Req {
    Req {
        entry: Some("app@1/main/main"),
        build: true,
        ..check(packages)
    }
}
/// An app over core and std, both installed from the libraries' image.
fn libraries(files: &[(&'static str, &'static str, &'static str)]) -> Req {
    let mut packages = app(files);
    packages.insert(1, std_pkg());
    packages[2].deps = &["core", "std"];
    Req {
        product: Product::Libraries,
        ..check(packages)
    }
}
fn seq(name: &'static str, steps: Vec<Req>) -> Seq {
    let gate = match GATES.binary_search_by_key(&name, |g| g.0) {
        Ok(i) => GATES[i].1,
        Err(_) => panic!("{name}: no recorded gate class"),
    };
    Seq {
        name,
        steps,
        fault: Fault::None,
        gate,
    }
}
fn llvm(options: &mut NativeOptions) {
    options.backend = Backend::Llvm;
}
fn optimize(options: &mut NativeOptions) {
    options.codegen = hirsel_core_ids::CodegenProfile::Speed;
}
fn debug_lines(options: &mut NativeOptions) {
    options.debug_lines = true;
}
fn root_limit(options: &mut NativeOptions) {
    options.root_limit = 4 * 1_048_576;
}
/// `name` or `name@version`.
fn package_id(spec: &str) -> PackageId {
    match spec.split_once('@') {
        Some((name, version)) => PackageId {
            name: name.into(),
            version: version.into(),
        },
        None => package(spec),
    }
}
/// One app package over core.
fn app(files: &[(&'static str, &'static str, &'static str)]) -> Vec<Pkg> {
    vec![
        core(vec![]),
        pkg(
            "app",
            &["core"],
            files
                .iter()
                .map(|(file, modules, text)| src(modules, file, false, lit(*text)))
                .collect(),
        ),
    ]
}

/// The checkout, absolute: a request runs from its own working directory,
/// and Buck gives a relative `CARGO_MANIFEST_DIR`.
fn checkout() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}
/// Write `req`'s sources under `root`, removing the previous request's files it
/// no longer has, and return its manifest.
fn materialize(
    req: &Req,
    pad: bool,
    root: &Path,
    written: &mut BTreeSet<PathBuf>,
) -> CorpusManifest {
    let dir = root.join(req.dir);
    if let Some(target) = req.link {
        if !dir.exists() {
            std::os::unix::fs::symlink(root.join(target), &dir).unwrap();
        }
    }
    let mut now = BTreeSet::new();
    let mut packages = vec![];
    for p in &req.packages {
        let mut manifest = match p.name {
            "core" => PackageProduct::bundled_manifest(&checkout().join("core/core")),
            "std" => PackageProduct::bundled_std_manifest(&checkout().join("core/std")),
            spec => PackageManifest {
                comptime: Default::default(),
                namespace: None,
                package: package_id(spec),
                dependencies: vec![],
                sources: vec![],
                toolchain: false,
            },
        };
        manifest.dependencies = p.deps.iter().map(|d| package_id(d)).collect();
        let bundled = manifest.sources.len();
        for s in &p.sources {
            let mut text = match s.text {
                Text::Lit(text) => text.to_owned(),
                Text::Repo(path, find, with) => {
                    let base = std::fs::read_to_string(checkout().join(path)).unwrap();
                    if find.is_empty() {
                        base + with
                    } else {
                        assert_eq!(base.matches(find).count(), 1, "{path}: one place to edit");
                        base.replace(find, with)
                    }
                }
            };
            if pad && !matches!(p.name, "core" | "std") {
                text.push('\n');
            }
            let file = dir.join(&manifest.package.name).join(&s.file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            if std::fs::read_to_string(&file).ok().as_deref() != Some(&text) {
                std::fs::write(&file, text).unwrap();
            }
            now.insert(file.canonicalize().unwrap());
            let modules: Vec<String> = s.modules.split('/').map(str::to_owned).collect();
            let source = hirsel_core_resolve::ModuleSource::disk(file, modules, s.signatures);
            match manifest.sources[..bundled]
                .iter_mut()
                .find(|b| b.modules == source.modules)
            {
                Some(bundled) => *bundled = source,
                None => manifest.sources.push(source),
            }
        }
        packages.push(manifest);
    }
    for old in written.difference(&now) {
        std::fs::remove_file(old).unwrap();
    }
    *written = now;
    CorpusManifest {
        core: package("core"),
        packages,
    }
}

/// What a request answers: its machine diagnostics, its check root and, for a
/// build, the reach's diagnostics and the executable's bytes and exit, or the
/// native stop.
#[derive(Debug, PartialEq)]
struct Answer {
    check: serde_json::Value,
    /// None when the core package product refuses before the check.
    root: Option<ContentHash>,
    native: Option<serde_json::Value>,
    /// The declared-state record's part (crate::layers::Probe).
    layer: crate::layers::Probe,
    /// The gate's logged class (`Measurements::layer_class`); None when the
    /// request reached no front.
    class: Option<crate::meter::LayerClass>,
}
fn answer(product: &CheckProduct, req: &Req, options: Option<&NativeOptions>) -> Answer {
    let check = serde_json::json!({
        "accepted": product.accepted(),
        "diagnostics": product.machine_diagnostics().unwrap(),
        "incomplete": product.machine_incomplete().unwrap(),
        "resources": product.machine_resources().unwrap(),
    });
    let native = options.filter(|_| req.build).map(|options| {
        let entry = DefPath::from_full(req.entry.unwrap()).unwrap();
        let reach = product.reachable_recipe(&entry, options).unwrap();
        let refused = serde_json::json!({
            "diagnostics": product.diagnostics_for(reach.diagnostics.iter().copied()).unwrap(),
            "incomplete": product.incomplete_for(reach.incomplete.iter().copied()).unwrap(),
            "resources": product.resources_for(reach.resources.iter()).unwrap(),
            "instances": reach.instances.as_ref().err().map(ToString::to_string),
        });
        if !reach.accepted() {
            return serde_json::json!({ "refused": refused });
        }
        drop(reach);
        match product.build(&entry, options) {
            Ok(built) => {
                let status = Command::new(&built.executable).status().unwrap().code();
                let bytes = ContentHash::of_bytes(&std::fs::read(&built.executable).unwrap());
                serde_json::json!({ "reach": refused, "exit": status, "executable": format!("{bytes:?}") })
            }
            Err(stop) => serde_json::json!({ "reach": refused, "stop": format!("{stop:?}") }),
        }
    });
    Answer {
        check,
        root: Some(product.root),
        native,
        layer: Default::default(),
        class: None,
    }
}
/// Answer one request from the store at `store`. A core package product that
/// is incomplete refuses the request with an error, and that error is its answer.
fn request(
    driver: &mut Driver,
    req: &Req,
    inputs: CorpusManifest,
    store: PathBuf,
    options: Option<NativeOptions>,
) -> Answer {
    driver_layers(driver).law = true;
    let products = store.with_extension("products");
    let request = CheckRequest {
        manifest: None,
        inputs,
        store,
        library: LibraryInput::Sources,
        entry: req.entry.map(|e| DefPath::from_full(e).unwrap()),
    };
    let meter = &mut Meter::new(false);
    let product = if req.product != Product::Sources {
        let checked = if req.product == Product::Core {
            driver.check_with_core_product(request, &products, meter)
        } else {
            driver.check_with_product(request, &products, meter)
        };
        match checked {
            Ok(product) => product,
            Err(refused) => {
                return Answer {
                    check: serde_json::json!({ "product": refused.to_string() }),
                    root: None,
                    native: None,
                    layer: std::mem::take(driver_layers(driver)),
                    class: meter.result.layer_class,
                };
            }
        }
    } else {
        driver.check(request, meter).unwrap()
    };
    let layer = std::mem::take(driver_layers(driver));
    Answer {
        layer,
        class: meter.result.layer_class,
        ..answer(&product, req, options.as_ref())
    }
}
fn fault(store: &Path, fault: Fault) {
    match fault {
        Fault::None => {}
        Fault::MissingRoot => {
            let store = crate::store::Store::cas(store).unwrap();
            let root = store
                .selection(crate::check_index::SELECTION)
                .unwrap()
                .unwrap();
            store.forget(crate::store::kind::RECORD, root);
        }
        Fault::TornTemp => {
            let tmp = store.join("tmp");
            std::fs::create_dir_all(&tmp).unwrap();
            std::fs::write(tmp.join("unpublished"), b"HPACK\0").unwrap();
        }
    }
}
/// The declared-state record's law (OPTION-L v3.2, fast path on). The gate
/// logs its class before resolve (L2). A primed request the gate logs Fast
/// installs the store's record in place of declaration. A request logged
/// Fallback installs nothing. An installed program's tables
/// equal an empty store's declared ones, table by table. A last request (the
/// third request of A, A', B) logs its recorded gate class.
#[derive(Default)]
struct LayerLaw {
    /// Per table: the installed requests compared, and those unequal.
    tables: std::collections::BTreeMap<&'static str, (usize, usize)>,
    /// Last requests whose logged class disagrees with the recorded one.
    classes: Vec<String>,
    /// Requests logged Fast that did not install, or logged Fallback that
    /// installed: (sequence, step, store).
    refused: Vec<String>,
    /// Declared-state records compared byte for byte across the two stores.
    records: usize,
}
/// The declared-state record a store selects: its key and its payload.
fn layer_record(store: &Path) -> Option<(ContentHash, Vec<u8>)> {
    let store = crate::store::Store::cas(store).unwrap();
    let key = store.selection(crate::layers::SELECTION).unwrap()?;
    Some((key, store.get(key).unwrap()?))
}
/// Run one sequence; return each step's failures of the law and, separately, the
/// steps whose roots differ while everything else agrees.
fn run_sequence(
    seq: &Seq,
    backend: Option<Backend>,
    law: &mut LayerLaw,
) -> (Vec<String>, Vec<String>) {
    let mut first_shape = None;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checkout");
    let mut written = BTreeSet::new();
    let mut resident = Driver::new(hirsel_compiler_id::IDENTITY);
    let (mut failures, mut roots) = (vec![], vec![]);
    let options = |tag: &str, req: &Req| {
        backend.map(|backend| {
            let mut options = configured(
                standalone_options(backend, dir.path()),
                |configured_options| {
                    configured_options.cas = dir.path().join(format!("{tag}-cas"));
                    configured_options.output = dir.path().join(format!("{tag}-program"));
                },
            );
            if let Some(change) = req.native {
                change(&mut options);
            }
            options
        })
    };
    // A, A', then the rest; the fault lands before the first request after A'.
    let steps = [(&seq.steps[0], false), (&seq.steps[0], true)]
        .into_iter()
        .chain(seq.steps[1..].iter().map(|req| (req, false)));
    for (n, (req, pad)) in steps.enumerate() {
        if n == 2 {
            fault(&dir.path().join("resident"), seq.fault);
            fault(&dir.path().join("disk"), seq.fault);
        }
        let inputs = materialize(req, pad, &root, &mut written);
        let resident_answer = request(
            &mut resident,
            req,
            inputs.clone(),
            dir.path().join("resident"),
            options("resident", req),
        );
        let disk_answer = request(
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
            req,
            inputs.clone(),
            dir.path().join("disk"),
            options("disk", req),
        );
        // The two stores saw the same requests, so a record one shape keys
        // holds the same bytes in both: its name is not its content's hash,
        // and nothing else would tell two writers' records apart.
        if let (Some(resident), Some(disk)) = (
            layer_record(&dir.path().join("resident")),
            layer_record(&dir.path().join("disk")),
        ) && resident.0 == disk.0
        {
            law.records += 1;
            if resident.1 != disk.1 {
                failures.push(format!(
                    "{} step {n}: the declared-state record {:?} has unlike bytes in the resident and disk stores",
                    seq.name, resident.0
                ));
            }
        }
        if n == 0 {
            first_shape = resident_answer.layer.shape;
            continue;
        }
        let fresh_store = dir.path().join(format!("fresh{n}"));
        let fresh = request(
            &mut Driver::new(hirsel_compiler_id::IDENTITY),
            req,
            inputs,
            fresh_store,
            options(&format!("fresh{n}"), req),
        );
        if n == 1
            && matches!(
                seq.name,
                "global_summary_refusal" | "test_body_added" | "waits_body"
            )
        {
            assert_eq!(
                fresh.check["accepted"], true,
                "{}: invalid primer: {}",
                seq.name, fresh.check
            );
        }
        for (path, primed) in [("resident", &resident_answer), ("disk", &disk_answer)] {
            let installed = primed.layer.installed;
            // A request given the image declares over the image's
            // declarations whether its program reads them or not, so an
            // installed record's rows sit above the library's.
            if installed && req.product == Product::Libraries {
                let library = primed.layer.tables.iter().find(|(t, _)| *t == "library");
                if !library.is_some_and(|(_, base)| base.iter().all(|b| b != "0")) {
                    failures.push(format!(
                        "{} step {n} ({path} store): an image-backed request installed rows on library base {library:?}",
                        seq.name
                    ));
                }
            }
            if installed {
                for ((table, rows), (_, fresh_rows)) in
                    primed.layer.tables.iter().zip(&fresh.layer.tables)
                {
                    let count = law.tables.entry(table).or_default();
                    count.0 += 1;
                    if rows != fresh_rows {
                        count.1 += 1;
                        let row = (0..rows.len().max(fresh_rows.len()))
                            .find(|&i| rows.get(i) != fresh_rows.get(i))
                            .unwrap();
                        failures.push(format!(
                            "{} step {n} ({path} store): installed {table} differ at row {row}: {:?}\n  fresh {:?}",
                            seq.name, rows.get(row), fresh_rows.get(row)
                        ));
                    }
                }
            }
            if n == seq.steps.len() && path == "resident" {
                eprintln!(
                    "LAYER-SEQ {} recorded {:?} logged {:?} installed {:?} shape {} A's",
                    seq.name,
                    seq.gate,
                    primed.class,
                    primed.layer.shape.map(|_| installed),
                    if primed.layer.shape == first_shape {
                        "equal to"
                    } else {
                        "unlike"
                    }
                );
            }
            // A request served whole from a record reaches no front.
            if let Some(class) = primed.class {
                let fast = class == crate::meter::LayerClass::Fast;
                if fast != installed {
                    law.refused
                        .push(format!("{} step {n} ({path} store)", seq.name));
                }
                if n == seq.steps.len() && fast != (seq.gate == Gate::Fast) {
                    law.classes.push(format!(
                        "{} ({path} store): recorded {:?}, logged {class:?}, shape {} A's",
                        seq.name,
                        seq.gate,
                        if primed.layer.shape == first_shape {
                            "equal to"
                        } else {
                            "unlike"
                        }
                    ));
                }
            }
            if (&primed.check, &primed.native) != (&fresh.check, &fresh.native) {
                failures.push(format!(
                    "{} step {n} ({path} store, predicted gate {:?}): primed {:#} {:?}\n  fresh {:#} {:?}",
                    seq.name, seq.gate, primed.check, primed.native, fresh.check, fresh.native
                ));
            } else if primed.root != fresh.root {
                roots.push(format!("{} step {n} ({path} store)", seq.name));
            }
        }
    }
    (failures, roots)
}
/// Every sequence of `seqs` keeps the law; the steps whose roots differ are
/// exactly `unequal_roots` (name, step, store). Every request installs exactly
/// when its gate logs Fast.
fn run_sequences(seqs: Vec<Seq>, backend: Option<Backend>, unequal_roots: &[&str]) {
    let (mut failures, mut roots) = (vec![], vec![]);
    let mut law = LayerLaw::default();
    for seq in &seqs {
        let (f, r) = run_sequence(seq, backend, &mut law);
        failures.extend(f);
        roots.extend(r);
    }
    for (table, (compared, unequal)) in &law.tables {
        eprintln!("LAYER-LAW {table}: {compared} installed requests, {unequal} unequal");
    }
    eprintln!("LAYER-BYTES {} records compared across stores", law.records);
    for class in &law.classes {
        eprintln!("LAYER-CLASS {class}");
    }
    for refused in &law.refused {
        eprintln!("LAYER-REFUSED {refused}");
    }
    assert!(
        failures.is_empty(),
        "{} primed steps over {} sequences answer unlike an empty store:\n{}",
        failures.len(),
        seqs.len(),
        failures.join("\n")
    );
    assert_eq!(
        roots, unequal_roots,
        "steps whose check root differs from an empty store's"
    );
    assert!(
        law.classes.is_empty(),
        "last requests whose logged class disagrees with the recorded one:\n{}",
        law.classes.join("\n")
    );
    assert!(
        law.refused.is_empty(),
        "requests whose install disagrees with their logged class:\n{}",
        law.refused.join("\n")
    );
}

// The reviewed source-edit histories, in this same selector namespace.
include!("request_sequences/review.rs");
include!("request_sequences/review_1039.rs");

include!("request_sequence_gates.rs");
include!("request_sequence_comptime.rs");

include!("request_sequence_laws.rs");

enum Edit {
    /// Whitespace inside an item rechecks it: its record's sites and its IR
    /// instructions' anchors are byte offsets from the item's first token.
    Trivia(&'static str),
    Body(&'static str),
    HeaderSameType(&'static str),
    HeaderNewType {
        body: &'static str,
        readers: &'static [&'static str],
    },
    Add(&'static str),
    Delete,
    Rename(&'static str),
    Move,
}

impl Edit {
    fn name(&self) -> &'static str {
        match self {
            Self::Trivia(_) => "trivia",
            Self::Body(_) => "body",
            Self::HeaderSameType(_) => "header-same-type",
            Self::HeaderNewType { .. } => "header-new-type",
            Self::Add(_) => "add",
            Self::Delete => "delete",
            Self::Rename(_) => "rename",
            Self::Move => "move",
        }
    }

    fn violation(&self, checked: &CheckProduct) -> Option<String> {
        let actual = checked.rechecked_paths();
        let path = |name| DefPath::from_full(name).unwrap();
        let expected = match self {
            Self::Delete | Self::Move => BTreeSet::new(),
            Self::Trivia(body)
            | Self::Body(body)
            | Self::HeaderSameType(body)
            | Self::Add(body)
            | Self::Rename(body) => BTreeSet::from([path(body)]),
            Self::HeaderNewType { body, readers } => {
                readers.iter().copied().chain([*body]).map(path).collect()
            }
        };
        let matches = if matches!(self, Self::HeaderNewType { .. }) {
            expected.iter().all(|path| actual.contains(path))
        } else {
            expected.iter().eq(actual)
        };
        (!matches).then(|| format!("expected {expected:?}, rechecked {:?}", checked.rechecked))
    }
}

#[test]
fn request_sequences_recheck_edit_paths() {
    const VALUE: &str = "app@1/api/value";
    const READERS: &[&str] = &["app@1/read/first", "app@1/read/second"];
    const BASE: &str = "pub fn value(x: u8) -> u8 { 1u8 }\nfn old() {}";
    const TRIVIA: &str = "pub fn value(x: u8) -> u8 {    1u8 }\nfn old() {}";
    const BODY: &str = "pub fn value(x: u8) -> u8 {    2u8 }\nfn old() {}";
    const SAME_TYPE: &str = "pub fn value(y: u8) -> u8 {    2u8 }\nfn old() {}";
    const NEW_TYPE: &str = "pub fn value(y: u8) -> u64 {    2u64 }\nfn old() {}";
    const ADDED: &str = "pub fn value(y: u8) -> u64 {    2u64 }\nfn old() {}\nfn extra() {}";
    const RENAMED: &str = "pub fn value(y: u8) -> u64 {    2u64 }\nfn new() {}";
    let edits = [
        (Edit::Trivia(VALUE), "api.hirsel", TRIVIA),
        (Edit::Body(VALUE), "api.hirsel", BODY),
        (Edit::HeaderSameType(VALUE), "api.hirsel", SAME_TYPE),
        (
            Edit::HeaderNewType {
                body: VALUE,
                readers: READERS,
            },
            "api.hirsel",
            NEW_TYPE,
        ),
        (Edit::Add("app@1/api/extra"), "api.hirsel", ADDED),
        (Edit::Delete, "api.hirsel", NEW_TYPE),
        (Edit::Rename("app@1/api/new"), "api.hirsel", RENAMED),
        (Edit::Move, "moved.hirsel", RENAMED),
    ];
    let with = |spare: bool, file, text| {
        let mut files = vec![
            (file, "api", text),
            (
                "read.hirsel",
                "read",
                "fn first() { let _ = api.value(0u8) }\nfn second() { let _ = api.value(1u8) }",
            ),
            ("spare.hirsel", "spare", "fn value() -> u8 { 9u8 }"),
        ];
        files.truncate(if spare { 3 } else { 2 });
        check(app(&files))
    };
    let req = |file, text| with(true, file, text);
    // Before the body edit, a request without `spare` publishes into the same
    // store, as `hirsel run` leaves the test sources out: the edit still
    // rechecks only the edited body, not `spare` that request did not hold.
    let steps = edits.iter().flat_map(|(edit, file, text)| {
        let other =
            matches!(edit, Edit::Body(_)).then(|| (None, with(false, "api.hirsel", TRIVIA)));
        other.into_iter().chain([(Some(edit), req(file, text))])
    });
    let dir = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    let mut written = BTreeSet::new();
    let mut resident = Driver::new(hirsel_compiler_id::IDENTITY);
    for (edit, req) in std::iter::once((None, req("api.hirsel", BASE))).chain(steps) {
        let inputs = materialize(&req, false, dir.path(), &mut written);
        for (store, driver) in [
            ("resident", &mut resident),
            ("disk", &mut Driver::new(hirsel_compiler_id::IDENTITY)),
        ] {
            let checked = driver
                .check(
                    CheckRequest {
                        manifest: None,
                        inputs: inputs.clone(),
                        store: dir.path().join(store),
                        library: LibraryInput::Sources,
                        entry: None,
                    },
                    &mut Meter::new(false),
                )
                .unwrap();
            assert!(
                checked.accepted(),
                "{store}: {}",
                serde_json::json!({
                    "diagnostics": checked.machine_diagnostics().unwrap(),
                    "incomplete": checked.machine_incomplete().unwrap(),
                    "resources": checked.machine_resources().unwrap(),
                })
            );
            if let Some(edit) = edit
                && let Some(violation) = edit.violation(&checked)
            {
                failures.push(format!("{} ({store}): {violation}", edit.name()));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "explicit native integration target"]
fn request_sequences_build_as_an_empty_store() {
    let natives = sequences()
        .into_iter()
        .filter(|s| s.steps.iter().any(|r| r.build))
        .collect();
    run_sequences(natives, Some(Backend::Cranelift), &[]);
}
include!("source_std_native.rs");

// The process leg (S3; STEP-C 2.1 replay law). A request is the `hirsel`
// executable's: the sequence cases run the product driver binary, so the
// memory-limit cases measure it rather than libtest startup. Its stdout,
// stderr, exit status and output file are compared with the same request
// against an empty store. Work counters are not answers and are left out
// (REPORT D2): the text line's checked-definitions count. Each step also
// says whether the request record must answer it, read from its `--metrics`
// stages, so a case cannot pass by never hitting.
#[path = "request_sequences/process.rs"]
pub(crate) mod process;
