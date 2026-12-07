use super::*;

pub(super) fn product(dir: &Path) -> Arc<CheckProduct> {
    product_of(dir, BITS)
}

const BITS: &str = r#"
pub fn main(d: Dir, i: Stdin, o: Stdout, e: Stderr) -> Result[(), Exit] waits {
let mut bits: Bytes = list.with_capacity(3)
list.push(mut bits, if stdin.is_terminal(i) { 1u8 } else { 0u8 })
list.push(mut bits, if stdout.is_terminal(o) { 1u8 } else { 0u8 })
list.push(mut bits, if stderr.is_terminal(e) { 1u8 } else { 0u8 })
let mut f = result.unwrap(host.open(d, "bits", CreateNew))
result.unwrap(host.write(mut f, bits))
Ok(())
}
"#;

pub(super) fn product_of(dir: &Path, source: &str) -> Arc<CheckProduct> {
    product_in_package(dir, source, &DefPath::from_full("app@1/main/main").unwrap())
}

pub(super) fn product_in_package(dir: &Path, source: &str, entry: &DefPath) -> Arc<CheckProduct> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let mut request = crate::tests::request(source, dir);
    request.inputs.packages[0].package = entry.0.package.clone();
    request.entry = Some(entry.clone());
    request.inputs.packages[0]
        .dependencies
        .push(package("core"));
    request
        .inputs
        .packages
        .push(PackageManifest::directory(&root, package("core"), true).unwrap());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    product
}

pub(super) fn options(backend: Backend, dir: &Path) -> NativeOptions {
    let mut options =
        crate::test_fixtures::native_options(hirsel_compiler_id::IDENTITY, backend, dir);
    for name in ["Stdin", "Stdout", "Stderr"] {
        options.grant_mask |= 1 << hirsel_pkg::grant::kind(name).unwrap();
    }
    options.directories.push(dir.to_str().unwrap().into());
    options
}
