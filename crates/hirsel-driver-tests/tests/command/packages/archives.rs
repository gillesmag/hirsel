use crate::PackageLaw;
use hirsel_driver_fixtures::{PACKAGE_W, PACKAGE_X, PACKAGE_Y, package_bundle, package_entry};

#[path = "guest_closure.rs"]
mod guest_closure;

#[test]
fn package_l6_archive_closure_and_atomic_refusal() {
    let law = PackageLaw::new();
    law.fixture_json();
    law.app("app", &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"vendor/jy.hpkg\"), authority: []))],"));
    let jy = std::fs::read(law.path("vendor/jy.hpkg")).unwrap();
    law.write("app/vendor/jy.hpkg", jy);
    PackageLaw::refuse(
        law.run(&["check", "app"]),
        &format!(
            "fixture.test/json@1: archive:vendor/jy.hpkg holds {PACKAGE_Y}, but the binding pins {PACKAGE_X}"
        ),
    );
    law.empty_store();
    assert!(!law.path("app/hirsel.lock").exists());

    law.write(
        "work/hirsel.hcfg",
        "pkg_v1.Workspace(members: [\"wrap\"])\n",
    );
    law.write(
        "work/vendor/jx.hpkg",
        std::fs::read(law.path("vendor/jx.hpkg")).unwrap(),
    );
    law.library("work/wrap", "fixture.test/wrap", "1.0.0", "pub fn one() -> u64 { 1u64 }\n",
        &format!("dependencies: [(\"json\", Published(package: \"fixture.test/json\", major: 1, root: \"{PACKAGE_X}\", locator: Archive(\"../vendor/jx.hpkg\"), authority: []))],"));
    assert_eq!(
        law.fixture("work/wrap", "app/vendor/wrap.hpkg"),
        format!("fixture.test/wrap@1 1.0.0 {PACKAGE_W}\nfixture.test/json@1 1.0.0 {PACKAGE_X}\n")
    );
    let w = law.encoded(PACKAGE_W);
    assert_eq!(w.len(), 141);
    let x = law.encoded(PACKAGE_X);
    let y = law.encoded(PACKAGE_Y);
    let correct = std::fs::read(law.path("app/vendor/wrap.hpkg")).unwrap();
    law.manifest("app", "fixture.test/app", "1.0.0", &format!("sources: [(\"main.hirsel\", \"main\")], dependencies: [(\"wrap\", Published(package: \"fixture.test/wrap\", major: 1, root: \"{PACKAGE_W}\", locator: Archive(\"vendor/wrap.hpkg\"), authority: []))],"));
    let missing = format!(
        "fixture.test/wrap@1: archive:vendor/wrap.hpkg is not a package archive: closure lacks {PACKAGE_X}, which fixture.test/wrap@1 binds as fixture.test/json@1"
    );
    for (entries, refusal) in [
        (vec![w.as_slice(), y.as_slice()], missing.as_str()),
        (
            vec![w.as_slice(), x.as_slice(), y.as_slice()],
            &format!(
                "fixture.test/wrap@1: archive:vendor/wrap.hpkg is not a package archive: closure holds {PACKAGE_Y}, which nothing in it binds"
            ),
        ),
    ] {
        law.write("app/vendor/wrap.hpkg", package_bundle(&entries));
        PackageLaw::refuse(law.run(&["check", "app"]), refusal);
        law.empty_store();
    }
    law.write(&package_entry("packages", PACKAGE_X), &x);
    law.write("app/vendor/wrap.hpkg", package_bundle(&[&w]));
    PackageLaw::refuse(law.run(&["check", "app"]), &missing);
    assert_eq!(std::fs::read_dir(law.path("packages")).unwrap().count(), 1);
    assert!(!law.path("app/hirsel.lock").exists());

    let mut wrong_kind = package_bundle(&[&w, &x]);
    wrong_kind[43] = 2;
    for (bytes, reason) in [
        (package_bundle(&[&w]), "closure lacks"),
        (package_bundle(&[&w, &x, &y]), "which nothing in it binds"),
        (wrong_kind, "Unsupported(closure kind 2)"),
    ] {
        law.write("app/vendor/wrap.hpkg", bytes);
        let (status, _, stderr) = law.run(&["pack", "app", "--output", "bad.hpkg"]);
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        assert!(!law.path("bad.hpkg").exists());
        let (status, _, stderr) = law.run(&["check", "app"]);
        assert_eq!(status, Some(2), "{stderr}");
        assert!(stderr.contains(reason), "{stderr}");
        assert!(!law.path("app/hirsel.lock").exists());
    }

    // Encode the same C bytes with raw Zstandard blocks and resolve the same P.
    let raw = package_bundle(&[&w, &x]);
    assert_ne!(raw, correct);
    law.write("app/vendor/wrap.hpkg", raw);
    PackageLaw::pass(law.run(&["check", "app"]));
    assert_eq!(std::fs::read_dir(law.path("packages")).unwrap().count(), 2);
    // Removing a transitive entry must reopen the carrier even when W is warm.
    std::fs::remove_file(law.path(&package_entry("packages", PACKAGE_X))).unwrap();
    PackageLaw::pass(law.run(&["check", "app"]));
    assert_eq!(
        std::fs::read(law.path(&package_entry("packages", PACKAGE_X))).unwrap(),
        x
    );
}
