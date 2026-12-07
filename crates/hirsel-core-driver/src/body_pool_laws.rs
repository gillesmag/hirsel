use crate::meter::Meter;
use crate::tests::request;
use crate::{CheckProduct, CheckRequest, Driver};
use std::cell::RefCell;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

thread_local! {
    pub(super) static RENDEZVOUS: RefCell<Option<Arc<Rendezvous>>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(super) struct Rendezvous {
    arrivals: Mutex<Vec<(usize, ThreadId)>>,
    release: Condvar,
}

impl Rendezvous {
    pub(super) fn arrive(&self, body: usize) {
        let mut arrivals = self.arrivals.lock().unwrap();
        if arrivals.len() == 2 {
            return;
        }
        arrivals.push((body, thread::current().id()));
        if arrivals.len() == 2 {
            self.release.notify_one();
        } else {
            let (arrivals, _) = self
                .release
                .wait_timeout_while(arrivals, Duration::from_secs(10), |arrivals| {
                    arrivals.len() < 2
                })
                .unwrap();
            assert_eq!(arrivals.len(), 2, "one body worker reached the rendezvous");
        }
    }

    fn assert_distinct(&self) {
        let arrivals = self.arrivals.lock().unwrap();
        let [(first_body, first_worker), (second_body, second_worker)] = arrivals.as_slice() else {
            panic!("expected two body workers, got {arrivals:?}");
        };
        assert_ne!(first_body, second_body);
        assert_ne!(first_worker, second_worker);
    }
}

/// Bodies are checked side by side once signatures and layouts are resolved
/// (LANG-8). Law: a cold check on eight body workers is the check on one,
/// which checks in schedule order as the serial loop did: the same
/// diagnostics, incomplete bodies and resource refusals, in the same order,
/// the same rechecked order, and the same program index root, which hashes
/// every row's key and body record (head with its authority links, module and
/// debug rows). Over runner with store, std and core, and over an app whose
/// bodies are refused (LANG-11, a type mismatch), duplicated (LANG-7) and
/// share codec row closures. Bug: a diagnostic emitted in the order bodies
/// finish, or a record whose bytes depend on which body first built a shared
/// row closure or recipe layout.
#[test]
fn bodies_checked_side_by_side_are_the_serial_check() {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to.join(entry.file_name()));
            } else {
                std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
            }
        }
    }
    fn at(workers: usize, request: CheckRequest) -> Arc<CheckProduct> {
        let rendezvous = (workers > 1).then(|| Arc::new(Rendezvous::default()));
        super::WORKERS.set(Some(workers));
        RENDEZVOUS.replace(rendezvous.clone());
        let product =
            Driver::new(hirsel_compiler_id::IDENTITY).check(request, &mut Meter::new(false));
        RENDEZVOUS.replace(None);
        super::WORKERS.set(None);
        if let Some(rendezvous) = rendezvous {
            rendezvous.assert_distinct();
        }
        product.unwrap()
    }
    fn seen(product: &CheckProduct) -> String {
        let records: Vec<_> = product
            .definitions
            .iter()
            .map(|(path, d)| (path, d.record))
            .collect();
        format!(
            "{:?}\n{:?}\n{:?}\n{:?}\n{:?}\n{records:?}",
            product.diagnostics,
            product.incomplete,
            product.resources,
            product.rechecked,
            product.root
        )
    }
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let staged = tempfile::tempdir().unwrap();
    let programs = staged.path().join("programs");
    for member in ["claim_rule", "store", "runner"] {
        copy(&core.join("programs").join(member), &programs.join(member));
    }
    std::fs::write(
        programs.join("hirsel.hcfg"),
        "pkg_v1.Workspace(members: [\"claim_rule\", \"store\", \"runner\"])",
    )
    .unwrap();
    let runner = |store: &Path| {
        let opened = hirsel_pkg_registry::package_resolve::open_directory(
            &programs.join("runner"),
            Some(staged.path()),
            crate::installation::installed_packages,
        )
        .unwrap();
        let mut request = CheckRequest::from_app(opened, Some(&core), store).unwrap();
        request.entry = None;
        request
    };
    let mut app = String::from(
        "type Rec { a: u64, b: List[u8] }\ntype In { a: u64 }\ntype Out { i: In, b: u64 }\nfn twice() -> u64 { 1 }\n",
    );
    for i in 0..48 {
        app.push_str(&match i % 4 {
            0 => format!("fn bad{i}() -> u64 {{ true }}\n"),
            1 => format!("fn rows{i}(x: List[Rec], o: Out) -> u64 {{ {i} }}\n"),
            2 => format!("fn unused{i}() -> bool {{ let x = {i}; true }}\n"),
            _ => format!("fn ok{i}(y: Option[Rec]) -> u64 {{ twice() + {i} }}\n"),
        });
    }
    app.push_str("fn twice() -> u64 { true }\n");
    let app = |dir: &Path| request(&app, dir);
    for (name, make) in [
        ("runner", &runner as &dyn Fn(&Path) -> CheckRequest),
        ("app", &app),
    ] {
        let one = tempfile::tempdir().unwrap();
        let eight = tempfile::tempdir().unwrap();
        let serial = at(1, make(one.path()));
        let side = at(8, make(eight.path()));
        assert!(
            serial.rechecked.len() > 8,
            "{name}: {} bodies",
            serial.rechecked.len()
        );
        assert_eq!(seen(&serial), seen(&side), "{name}");
    }
}

