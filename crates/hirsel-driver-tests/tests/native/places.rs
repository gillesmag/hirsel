//! CAP-7 for `places`: the narrowing of a `Places` grant, with the test as the
//! launcher's `places` service.
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

/// CAP-7 (Places). `ensure_only`, `within` and `on` refuse an excluded call with
/// `Denied` before any frame reaches the places service, narrowing twice keeps
/// both limits, and every admitted call carries the narrowed scope and template.
/// bug: an `upgrade` with no template, or a grant narrowed to two templates, reaches
/// the host as a wide call; a `remove` through `on` loses its template and a fixed
/// class's host removes; a typed refusal decodes as another.
/// oracle: CAP-7 and launch.md "Open classes", by hand.
#[test]
fn narrowing_denies_before_the_service() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn main(hub: places.Places) -> Result[(), Exit] waits {
    let n = places.within(places.ensure_only(hub), b"a/")
    match places.ensure(n, b"b/x", b"seed") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 12)),
    }
    match places.ensure(places.within(n, b"a/y"), b"a/x", b"seed") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 13)),
    }
    let Ok(Created(first)) = places.ensure(n, b"a/x", b"seed") else {
        return Error(Exit(status: 14))
    }
    if first.base != "/place/p1/hirsel" { return Error(Exit(status: 14)) }
    match places.remove(n, b"a/x", first.place) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 11)),
    }
    match places.list(n, None, 10) {
        Ok(children) if list.len(children) == 1 => {},
        _ => return Error(Exit(status: 15)),
    }
    let tree = places.Tree(package: ".", grants: list.new(), files: list.new())
    let Ok(a) = places.publish(hub, tree) else {
        return Error(Exit(status: 16))
    }
    let Ok(b) = places.publish(hub, tree) else {
        return Error(Exit(status: 16))
    }
    match places.publish(hub, tree) {
        Error(Red(rows)) if list.len(rows) == 1 && rows[0] == "t" => {},
        _ => return Error(Exit(status: 16)),
    }
    let fates = places.Fates(all: None, entries: list.new())
    match places.upgrade(n, b"a/x", first.place, fates) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 17)),
    }
    let on_a = places.on(n, a.template)
    match places.upgrade(on_a, b"b/x", first.place, fates) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 18)),
    }
    let both = places.on(on_a, b.template)
    match places.ensure(both, b"a/x", b"seed") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 19)),
    }
    match places.list(both, None, 10) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 19)),
    }
    match places.upgrade(both, b"a/x", first.place, fates) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 19)),
    }
    match places.upgrade(on_a, b"a/x", first.place, fates) {
        Error(Unsettled(report)) if report == b"r" => {},
        _ => return Error(Exit(status: 20)),
    }
    match places.remove(places.on(places.on(hub, a.template), b.template), b"k", first.place) {
        Ok(()) => {},
        _ => return Error(Exit(status: 21)),
    }
    let narrowed = places.on(places.within(places.within(hub, b"a/"), b"a/y"), a.template)
    for pair in [(b"b/y", b"a/y1"), (b"a/x", b"a/y1"), (b"a/y1", b"b/y"), (b"a/y1", b"a/x")] {
        let Error(Denied) = places.ensure_from(narrowed, pair.0, b"", pair.1, Latest) else {
            return Error(Exit(status: 22))
        }
    }
    for p in [on_a, places.without_fork(narrowed), places.on(narrowed, b.template)] {
        let Error(Denied) = places.ensure_from(p, b"a/y1", b"", b"a/y2", Latest) else {
            return Error(Exit(status: 23))
        }
    }
    let Ok(Created(reach)) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", Latest) else {
        return Error(Exit(status: 24))
    }
    let Ok(Exists(again)) = places.ensure_from(narrowed, b"a/y1", b"seed", b"a/y2", Version(773)) else {
        return Error(Exit(status: 25))
    }
    if reach.place != again.place || again.base != "/place/fork/hirsel" {
        return Error(Exit(status: 26))
    }
    for i in 0u64 .. 17 {
        match (i, places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024))) {
            (0, Error(Full(Limit(KeyBytes(255))))) => {},
            (1, Error(Conflict)) => {},
            (2, Error(Gone)) => {},
            (3, Error(Denied)) => {},
            (4, Error(Unavailable)) => {},
            (5, Error(Unpublished)) => {},
            (6, Error(Busy)) => {},
            (7, Error(SourceMissing)) => {},
            (8, Error(NoHistory)) => {},
            (9, Error(Target(Past))) => {},
            (10, Error(Target(Future))) => {},
            (11, Error(Target(NoData))) => {},
            (12, Error(Target(InGap))) => {},
            (13, Error(Target(BelowFloor))) => {},
            (14, Error(Target(VersionAbsent))) => {},
            (15, Error(Unverified)) => {},
            (16, Error(Damaged)) => {},
            _ => return Error(Exit(status: 27)),
        }
    }
    let Error(Unsupported) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 28))
    }
    let Error(Full(ForkPhysicalBytes)) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 29))
    }
    let Error(Unavailable) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 30))
    }
    // A malformed success terminates the stream; the next request must not reach it.
    let Error(Unavailable) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", Latest) else {
        return Error(Exit(status: 31))
    }
    Ok(())
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Places").unwrap();
    let built = product.build(&entry, &options).unwrap();

    let (mut server, child) = UnixStream::pair().unwrap();
    let field = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
    };
    let service = std::thread::spawn(move || {
        // The places service as the platform host runs it: every frame it
        // receives, answered `Ok` so that a leaked call is visible to main.
        let mut frames = Vec::new();
        let mut publishes = 0u8;
        let mut fork_replies = [
            vec![0, 1],
            vec![0, 0],
            vec![1, 2, 255, 0, 0, 0, 0, 0, 0, 0],
            vec![2],
            vec![3],
            vec![4],
            vec![5],
            vec![6],
            vec![10],
            vec![13],
            vec![14],
            vec![15, 0],
            vec![15, 1],
            vec![15, 2],
            vec![15, 3],
            vec![15, 4],
            vec![15, 5],
            vec![16],
            vec![17],
            vec![18],
            vec![19],
            vec![0, 1],
        ]
        .into_iter();
        let mut word = [0; 8];
        while server.read_exact(&mut word).is_ok() {
            let mut frame = vec![0; u64::from_le_bytes(word) as usize];
            server.read_exact(&mut frame).unwrap();
            let mut reply = vec![0];
            match frame[0] {
                1 => {
                    reply.push(1);
                    field(&mut reply, b"p1");
                    field(&mut reply, b"/place/p1/hirsel");
                }
                3 => {
                    reply.extend_from_slice(&1u64.to_le_bytes());
                    field(&mut reply, b"a/x");
                    field(&mut reply, b"p1");
                    field(&mut reply, b"/place/p1/hirsel");
                }
                // Two templates, then a red gate.
                5 => {
                    publishes += 1;
                    if publishes < 3 {
                        field(&mut reply, &[publishes; 32]);
                        field(&mut reply, b"d");
                    } else {
                        reply = vec![8];
                        reply.extend_from_slice(&1u64.to_le_bytes());
                        field(&mut reply, b"t");
                    }
                }
                6 => {
                    reply = vec![11];
                    field(&mut reply, b"r");
                }
                8 => {
                    reply = fork_replies
                        .next()
                        .expect("an extra fork reached the service");
                    if frames.last().is_some_and(|last: &Vec<u8>| last[0] != 8) || reply == [0, 0] {
                        field(&mut reply, b"fork");
                        field(&mut reply, b"/place/fork/hirsel");
                    }
                }
                _ => {}
            }
            server
                .write_all(&(reply.len() as u64).to_le_bytes())
                .unwrap();
            server.write_all(&reply).unwrap();
            frames.push(frame);
        }
        frames
    });
    let output = Command::new(&built.executable)
        .env_clear()
        .env(hirsel_core_ids::launch::PLACES_ENV, "0")
        .stdin(std::os::fd::OwnedFd::from(child))
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "11 means an ensure-only grant removed, 12 means `within` admitted another key, 13 means a second narrowing dropped the first prefix, 14 and 15 mean an admitted call failed, 16 a publish answer was misread, 17 an upgrade with no template was not Denied, 18 `upgrade` escaped `within`, 19 two templates admitted a call, 20 a typed upgrade refusal was misread, 21 an admitted remove failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Only the admitted calls reached the service, each naming parameter 0 with its
    // grant's scope and template.
    let suffix = |prefix: Option<&[u8]>, template: Option<&[u8]>| {
        let mut out = 0u64.to_le_bytes().to_vec();
        out.extend_from_slice(&u64::from(prefix.is_some()).to_le_bytes());
        if let Some(prefix) = prefix {
            field(&mut out, prefix);
        }
        out.extend_from_slice(&u64::from(template.is_some()).to_le_bytes());
        if let Some(template) = template {
            field(&mut out, template);
        }
        out
    };
    let mut ensure = vec![1];
    field(&mut ensure, b"a/x");
    field(&mut ensure, b"seed");
    ensure.extend_from_slice(&suffix(Some(b"a/"), None));
    let mut listing = vec![3, 0];
    listing.extend_from_slice(&10u64.to_le_bytes());
    listing.extend_from_slice(&suffix(Some(b"a/"), None));
    let mut publish = vec![5];
    let mut tree = Vec::new();
    field(&mut tree, b".");
    tree.extend_from_slice(&0u64.to_le_bytes());
    tree.extend_from_slice(&0u64.to_le_bytes());
    field(&mut publish, &tree);
    publish.extend_from_slice(&suffix(None, None));
    let mut upgrade = vec![6];
    field(&mut upgrade, b"a/x");
    field(&mut upgrade, b"p1");
    let mut fates = vec![0];
    fates.extend_from_slice(&0u64.to_le_bytes());
    field(&mut upgrade, &fates);
    upgrade.extend_from_slice(&suffix(Some(b"a/"), Some(&[1; 32])));
    let mut remove = vec![2];
    field(&mut remove, b"k");
    field(&mut remove, b"p1");
    remove.extend_from_slice(&suffix(None, Some(&[1; 32])));
    let fork = |seed: &[u8], selector: &[u8]| {
        let mut frame = vec![8];
        field(&mut frame, b"a/y1");
        field(&mut frame, seed);
        field(&mut frame, b"a/y2");
        frame.extend_from_slice(selector);
        frame.extend_from_slice(&0u64.to_le_bytes());
        frame.extend_from_slice(&2u64.to_le_bytes());
        field(&mut frame, b"a/");
        field(&mut frame, b"a/y");
        frame.extend_from_slice(&1u64.to_le_bytes());
        field(&mut frame, &[1; 32]);
        frame
    };
    let mut expected = vec![
        ensure,
        listing,
        publish.clone(),
        publish.clone(),
        publish,
        upgrade,
        remove,
        fork(b"", &[0]),
        fork(b"seed", &[1, 5, 3, 0, 0, 0, 0, 0, 0]),
    ];
    expected.extend(std::iter::repeat_n(
        fork(b"", &[2, 0, 4, 0, 0, 0, 0, 0, 0]),
        20,
    ));
    assert_eq!(service.join().unwrap(), expected);
}

