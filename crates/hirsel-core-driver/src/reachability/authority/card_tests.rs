use super::*;

#[test]
fn grant_ordinals_name_the_same_authority_in_carried_and_reached() {
    for (ordinal, name) in GRANT_NAMES.iter().enumerate() {
        assert_eq!(carried_names(1 << ordinal), [*name]);
        assert_eq!(names(1 << ordinal), [*name]);
    }
    assert_eq!(carried_names(1 << 31), ["function"]);
}

/// Authority solved from the links each body's record keeps is authority
/// solved from a fresh walk of each body's IR (`authority_dependencies`, the
/// oracle), over core, std, store, runner and the programs bound over them,
/// each checked a second time by a new driver so every body is read back
/// from its record. Bug: a record whose links are not its body's (kept from
/// before an edit, lost in the head's encoding, or numbered against another
/// module) passes a package whose code reaches an ungranted authority.
/// Control: the record of the body a witness ends at, made to keep no
/// runtime operations, solves differently.
#[test]
fn persisted_declarations_solve_as_a_fresh_walk() {
    use crate::reachability::authority::{collect_with, persisted};
    use crate::{CheckRequest, DefinitionProduct, Driver, Meter};
    use hirsel_core_front::authority_dependencies::{Dependencies, dependencies};
    use std::{io, path::Path, sync::Arc};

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
    let fresh = |_: &DefPath, body: &DefinitionProduct| -> io::Result<Arc<Dependencies>> {
        let root = body
            .check
            .function
            .ok_or_else(|| io::Error::other("no function"))?;
        Ok(Arc::new(dependencies(
            body.ir()?,
            root,
            body.check.template.as_ref(),
        )))
    };
    let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let directory = tempfile::tempdir().unwrap();
    let staged = directory.path().join("programs");
    let members = [
        "claim_rule",
        "store",
        "runner",
        "runner/fixtures",
        "jwtbind",
        "platform",
        "store-crash",
        "checkbox_rules",
        "wasm_numbers",
        "wasm_laws",
    ];
    // A nested member is copied with the member that holds it.
    for member in members.into_iter().filter(|member| !member.contains('/')) {
        copy(&core.join("programs").join(member), &staged.join(member));
    }
    std::fs::write(
        staged.join("hirsel.hcfg"),
        format!("pkg_v1.Workspace(members: {members:?})"),
    )
    .unwrap();
    let mut controlled = false;
    for app in ["store-crash", "wasm_laws"] {
        let opened = hirsel_pkg_registry::package_resolve::open_directory(
            &staged.join(app),
            Some(directory.path()),
            crate::installation::installed_packages,
        )
        .unwrap();
        let mut request =
            CheckRequest::from_app(opened, Some(&core), &directory.path().join("store")).unwrap();
        request.entry = None;
        let check = |request: CheckRequest| {
            Driver::new(hirsel_compiler_id::IDENTITY)
                .check(request, &mut Meter::new(false))
                .unwrap()
        };
        check(request.clone());
        let product = check(request.clone());
        let inputs = &request.inputs;
        let kept = collect_with(&product, inputs, &persisted).unwrap();
        let walked = collect_with(&product, inputs, &fresh).unwrap();
        assert_eq!(kept, walked, "{app}: kept links solve as a fresh walk");
        let Some(leaf) = walked
            .values()
            .filter_map(|facts| facts.as_ref().ok()?.values().next())
            .find_map(|witness| witness.rsplit(" -> ").nth(1).map(str::to_owned))
        else {
            continue;
        };
        let corrupt = |path: &DefPath, body: &DefinitionProduct| {
            let mut links = (*body.authority).clone();
            if path.to_string() == leaf {
                links.runtime.clear();
            }
            Ok(Arc::new(links))
        };
        assert_ne!(
            collect_with(&product, inputs, &corrupt).unwrap(),
            walked,
            "{app}: {leaf}'s record without its operations is a difference"
        );
        controlled = true;
    }
    assert!(controlled, "the corpus reaches an authority");
}

