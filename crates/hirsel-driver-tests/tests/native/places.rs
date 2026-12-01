//! CAP-7 for `places`: the narrowing of a `Places` grant, with the test as the
//! launcher's `places` service.
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

/// CAP-7 (Places). `ensure_only` and `within` refuse an excluded call with
/// `Denied` before any frame reaches the places service, narrowing twice keeps
/// both prefixes, and every admitted call carries the narrowed scope.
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
        "11 means an ensure-only grant removed, 12 means `within` admitted another key, 13 means a second narrowing dropped the first prefix, 14 and 15 mean an admitted call failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Only the two admitted calls reached the service, each naming parameter 0
    // and scoped to `a/`.
    let scope = {
        let mut scope = 0u64.to_le_bytes().to_vec();
        scope.extend_from_slice(&1u64.to_le_bytes());
        field(&mut scope, b"a/");
        scope
    };
    let mut ensure = vec![1];
    field(&mut ensure, b"a/x");
    field(&mut ensure, b"seed");
    ensure.extend_from_slice(&scope);
    let mut listing = vec![3, 0];
    listing.extend_from_slice(&10u64.to_le_bytes());
    listing.extend_from_slice(&scope);
    assert_eq!(service.join().unwrap(), vec![ensure, listing]);
}
