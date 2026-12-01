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
    match places.remove(n, b"a/x") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 11)),
    }
    match places.ensure(n, b"b/x", b"seed") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 12)),
    }
    match places.ensure(places.within(n, b"a/y"), b"a/x", b"seed") {
        Error(Denied) => {},
        _ => return Error(Exit(status: 13)),
    }
    match places.ensure(n, b"a/x", b"seed") {
        Ok(Created(reach)) if reach.base == "/place/p1/hirsel" => {},
        _ => return Error(Exit(status: 14)),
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
    match places.upgrade(n, b"a/x", fates) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 17)),
    }
    let on_a = places.on(n, a.template)
    match places.upgrade(on_a, b"b/x", fates) {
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
    match places.upgrade(both, b"a/x", fates) {
        Error(Denied) => {},
        _ => return Error(Exit(status: 19)),
    }
    match places.upgrade(on_a, b"a/x", fates) {
        Error(Unsettled(report)) if report == b"r" => {},
        _ => return Error(Exit(status: 20)),
    }
    match places.remove(places.on(places.on(hub, a.template), b.template), b"k") {
        Ok(()) => {},
        _ => return Error(Exit(status: 21)),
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
    let mut fates = vec![0];
    fates.extend_from_slice(&0u64.to_le_bytes());
    field(&mut upgrade, &fates);
    upgrade.extend_from_slice(&suffix(Some(b"a/"), Some(&[1; 32])));
    let mut remove = vec![2];
    field(&mut remove, b"k");
    remove.extend_from_slice(&suffix(None, Some(&[1; 32])));
    assert_eq!(
        service.join().unwrap(),
        vec![
            ensure,
            listing,
            publish.clone(),
            publish.clone(),
            publish,
            upgrade,
            remove
        ]
    );
}
