use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::run_clean;
use std::path::Path;

// Stored generic instances use the same layout identities and ABI in both engines.
fn anchored_instance_key(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/instance-anchored.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let built = product
        .build(
            &DefPath::from_full("app@1/main/main").unwrap(),
            &native_options(backend, dir.path()),
        )
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn anchored_instance_key_cranelift() {
    anchored_instance_key(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn anchored_instance_key_llvm() {
    anchored_instance_key(Backend::Llvm);
}

// Stored generic instances use the same layout identities and ABI in both engines.
fn grouped_region_calls(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    for source in [
        include_str!("../../../../core/front/cases/body/call-region-grouped.hirsel"),
        include_str!("../../../../core/front/cases/body/callable-region-take-result.hirsel"),
    ] {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let built = product
            .build(
                &DefPath::from_full("app@1/main/main").unwrap(),
                &native_options(backend, dir.path()),
            )
            .unwrap();
        run_clean(&built.executable, 0);
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn grouped_region_calls_cranelift() {
    grouped_region_calls(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn grouped_region_calls_llvm() {
    grouped_region_calls(Backend::Llvm);
}

// OWN-20 / OWN-11 (ruling 7): results anchored to a `mut` parameter, read beside
// their frozen place and lent again by each `while let` iteration, in both engines.
fn mut_anchored_results(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/own-20-mut-anchor.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let built = product
        .build(
            &DefPath::from_full("app@1/main/main").unwrap(),
            &native_options(backend, dir.path()),
        )
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn mut_anchored_results_cranelift() {
    mut_anchored_results(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn mut_anchored_results_llvm() {
    mut_anchored_results(Backend::Llvm);
}

// Stored generic instances use the same layout identities and ABI in both engines.
fn anchored_map_rows(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    for source in [
        include_str!("../../../../core/front/cases/body/map-anchored.hirsel"),
        include_str!("../../../../core/front/cases/body/mut-scoped-regional-call.hirsel"),
    ] {
        let mut request = source_request(source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let built = product
            .build(
                &DefPath::from_full("app@1/main/main").unwrap(),
                &native_options(backend, dir.path()),
            )
            .unwrap();
        run_clean(&built.executable, 0);
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn anchored_map_rows_cranelift() {
    anchored_map_rows(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn anchored_map_rows_llvm() {
    anchored_map_rows(Backend::Llvm);
}

fn scalar_task_entry(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/scalar-task-entry.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 9;
    let built = product
        .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_task_entry_cranelift() {
    scalar_task_entry(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_task_entry_llvm() {
    scalar_task_entry(Backend::Llvm);
}

fn scalar_callable_instances(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (case, check) in [
        (
            include_str!("../../../../core/front/cases/body/generic-instances.hirsel"),
            "width()==72623859790382856u64 && wrapped()==72623859790382856u64 && pair()==145247719580765712u64 && swapped()==9u8 && unit()==3u8 && literal_tuple()==8u64 && literal_array()==3u64 && literal_nested()==6u64 && literal_single()==1u64 && float.to_bits64(literal_float())==4615063718147915776u64",
        ),
        (
            include_str!("../../../../core/front/cases/body/generic-callable-abi.hirsel"),
            "f()==7u8 && direct()==19u64 && zero()==9u64 && nested()==23u64",
        ),
        (
            include_str!("../../../../core/front/cases/body/closures-generic.hirsel"),
            "scalar()==7u64 && unit()==9u64 && pair()==13u64 && plain()==23u64",
        ),
        (
            include_str!("../../../../core/front/cases/body/callable-view-payload.hirsel"),
            "call(9u64)==10u64",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "{case}\npub fn main()->Result[(),Exit] {{ if {check} {{Ok(())}}else{{Error(Exit(status:1))}} }}"
        );
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let built = product
            .build(
                &DefPath::from_full("app@1/main/main").unwrap(),
                &native_options(backend, dir.path()),
            )
            .unwrap();
        run_clean(&built.executable, 0);
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_callable_instances_cranelift() {
    scalar_callable_instances(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_callable_instances_llvm() {
    scalar_callable_instances(Backend::Llvm);
}

fn scalar_key_carriage(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/scalar-key-carriage.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let built = product
        .build(
            &DefPath::from_full("app@1/main/main").unwrap(),
            &native_options(backend, dir.path()),
        )
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_key_carriage_cranelift() {
    scalar_key_carriage(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scalar_key_carriage_llvm() {
    scalar_key_carriage(Backend::Llvm);
}