#[test]
fn delegated_stream_checks_the_partition_and_keeps_reply_loss_ambiguous() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn main(sessions: places.Places) -> Result[(), Exit] waits {
    let Some(partition) = places.delegated_prefix(sessions) else {
        let Error(Denied) = places.list(sessions, None, 1u32) else { return Error(Exit(status: 1)) }
        return Ok(())
    }
    let mut key = clone(partition)
    list.append(mut key, b"\x02s1")
    let mut broken = clone(partition)
    list.append(mut broken, b"\x82\x00s1")
    let selected = places.within(sessions, key)
    let Error(Denied) = places.ensure(sessions, broken, b"") else { return Error(Exit(status: 2)) }
    let Error(Denied) = places.ensure(sessions, partition, b"") else { return Error(Exit(status: 3)) }
    let Error(Denied) = places.list(places.within(selected, b"outside"), None, 1u32)
        else { return Error(Exit(status: 4)) }
    let Ok(Created(reach)) = places.ensure(selected, key, b"seed") else { return Error(Exit(status: 5)) }
    let Error(Denied) = places.remove(selected, key, reach.place) else { return Error(Exit(status: 6)) }
    let Error(InDoubt) = places.ensure(selected, key, b"seed") else { return Error(Exit(status: 7)) }
    Ok(())
}
"#;
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = native_options(Backend::Cranelift, dir.path());
    options
        .delegated_places
        .insert("sessions".into(), "session_pool".into());
    let built = product
        .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
        .unwrap();
    // A helper gets its compiled delegated position but no calling birth.
    let (mut helper_host, helper) = UnixStream::pair().unwrap();
    let helper_child = Command::new(&built.executable)
        .env_clear()
        .env(hirsel_core_ids::launch::PLACES_ENV, "0")
        .stdin(std::os::fd::OwnedFd::from(helper))
        .spawn()
        .unwrap();
    helper_host
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .unwrap();
    assert_eq!(helper_host.read(&mut [0]).unwrap(), 0);
    assert!(helper_child.wait_with_output().unwrap().status.success());
    let birth = format!("c{}", "a".repeat(40));
    let mut key = vec![41];
    key.extend_from_slice(birth.as_bytes());
    key.extend_from_slice(b"\x02s1");
    let (mut host, child) = UnixStream::pair().unwrap();
    let observer = std::thread::spawn(move || {
        let field = |out: &mut Vec<u8>, value: &[u8]| {
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value);
        };
        let mut arg = Vec::new();
        field(&mut arg, &key);
        arg.extend_from_slice(&[0; 8]); // no template, Ensure
        field(&mut arg, &key);
        field(&mut arg, b"seed");
        let mut expected = vec![9];
        expected.extend_from_slice(&0u64.to_le_bytes());
        expected.extend_from_slice(&10_000u32.to_le_bytes());
        expected.extend_from_slice(&(arg.len() as u64).to_le_bytes());
        expected.extend_from_slice(&arg);
        for attempt in 0..2 {
            let mut size = [0; 8];
            host.read_exact(&mut size).unwrap();
            assert_eq!(u64::from_le_bytes(size), expected.len() as u64);
            let mut body = vec![0; expected.len()];
            host.read_exact(&mut body).unwrap();
            assert_eq!(body, expected);
            if attempt == 0 {
                let mut reply = vec![0; 13]; // success, EnsuredResult, Ok, Created
                field(&mut reply, b"cbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
                field(&mut reply, b"/place/session/hirsel");
                host.write_all(&(reply.len() as u64).to_le_bytes()).unwrap();
                host.write_all(&reply).unwrap();
            }
        }
        // Lose the answer after consuming the second request.
    });
    let output = Command::new(&built.executable)
        .env_clear()
        .env(hirsel_core_ids::launch::PLACES_ENV, "0")
        .arg(format!("--hirsel-caller={birth}"))
        .stdin(std::os::fd::OwnedFd::from(child))
        .output()
        .unwrap();
    observer.join().unwrap();
    assert!(output.status.success(), "{output:?}");
}
