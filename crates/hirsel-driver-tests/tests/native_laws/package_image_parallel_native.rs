#[test]
fn parallel_package_images_match_serial_bytes_and_first_error() {
    use crate::image::{ImageStores, use_package_images};
    use std::time::Instant;

    let law = PackageLaw::new();
    let mut rows = package_image_rows(&law, "Clock");
    let source = (0..96)
        .map(|i| format!("pub fn value_{i}() -> u64 {{ {i}u64 }}\n"))
        .collect::<String>();
    law.library("extra", "fixture.test/extra", "1.0.0", &source, "");
    let extra = law.fixture("extra", "extra.hpkg");
    rows.push(package_image_row(
        "extra",
        extra.split_whitespace().last().unwrap(),
        "",
    ));
    package_image_app(
        &law,
        "app",
        "pub fn main() -> Result[(), Exit] { if upper.answer() + extra.value_0() != 42u64 { Error(Exit(status: 7u8)) } else { Ok(()) } }",
        &rows,
    );
    let compiler = hirsel_compiler_id::IDENTITY;
    let mut request =
        CheckRequest::directory(&law.path("app"), &law.libraries, &law.path("source")).unwrap();
    request.entry = None;
    let request = Driver::prepare_package_product(
        compiler,
        request,
        &law.path("toolchain"),
        &mut Meter::new(false),
        (false, crate::product::ProductLibraries::SourceTree),
    )
    .unwrap();
    let build = |request: &mut CheckRequest, jobs, dir: &str| {
        hirsel_guard::with_job_share(jobs, || {
            let start = Instant::now();
            let result = use_package_images(
                compiler,
                request,
                None,
                &ImageStores {
                    checked: &[],
                    produced: &law.path(dir),
                },
                None,
                &mut Meter::new(false),
            );
            eprintln!(
                "package images at {} jobs: {:.3} ms",
                hirsel_guard::jobs(),
                start.elapsed().as_secs_f64() * 1000.0
            );
            result
        })
    };
    for (jobs, dir) in [(1, "serial"), (2, "parallel")] {
        let mut input = request.clone();
        input.store = law.path(&format!("check-{dir}"));
        assert_eq!(build(&mut input, jobs, dir).unwrap(), Some(3));
        let product = Driver::new(compiler)
            .check(input, &mut Meter::new(false))
            .unwrap();
        assert!(product.accepted(), "{:?}", product.diagnostics);
    }
    let serial = package_images_in(&law.path("serial"));
    assert_eq!(serial.len(), 3);
    assert_eq!(serial, package_images_in(&law.path("parallel")));

    let mut refused = request;
    let upper = refused
        .inputs
        .packages
        .iter()
        .position(|p| p.package.name == "fixture.test/upper")
        .unwrap();
    refused.inputs.packages.swap(0, upper);
    for package in &mut refused.inputs.packages {
        let file = match package.package.name.as_str() {
            "fixture.test/lower" => law.path("lower"),
            "fixture.test/extra" => law.path("absent-source"),
            _ => continue,
        };
        let source = &mut package.sources[0];
        source.file = file;
        source.captured = None;
    }
    for jobs in [1, 2] {
        let error = build(&mut refused.clone(), jobs, "refused").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EISDIR));
    }
}
