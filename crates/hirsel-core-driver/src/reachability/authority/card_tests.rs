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
        let mut opened = hirsel_pkg::package_resolve::open_directory(
            &staged.join(app),
            crate::installation::installed_packages,
        )
        .unwrap();
        opened.trust_library_root(directory.path());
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
