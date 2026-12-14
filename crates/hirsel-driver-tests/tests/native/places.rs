use crate::support::{native_options, source_request};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

#[test]
fn narrowing_denies_before_the_service() {
    check_narrowing(Backend::Cranelift);
}

#[test]
fn narrowing_denies_before_the_service_llvm() {
    check_narrowing(Backend::Llvm);
}

fn check_narrowing(backend: Backend) {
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
    let tree = places.Tree(package: ".", grants: list.new(), files: list.new(), assets: None)
    let digest: Inline[u8, 32] = [9u8; 32]
    let manifest = places.AssetManifest(roots: ["web"], files: [
        places.AssetFile(path: "web/file", digest: digest, len: 3u64),
    ])
    let Error(Denied(..)) = places.begin_assets(places.in_pool(hub, "p"), manifest) else {
        return Error(Exit(status: 41))
    }
    let Ok(upload) = places.begin_assets(hub, manifest) else { return Error(Exit(status: 42)) }
    let Ok(page) = places.need(hub, upload, 0) else { return Error(Exit(status: 43)) }
    if page.digests != [digest] || option.is_some(page.next) { return Error(Exit(status: 44)) }
    let Ok(()) = places.put(hub, upload, digest, 0, b"abc") else { return Error(Exit(status: 45)) }
    let Ok(assets) = places.finish_assets(hub, upload) else { return Error(Exit(status: 46)) }
    let release = places.Tree(package: ".", grants: list.new(), files: list.new(), assets: Some(assets))
    let Ok(a) = places.publish(hub, release) else {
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
    let pool = places.in_pool(hub, "project-42")
    let Ok(Created(..)) = places.ensure(places.within(pool, b"a/"), b"a/z", b"seed") else {
        return Error(Exit(status: 32))
    }
    let empties = [
        places.in_pool(pool, "project-43"),
        places.within(places.in_pool(pool, "project-43"), b"a/"),
        places.in_pool(hub, "Project-42"),
        places.in_pool(hub, ""),
        places.in_pool(hub, "-p"),
        places.in_pool(hub, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    ]
    for p in empties {
        let Error(Denied) = places.ensure(p, b"a/z", b"seed") else {
            return Error(Exit(status: 33))
        }
    }
    let Error(Denied(..)) = places.publish(pool, tree) else {
        return Error(Exit(status: 34))
    }
    let Ok(Created(..)) = places.ensure(places.in_pool(pool, "project-42"), b"a/z", b"seed") else {
        return Error(Exit(status: 35))
    }
    let Ok(Created(..)) = places.ensure(places.in_pool(hub, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), b"a/z", b"seed") else {
        return Error(Exit(status: 35))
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
    let Ok(places.Forked(ensured: Created(reach), cut: first_cut)) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", Latest) else {
        return Error(Exit(status: 24))
    }
    let Ok(places.Forked(ensured: Exists(again), cut: again_cut)) = places.ensure_from(narrowed, b"a/y1", b"seed", b"a/y2", Version(773)) else {
        return Error(Exit(status: 25))
    }
    if reach.place != again.place || again.base != "/place/fork/hirsel" || first_cut != again_cut {
        return Error(Exit(status: 26))
    }
    let Ok(places.Forked(ensured: Exists(by_cut), cut: third_cut)) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", Cut(first_cut)) else {
        return Error(Exit(status: 36))
    }
    if by_cut.place != reach.place || third_cut != first_cut {
        return Error(Exit(status: 37))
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
    let Error(CutMismatch) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 38))
    }
    let Error(CutExpired) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 39))
    }
    let Error(Full(CutBudget)) = places.ensure_from(narrowed, b"a/y1", b"", b"a/y2", At(1024)) else {
        return Error(Exit(status: 40))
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
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << grant_kind("Places").unwrap();
    let built = product.build(&entry, &options).unwrap();

    let (mut server, child) = UnixStream::pair().unwrap();
    let field = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
    };
    let mut sample_cut = vec![0u8; 101];
    sample_cut[0..8].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
    sample_cut[20] = 2;
    sample_cut[69..101].fill(0x5c);
    let sample_cut_for_service = sample_cut.clone();
    let service = std::thread::spawn(move || {
        let mut frames = Vec::new();
        let mut publishes = 0u8;
        let mut fork_replies = [
            vec![0, 1],
            vec![0, 0],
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
            vec![20],
            vec![21],
            vec![22],
            vec![0, 1],
        ]
        .into_iter();
        let mut fork_ok_count = 0usize;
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
                14 => match frame[9] {
                    0 | 3 => reply.extend_from_slice(&[7; 16]),
                    1 => {
                        reply.push(0);
                        reply.extend_from_slice(&[9; 32]);
                    }
                    2 => {}
                    subtag => panic!("unexpected staging subtag {subtag}"),
                },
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
                    if reply[0] == 0 {
                        fork_ok_count += 1;
                        field(&mut reply, b"fork");
                        field(&mut reply, b"/place/fork/hirsel");
                        if fork_ok_count <= 3 {
                            reply.extend_from_slice(&sample_cut_for_service);
                        }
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
        "11 means an ensure-only grant removed, 12 means `within` admitted another key, 13 means a second narrowing dropped the first prefix, 14 and 15 mean an admitted call failed, 16 a publish answer was misread, 17 an upgrade with no template was not Denied, 18 `upgrade` escaped `within`, 19 two templates admitted a call, 20 a typed upgrade refusal was misread, 21 an admitted remove failed, 32 a partitioned ensure failed, 33 a contradicted or invalid partition was admitted, 34 a publish through a partition was admitted, 35 an equal or 64-byte partition was refused: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let partitioned = |prefix: Option<&[u8]>, template: Option<&[u8]>, label: Option<&[u8]>| {
        let mut out = 0u64.to_le_bytes().to_vec();
        out.extend_from_slice(&u64::from(prefix.is_some()).to_le_bytes());
        if let Some(prefix) = prefix {
            field(&mut out, prefix);
        }
        out.extend_from_slice(&u64::from(template.is_some()).to_le_bytes());
        if let Some(template) = template {
            field(&mut out, template);
        }
        out.push(u8::from(label.is_some()));
        if let Some(label) = label {
            field(&mut out, label);
        }
        out
    };
    let suffix =
        |prefix: Option<&[u8]>, template: Option<&[u8]>| partitioned(prefix, template, None);
    let pool_ensure = |prefix: Option<&[u8]>, label: &[u8]| {
        let mut frame = vec![1];
        field(&mut frame, b"a/z");
        field(&mut frame, b"seed");
        frame.extend_from_slice(&partitioned(prefix, None, Some(label)));
        frame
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
    field(&mut tree, b"");
    field(&mut tree, b".");
    tree.extend_from_slice(&0u64.to_le_bytes());
    tree.extend_from_slice(&0u64.to_le_bytes());
    field(&mut publish, &tree);
    publish.extend_from_slice(&suffix(None, None));
    let stage = |body: &[u8]| {
        let mut frame = vec![14];
        field(&mut frame, body);
        frame.extend_from_slice(&suffix(None, None));
        frame
    };
    let mut manifest = vec![0];
    manifest.extend_from_slice(&1u64.to_le_bytes());
    field(&mut manifest, b"web");
    manifest.extend_from_slice(&1u64.to_le_bytes());
    field(&mut manifest, b"web/file");
    manifest.extend_from_slice(&[9; 32]);
    manifest.extend_from_slice(&3u64.to_le_bytes());
    let mut need = vec![1];
    need.extend_from_slice(&[7; 16]);
    need.extend_from_slice(&0u64.to_le_bytes());
    let mut put = vec![2];
    put.extend_from_slice(&[7; 16]);
    put.extend_from_slice(&[9; 32]);
    put.extend_from_slice(&0u64.to_le_bytes());
    put.extend_from_slice(b"abc");
    let mut finish = vec![3];
    finish.extend_from_slice(&[7; 16]);
    let mut release = vec![5];
    let mut selected = Vec::new();
    field(&mut selected, &[7; 16]);
    selected.extend_from_slice(&tree[8..]);
    field(&mut release, &selected);
    release.extend_from_slice(&suffix(None, None));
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
        frame.push(0);
        frame
    };
    let mut cut_selector = vec![3u8];
    cut_selector.extend_from_slice(&sample_cut);
    let mut expected = vec![
        ensure,
        listing,
        stage(&manifest),
        stage(&need),
        stage(&put),
        stage(&finish),
        release,
        publish.clone(),
        publish,
        upgrade,
        remove,
        pool_ensure(Some(b"a/"), b"project-42"),
        pool_ensure(None, b"project-42"),
        pool_ensure(None, &[b'a'; 64]),
        fork(b"", &[0]),
        fork(b"seed", &[1, 5, 3, 0, 0, 0, 0, 0, 0]),
        fork(b"", &cut_selector),
    ];
    expected.extend(std::iter::repeat_n(
        fork(b"", &[2, 0, 4, 0, 0, 0, 0, 0, 0]),
        23,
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
    let Error(Denied) = places.ensure(places.in_pool(selected, "project-42"), key, b"seed")
        else { return Error(Exit(status: 8)) }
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
        arg.extend_from_slice(&[0; 8]);
        field(&mut arg, &key);
        field(&mut arg, b"seed");
        for attempt in 0..2u64 {
            let mut expected = vec![9];
            expected.extend_from_slice(&(attempt + 1).to_le_bytes());
            expected.extend_from_slice(&0u64.to_le_bytes());
            expected.extend_from_slice(&10_000u32.to_le_bytes());
            expected.extend_from_slice(&(arg.len() as u64).to_le_bytes());
            expected.extend_from_slice(&arg);
            let mut size = [0; 8];
            host.read_exact(&mut size).unwrap();
            assert_eq!(u64::from_le_bytes(size), expected.len() as u64);
            let mut body = vec![0; expected.len()];
            host.read_exact(&mut body).unwrap();
            assert_eq!(body, expected);
            if attempt == 0 {
                let mut reply = vec![0x80];
                reply.extend_from_slice(&1u64.to_le_bytes());
                reply.extend_from_slice(&[0; 13]);
                field(&mut reply, b"cbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
                field(&mut reply, b"/place/session/hirsel");
                host.write_all(&(reply.len() as u64).to_le_bytes()).unwrap();
                host.write_all(&reply).unwrap();
            }
        }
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

#[test]
fn typed_hub_calls_use_only_the_bound_slot_and_canonical_payload() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("hirsel.hcfg"),
        r#"pkg_v1.Package(
        name: "local/calling", version: "1.0.0", min_hirsel: "0.4.4",
        charge: ChargeV1, dependencies: [], sources: [("main.hirsel", "main")],
    )"#,
    )
    .unwrap();
    std::fs::write(app.join("main.hirsel"), r#"
pub fn main(args: Args, vendor: places.Hub[u16, u32], mirror: places.Hub[u16, u32]) -> Result[(), Exit] waits {
    let ask: fn(places.Hub[u16,u32], take u16, u32) -> Result[u32, places.HubError] waits = places.hub_call
    let Error(Deadline) = ask(vendor, 123u16, 0u32) else { return Error(Exit(status: 1)) }
    let Ok(value) = ask(vendor, 123u16, 10001u32) else { return Error(Exit(status: 2)) }
    if value != 0x01020304u32 { return Error(Exit(status: 3)) }
    let Error(InDoubt) = places.hub_call(vendor, 124u16, 3000u32) else { return Error(Exit(status: 4)) }
    let Error(InDoubt) = places.hub_call(vendor, 125u16, 3000u32) else { return Error(Exit(status: 5)) }
    Ok(())
}
"#).unwrap();
    let request = hirsel_core_driver::CheckRequest::program(
        &app,
        &crate::support::workspace().join("core"),
        &dir.path().join("store"),
    )
    .unwrap();
    let entry = request.entry.clone().unwrap();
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
        .hub_entries
        .insert("vendor".into(), "complete".into());
    let incomplete = product.build(&entry, &options).unwrap();
    let (mut probe, endpoint) = UnixStream::pair().unwrap();
    let refused = Command::new(&incomplete.executable)
        .env_clear()
        .env(hirsel_core_ids::launch::PLACES_ENV, "0")
        .arg(format!("--hirsel-caller=c{}", "a".repeat(40)))
        .stdin(std::os::fd::OwnedFd::from(endpoint))
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("parameter `mirror`"),
        "{refused:?}"
    );
    assert_eq!(probe.read(&mut [0]).unwrap(), 0);

    options.hub_entries.insert("mirror".into(), "echo".into());
    let built = product.build(&entry, &options).unwrap();
    let (mut host, child) = UnixStream::pair().unwrap();
    let observer = std::thread::spawn(move || {
        for (id, (arg, timeout, answer)) in (1u64..).zip([
            (123u16, 10000u32, &[0, 4, 3, 2, 1][..]),
            (124, 3000, &[0, 4, 3, 2, 1, 0][..]),
            (125, 3000, &[][..]),
        ]) {
            let mut observed = [0; 39];
            host.read_exact(&mut observed).unwrap();
            let mut expected = 31u64.to_le_bytes().to_vec();
            expected.push(9);
            expected.extend_from_slice(&id.to_le_bytes());
            expected.extend_from_slice(&1u64.to_le_bytes());
            expected.extend_from_slice(&timeout.to_le_bytes());
            expected.extend_from_slice(&2u64.to_le_bytes());
            expected.extend_from_slice(&arg.to_le_bytes());
            assert_eq!(observed.as_slice(), expected);
            if !answer.is_empty() {
                host.write_all(&(9 + answer.len() as u64).to_le_bytes())
                    .unwrap();
                host.write_all(&[0x80]).unwrap();
                host.write_all(&id.to_le_bytes()).unwrap();
                host.write_all(answer).unwrap();
            }
        }
    });
    let output = Command::new(&built.executable)
        .env_clear()
        .env(hirsel_core_ids::launch::PLACES_ENV, "0")
        .arg(format!("--hirsel-caller=c{}", "a".repeat(40)))
        .stdin(std::os::fd::OwnedFd::from(child))
        .output()
        .unwrap();
    observer.join().unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn cut_id_codec_and_resolve_cut_wire() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn main(hub: places.Places) -> Result[(), Exit] waits {
    let mut expected_root: Inline[u8, 32] = [0u8; 32]
    for i in 0u64 .. 32 {
        expected_root[i] = int.truncate(0xa0u64 + i)
    }
    let id = places.CutId(
        store_hi: 0x0102030405060708u64,
        store_lo: 0x1112131415161718u64,
        branch: 0x21222324u32,
        boundary: places.CutBoundary(
            source_kind: 2u8,
            base_ordinal: 0x3132333435363738u64,
            base_digest: 0x4142434445464748u64,
            unit: 0x5152535455565758u64,
            epoch: 0x6162636465666768u64,
            unit_digest: 0x7172737475767778u64,
            frame_end: 0x8182838485868788u64,
        ),
        root: expected_root,
    )
    let raw = places.cut_id_bytes(id)
    if list.len(raw) != 101 {
        return Error(Exit(status: 11))
    }
    let Ok(decoded) = places.cut_id_of_bytes(raw) else {
        return Error(Exit(status: 12))
    }
    if decoded != id {
        return Error(Exit(status: 13))
    }
    // Short and long give Damaged; retired source_kind (1) and unknown (3) give Unsupported.
    let Error(Damaged) = places.cut_id_of_bytes(list.slice(raw, 0, 100)) else {
        return Error(Exit(status: 14))
    }
    let mut too_long = clone(raw)
    list.push(mut too_long, 0u8)
    let Error(Damaged) = places.cut_id_of_bytes(too_long) else {
        return Error(Exit(status: 15))
    }
    let mut retired = clone(raw)
    retired[20] = 1u8
    let Error(Unsupported) = places.cut_id_of_bytes(retired) else {
        return Error(Exit(status: 16))
    }
    let mut invalid_kind = clone(raw)
    invalid_kind[20] = 3u8
    let Error(Unsupported) = places.cut_id_of_bytes(invalid_kind) else {
        return Error(Exit(status: 17))
    }

    // Narrowing denies resolve_cut before any frame reaches the service.
    let narrowed = places.within(hub, b"a/")
    let Error(Denied) = places.resolve_cut(narrowed, b"b/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 21))
    }
    let Error(Denied) = places.resolve_cut(places.without_fork(narrowed), b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 22))
    }
    let Error(Denied) = places.resolve_cut(places.ensure_only(narrowed), b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 23))
    }
    let Error(Denied) = places.resolve_cut(places.in_pool(narrowed, ""), b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 24))
    }

    // Rust service sends the hand-built §1.1 vector; Hirsel decodes and cross-checks it.
    let Ok(got) = places.resolve_cut(narrowed, b"a/x", Version(773), EvaluateOnly) else {
        return Error(Exit(status: 31))
    }
    if got != id || places.cut_id_bytes(got) != raw {
        return Error(Exit(status: 32))
    }
    let Error(Unsupported) = places.resolve_cut(
        narrowed,
        b"a/x",
        At(1024),
        Promotable(1700000000000u64, 4194304u64),
    ) else {
        return Error(Exit(status: 33))
    }
    let Error(SourceMissing) = places.resolve_cut(narrowed, b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 34))
    }
    let Error(Target(VersionAbsent)) = places.resolve_cut(narrowed, b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 35))
    }
    let Error(CutMismatch) = places.resolve_cut(narrowed, b"a/x", Cut(id), EvaluateOnly) else {
        return Error(Exit(status: 38))
    }
    let Error(CutExpired) = places.resolve_cut(narrowed, b"a/x", Cut(id), EvaluateOnly) else {
        return Error(Exit(status: 39))
    }
    let Error(Full(CutBudget)) = places.resolve_cut(
        narrowed,
        b"a/x",
        Latest,
        Promotable(1700000000000u64, 4194304u64),
    ) else {
        return Error(Exit(status: 40))
    }
    // A malformed 100-byte OK reply breaks the stream; the next call must not reach it.
    let Error(Unavailable) = places.resolve_cut(narrowed, b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 36))
    }
    let Error(Unavailable) = places.resolve_cut(narrowed, b"a/x", Latest, EvaluateOnly) else {
        return Error(Exit(status: 37))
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

    let mut vector = Vec::with_capacity(101);
    vector.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    vector.extend_from_slice(&0x1112_1314_1516_1718u64.to_le_bytes());
    vector.extend_from_slice(&0x2122_2324u32.to_le_bytes());
    vector.push(2u8);
    vector.extend_from_slice(&0x3132_3334_3536_3738u64.to_le_bytes());
    vector.extend_from_slice(&0x4142_4344_4546_4748u64.to_le_bytes());
    vector.extend_from_slice(&0x5152_5354_5556_5758u64.to_le_bytes());
    vector.extend_from_slice(&0x6162_6364_6566_6768u64.to_le_bytes());
    vector.extend_from_slice(&0x7172_7374_7576_7778u64.to_le_bytes());
    vector.extend_from_slice(&0x8182_8384_8586_8788u64.to_le_bytes());
    for i in 0u8..32 {
        vector.push(0xa0 + i);
    }
    assert_eq!(vector.len(), 101);

    let (mut server, child) = UnixStream::pair().unwrap();
    let field = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
    };
    let ok_reply = [&[0u8][..], &vector].concat();
    let bad_ok_reply = [&[0u8][..], &vector[..100]].concat();
    let service = std::thread::spawn(move || {
        let mut frames = Vec::new();
        let mut replies = [
            ok_reply,
            vec![18],
            vec![13],
            vec![15, 5],
            vec![20],
            vec![21],
            vec![22],
            bad_ok_reply,
        ]
        .into_iter();
        let mut word = [0; 8];
        while server.read_exact(&mut word).is_ok() {
            let mut frame = vec![0; u64::from_le_bytes(word) as usize];
            server.read_exact(&mut frame).unwrap();
            let reply = replies
                .next()
                .expect("an extra resolve_cut reached the service");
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
        "cut_id_codec_and_resolve_cut_wire failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let resolve_frame = |selector: &[u8], mode: &[u8]| {
        let mut frame = vec![7];
        field(&mut frame, b"a/x");
        frame.extend_from_slice(selector);
        frame.extend_from_slice(mode);
        frame.extend_from_slice(&0u64.to_le_bytes());
        frame.extend_from_slice(&1u64.to_le_bytes());
        field(&mut frame, b"a/");
        frame.extend_from_slice(&0u64.to_le_bytes());
        frame.push(0);
        frame
    };
    let mut promotable = vec![1u8];
    promotable.extend_from_slice(&1_700_000_000_000u64.to_le_bytes());
    promotable.extend_from_slice(&4_194_304u64.to_le_bytes());
    let mut cut_sel = vec![3u8];
    cut_sel.extend_from_slice(&vector);
    let expected = vec![
        resolve_frame(&[1, 5, 3, 0, 0, 0, 0, 0, 0], &[0]),
        resolve_frame(&[2, 0, 4, 0, 0, 0, 0, 0, 0], &promotable),
        resolve_frame(&[0], &[0]),
        resolve_frame(&[0], &[0]),
        resolve_frame(&cut_sel, &[0]),
        resolve_frame(&cut_sel, &[0]),
        resolve_frame(&[0], &promotable),
        resolve_frame(&[0], &[0]),
    ];
    assert_eq!(service.join().unwrap(), expected);
}
