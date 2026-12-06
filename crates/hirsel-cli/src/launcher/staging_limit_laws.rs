use super::admit::{fixture_deadline_ms, launcher_envelope};
use super::cli::open_admission;
use super::session::{Approvals, Attempt, Event, Failure, Group, Input, Request};
use super::stores::Stores;
use super::{Launcher, Lifecycle};
use crate::launch_settings::{ADMISSION_OBJECT, Assignments, HostPolicy};
use hirsel_config_schema::{Config, Limits, host_v1};
use hirsel_core_driver::code_admission::limits::control_limits;
use hirsel_core_driver::test_fixtures::admission::Fixture;
use hirsel_core_ir::release_recipe::Recipe;
use std::fs;
use std::time::{Duration, Instant};

fn attempt(lo: u64) -> Attempt {
    Attempt { hi: 0, lo }
}

fn attested_with_body_len(body_len: u64) -> (Vec<u8>, Vec<u8>) {
    let mut fixture = Fixture::leaf();
    fixture.recipe.bodies[0].body.len = body_len;
    let encoded = fixture.recipe.encode();
    let root = Recipe::hash(&encoded);
    (root.0.to_vec(), encoded)
}

fn group() -> Group {
    Group {
        name: "staging-law".into(),
        incarnation: 1,
    }
}

fn open_launcher_from_hcfg(host_hcfg: Option<&str>) -> (tempfile::TempDir, Launcher<Stores>, u64) {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    fs::create_dir_all(&state).unwrap();
    let host =
        host_hcfg.map(|text| host_v1::Host::read(text.as_bytes(), Limits::default()).unwrap());
    let mut settings = Assignments::default();
    let envelope = launcher_envelope(
        &mut settings,
        host.as_ref().and_then(|h| h.admission.as_ref()),
    )
    .unwrap();
    let object_bytes = envelope.object_bytes;
    let stores = Stores::open(
        hirsel_compiler_id::IDENTITY,
        &state,
        Duration::from_secs(60),
        hirsel_core_driver::code_admission::limits::control_limits(),
    )
    .unwrap();
    let admission = open_admission(
        hirsel_compiler_id::IDENTITY,
        &state,
        stores.records(),
        envelope,
        HostPolicy::default(),
        true,
    )
    .unwrap();
    let mut launcher = Launcher::new(&state, Lifecycle::Leader, || Ok(stores)).unwrap();
    launcher.admit_with(admission).unwrap();
    launcher.handle(Request::Bind(group(), "127.0.0.1:0".into()));
    let bound = launcher.take_events();
    assert!(
        matches!(bound.as_slice(), [Event::Bound(..)]),
        "expected group bind: {bound:?}"
    );
    (dir, launcher, object_bytes)
}

fn wait_until(
    launcher: &mut Launcher<Stores>,
    mut done: impl FnMut(&[Event]) -> bool,
) -> Vec<Event> {
    let end = Instant::now() + Duration::from_secs(10);
    let mut seen = Vec::new();
    while !done(&seen) {
        assert!(
            Instant::now() < end,
            "timed out waiting for events: {seen:?}"
        );
        launcher.turn(Duration::from_millis(20)).unwrap();
        seen.extend(launcher.take_events());
    }
    seen
}

fn admit_request(id: u64, body_len: u64) -> Request {
    let (root, recipe) = attested_with_body_len(body_len);
    Request::Admit(
        group(),
        attempt(id),
        Input::Attested(root, recipe),
        Approvals::default(),
        fixture_deadline_ms(),
    )
}