/// Cold and warm checks must bind symbols and emit refusals in source order.
/// Reuse the same source text in two modules to exercise the editor parse cache
/// and give each module differently typed and unresolved bodies.
#[test]
fn parallel_front_end_preserves_symbols_diagnostics_and_body_records() {
    fn check(root: &Path, jobs: usize) -> Vec<Arc<CheckProduct>> {
        let mut input = request("pub fn root_name() -> u64 { 7u64 }", root);
        for (name, source) in [
            ("zebra", "fn from_zebra(value: u64) -> bool { value }"),
            ("apple", "fn from_apple() -> u64 { absent_apple }"),
            (
                "derived",
                "fn from_shared(shared_value: u64) -> u64 { shared_value }",
            ),
            (
                "repeat",
                "fn from_shared(shared_value: u64) -> u64 { shared_value }",
            ),
            ("banana", "fn from_banana() -> u64 { absent_banana }"),
            ("yellow", "fn from_yellow() -> u64 { false }"),
            ("broken", "fn broken_on_the_left("),
            ("wrong", "fn broken_on_the_right() {"),
        ] {
            let path = root.join(format!("{name}.hirsel"));
            std::fs::write(&path, source).unwrap();
            input.inputs.packages[0]
                .sources
                .push(hirsel_core_resolve::ModuleSource::disk(
                    path,
                    vec![name.into()],
                    false,
                ));
        }
        let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
        let mut cache = crate::editor_cache::Cache::default();
        super::WORKERS.set(Some(jobs));
        let output = (0..2)
            .map(|pass| {
                let mut editor = crate::editor_cache::Check::default();
                let product = driver
                    .check_for_editor(input.clone(), &mut cache, &mut editor)
                    .unwrap();
                let stats = editor.stats(&cache);
                assert_eq!(stats.parse_hits, if pass == 0 { 1 } else { 7 });
                product
            })
            .collect();
        super::WORKERS.set(None);
        output
    }
    let one = tempfile::tempdir().unwrap();
    let two = tempfile::tempdir().unwrap();
    for (serial, parallel) in check(one.path(), 1).into_iter().zip(check(two.path(), 2)) {
        let spellings = |p: &CheckProduct| {
            (0..p.index.symbols.len())
                .map(|id| {
                    p.index
                        .symbols
                        .text(hirsel_core_syntax::Symbol(id as u32))
                        .to_owned()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(spellings(&serial), spellings(&parallel));
        assert_eq!(serial.files.len(), parallel.files.len());
        for (expected, actual) in serial.files.iter().zip(&parallel.files) {
            assert_eq!(expected.syntax, actual.syntax);
        }
        assert!(serial.diagnostics.len() >= 4, "{:?}", serial.diagnostics);
        assert_eq!(serial.diagnostics, parallel.diagnostics);
        assert_eq!(
            crate::encode(&serial.incomplete).unwrap(),
            crate::encode(&parallel.incomplete).unwrap()
        );
        assert_eq!(
            crate::encode(&serial.resources).unwrap(),
            crate::encode(&parallel.resources).unwrap()
        );
        assert_eq!(serial.rechecked, parallel.rechecked);
        assert_eq!(serial.root, parallel.root);
        let records = |p: &CheckProduct| {
            p.definitions
                .iter()
                .map(|(path, body)| (path.clone(), (body.key.clone(), body.record)))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert!(!serial.definitions.is_empty());
        assert_eq!(records(&serial), records(&parallel));
    }
}