/// Persisted authority summaries reuse verified facts across separate Driver
/// instances (separate processes) when a body edit preserves its authority
/// declaration, and soundly invalidate when a body gains authority or a stored
/// summary is damaged or forged.
#[test]
fn persisted_authority_summary_reuses_across_drivers_and_invalidates_soundly() {
    use crate::reachability::authority::SUMMARY_HITS;
    use crate::{CheckRequest, Driver, Meter, Store};
    use hirsel_pkg::package_workspace::Workspace;
    use hirsel_pkg_registry::{package_resolve::Resolution, package_sources::PackageSources};
    use std::fs;
    use std::sync::atomic::Ordering;

    let tree = tempfile::tempdir().unwrap();
    let root = tree.path();
    let app = root.join("app");
    let dep = root.join("dep");
    let store_path = root.join("store");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&dep).unwrap();
    fs::write(
        root.join("hirsel.hcfg"),
        r#"pkg_v1.Workspace(members: ["app", "dep"])"#,
    )
    .unwrap();
    fs::write(
        dep.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/lib", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("lib.hirsel", "lib")], dependencies: [])"#,
    )
    .unwrap();
    fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(name: "local/app", version: "1.0.0", min_hirsel: "0.4.4", charge: ChargeV1, sources: [("main.hirsel", "main")], dependencies: [("lib", Path(package: "local/lib", major: 1, path: "../dep", authority: []))])"#,
    )
    .unwrap();
    fs::write(
        app.join("main.hirsel"),
        "pub fn read(c: Clock) -> u64 { lib.value(c) }\n",
    )
    .unwrap();

    let run = |lib_source: &str| {
        fs::write(dep.join("lib.hirsel"), lib_source).unwrap();
        let workspace = Workspace::discover(&app).unwrap().unwrap();
        let member = workspace.selected().unwrap().clone();
        let resolved = Resolution::resolve(
            workspace,
            PackageSources::new(Some(root.join("packages"))).unwrap(),
            false,
        )
        .unwrap();
        let pkg = resolved.package_dir(&member, false, || Ok(None)).unwrap();
        let mut request = CheckRequest::from_app(pkg, None, &store_path).unwrap();
        request.entry = None;
        let result =
            Driver::new(hirsel_compiler_id::IDENTITY).check(request, &mut Meter::new(false));
        let _ = crate::store::commit_all();
        result
    };

    // 1. Cold check populates the persistent authority summary in `store`.
    let first = run("pub fn value(c: Clock) -> u64 { 1u64 }\n").unwrap();
    assert!(first.accepted());

    // 2. Body edit preserving authority declaration hits the persisted summary
    //    from a fresh Driver instance (no in-process dev session).
    let hits_before = SUMMARY_HITS.load(Ordering::Relaxed);
    let second = run("pub fn value(c: Clock) -> u64 { let x = 2u64; x }\n").unwrap();
    assert!(second.accepted());
    assert_eq!(second.authority_facts(), first.authority_facts());
    assert!(
        SUMMARY_HITS.load(Ordering::Relaxed) > hits_before,
        "fresh Driver must reuse the persisted authority summary when declarations are unchanged"
    );

    // 3. Body edit introducing ungranted Clock authority invalidates and refuses.
    let refused = run("pub fn value(c: Clock) -> u64 { host.wall_ms(c) }\n")
        .err()
        .expect("body gaining ungranted Clock must be refused");
    assert!(
        refused.to_string().contains("Clock"),
        "expected Clock refusal, got: {refused}"
    );

    // 4. Damaged or forged records in the store are never trusted as valid summaries.
    let third = run("pub fn value(c: Clock) -> u64 { 3u64 }\n").unwrap();
    assert!(third.accepted());
    let store = Store::cas(&store_path).unwrap();
    for key in store.record_keys().unwrap() {
        let _ = store.damage(crate::store::kind::RECORD, key, |bytes| {
            if let Some(last) = bytes.last_mut() {
                *last ^= 0xff;
            }
        });
    }
    let refused_after_damage = run("pub fn value(c: Clock) -> u64 { host.mono_ns(c) }\n")
        .err()
        .expect("damaged summary must never suppress Clock refusal");
    assert!(
        refused_after_damage.to_string().contains("Clock"),
        "expected Clock refusal after damage, got: {refused_after_damage}"
    );
}
