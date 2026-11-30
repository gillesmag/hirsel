//! HCFG-VALIDATE-1 identity laws the corpus cannot state: they compare the
//! artifacts of related requests.
use crate::tests::request;
use crate::{CheckRequest, Driver, Meter, PackageManifest, package};
use std::path::Path;

fn artifact(source: &str) -> super::Artifact {
    let dir = tempfile::tempdir().unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut req = request(source, dir.path());
    req.inputs.packages[0]
        .dependencies
        .extend([package("core"), package("std")]);
    req.inputs
        .packages
        .push(PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap());
    req.inputs
        .packages
        .push(CheckRequest::source_std(&root.join("core/std")).unwrap());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let refused: Vec<&str> = product
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();
    assert!(refused.is_empty(), "{refused:?}");
    let [artifact] = product.validation.as_slice() else {
        panic!("one hook, found {}", product.validation.len());
    };
    assert!(artifact.digests.iter().all(Option::is_some));
    artifact.clone()
}

fn pool(compare: &str, doc: &str) -> String {
    format!(
        "fn ordered(low: u64, high: u64) -> bool {{ low {compare} high }}\n\
         @validate(check_pool)\n\
         type Pool {{\n{doc}    min_conns: u64,\n    max_conns: u64,\n}}\n\
         fn check_pool(p: Pool, mut c: std.data.Check[Pool]) -> () {{\n\
         \x20   if !ordered(p.min_conns, p.max_conns) {{\n\
         \x20       let low = std.data.path(p, \"min_conns\")\n\
         \x20       let high = std.data.path(p, \"max_conns\")\n\
         \x20       std.data.issue(mut c, \"pool.order\", \"min_conns must be at most max_conns\", low, Some(high))\n\
         \x20   }}\n}}\n"
    )
}

/// The hook's only use of `<=` is in a helper it calls. An identity that
/// covered the hook's own body alone would let a reader keep a stale verdict
/// after the helper changed, so the helper's code must reach the digest. A
/// comment on a field changes no code: only the source map, which carries the
/// field's position, may differ.
#[test]
fn helper_code_changes_the_artifact_and_a_comment_changes_only_the_source_map() {
    let base = artifact(&pool("<=", ""));
    let helper = artifact(&pool("<", ""));
    let documented = artifact(&pool("<=", "    /// The smallest pool the owner opens.\n"));
    assert_ne!(base.digests, helper.digests);
    assert_eq!(base.digests, documented.digests);
    assert_ne!(base.source_map.digest, documented.source_map.digest);
}