#[test]
fn staging_limit_defaults_to_2gib_and_honors_host_hcfg() {
    hirsel_core_eval::validate::install();
    const TWO_GIB: u64 = 2 << 30;
    assert_eq!(ADMISSION_OBJECT.default, Some(TWO_GIB));
    assert_eq!(control_limits().object_bytes, TWO_GIB);

    // Default host.hcfg: 2 GiB staging and object_bytes ceiling admits a >512 MiB closure
    // (Cenote's 540,424,820-byte release) and refuses >2 GiB.
    {
        let (_dir, mut launcher, object_bytes) = open_launcher_from_hcfg(None);
        assert_eq!(object_bytes, TWO_GIB);

        launcher.handle(admit_request(1, 540_424_820));
        let seen = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Need(a, _, true) if *a == attempt(1))),
            "default 2 GiB staging must accept 515.4 MiB closure: {seen:?}"
        );
        launcher.handle(Request::Release(attempt(1)));

        launcher.handle(admit_request(2, TWO_GIB + 1));
        let refused = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            matches!(
                refused.as_slice(),
                [Event::AdmissionFailed(a, Failure::Invalid(why))]
                    if *a == attempt(2) && why.contains("ObjectBytes")
            ),
            "default 2 GiB ceiling must refuse >2 GiB closure: {refused:?}"
        );
    }

    // Custom host.hcfg above the 2 GiB default: cli::open_admission passes admission.object_bytes
    // to Admission::open so >2 GiB staging succeeds up to the configured 3 GiB bound and refuses
    // concurrent staging that exceeds 3 GiB with StagingBytes.
    {
        const THREE_GIB: u64 = 3 << 30;
        let hcfg = format!(
            "host_v1.Host(admission: Some(AdmissionSettings(object_bytes: Some({THREE_GIB}))))"
        );
        let (_dir, mut launcher, object_bytes) = open_launcher_from_hcfg(Some(&hcfg));
        assert_eq!(object_bytes, THREE_GIB);

        launcher.handle(admit_request(1, TWO_GIB + 1));
        let seen = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Need(a, _, true) if *a == attempt(1))),
            "host.hcfg 3 GiB staging must accept >2 GiB closure: {seen:?}"
        );

        launcher.handle(admit_request(2, TWO_GIB + 1));
        let refused = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            matches!(
                refused.as_slice(),
                [Event::AdmissionFailed(a, Failure::Invalid(why))]
                    if *a == attempt(2) && why.contains("StagingBytes")
            ),
            "second concurrent >2 GiB attempt must exceed configured 3 GiB staging: {refused:?}"
        );
        launcher.handle(Request::Release(attempt(1)));
    }

    // Custom host.hcfg below the 2 GiB default: staging is also bounded down to admission.object_bytes.
    {
        const ONE_MIB: u64 = 1 << 20;
        let hcfg = format!(
            "host_v1.Host(admission: Some(AdmissionSettings(object_bytes: Some({ONE_MIB}))))"
        );
        let (_dir, mut launcher, object_bytes) = open_launcher_from_hcfg(Some(&hcfg));
        assert_eq!(object_bytes, ONE_MIB);

        launcher.handle(admit_request(1, 700 << 10));
        let seen = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            seen.iter()
                .any(|e| matches!(e, Event::Need(a, _, true) if *a == attempt(1))),
            "first 700 KiB attempt fits within configured 1 MiB staging: {seen:?}"
        );

        launcher.handle(admit_request(2, 700 << 10));
        let refused = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::Need(_, _, true) | Event::AdmissionFailed(..)))
        });
        assert!(
            matches!(
                refused.as_slice(),
                [Event::AdmissionFailed(a, Failure::Invalid(why))]
                    if *a == attempt(2) && why.contains("StagingBytes")
            ),
            "second concurrent 700 KiB attempt must exceed configured 1 MiB staging: {refused:?}"
        );
        launcher.handle(Request::Release(attempt(1)));
    }
}

/// Bug: the launcher reported a publication root missing from its code store as a generic
/// Invalid, so the host fetched the recipe on every non-busy refusal, a bad one included.
/// Law: an absent root is MissingRecipe(R), the one failure the host fetches R on, and a
/// held recipe that does not decode is refused as Invalid.
#[test]
fn absent_publication_root_is_missing_recipe() {
    use hirsel_core_driver::{code_admission::ObjectKind, code_store::CodeStore};
    let (dir, mut launcher, _) = open_launcher_from_hcfg(None);
    let (absent, _) = attested_with_body_len(1);
    let held = CodeStore::new(dir.path().join("state/code"))
        .put(ObjectKind::Recipe, b"not a recipe")
        .unwrap()
        .hash;
    for (n, root) in [(1, absent), (2, held.0.to_vec())] {
        launcher.handle(Request::Admit(
            group(),
            attempt(n),
            Input::Publication(root.clone()),
            Approvals::default(),
            fixture_deadline_ms(),
        ));
        let seen = wait_until(&mut launcher, |events| {
            events
                .iter()
                .any(|e| matches!(e, Event::AdmissionFailed(..)))
        });
        let missing = n == 1;
        assert!(
            matches!(seen.as_slice(), [Event::AdmissionFailed(a, failure)] if *a == attempt(n)
            && match failure {
                Failure::MissingRecipe(r) => missing && *r == root,
                Failure::Invalid(_) => !missing,
                _ => false,
            }),
            "publication {n}: {seen:?}"
        );
    }
}
