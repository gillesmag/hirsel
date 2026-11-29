use super::case_runs::ordered_case;
use crate::support::{native_options, source_request};
use hirsel_core_driver::{Backend, Driver, Meter, NativeStop, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::run_clean;
use std::path::Path;

// The shared core-source harness checks and runs the callable cases without a
// second fixture core or a separate runtime convention.
fn captured_formal_regions(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-region-captured.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn captured_formal_regions_cranelift() {
    captured_formal_regions(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn captured_formal_regions_llvm() {
    captured_formal_regions(Backend::Llvm);
}

// One generic instance demanded from a generic relay and from a plain caller
// (m2b-table-tx-951's generic_relay): both engines agree with the evaluator.
fn generic_relay(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/generic-relay-one-instance.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_relay_cranelift() {
    generic_relay(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_relay_llvm() {
    generic_relay(Backend::Llvm);
}

fn map_churn(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let core = dir.path().join("core");
    std::fs::create_dir(&core).unwrap();
    for file in std::fs::read_dir(root.join("core/core")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "hirsel") {
            std::fs::copy(&path, core.join(path.file_name().unwrap())).unwrap();
        }
    }
    let map = core.join("map.hirsel");
    let mut source = std::fs::read_to_string(&map).unwrap();
    source.push_str(include_str!(
        "../../../../core/front/fixtures/map-test-capacity.hirsel"
    ));
    std::fs::remove_file(&map).unwrap();
    std::fs::write(map, source).unwrap();
    let mut request = source_request(
        include_str!("../../../../core/front/fixtures/map-churn.hirsel"),
        dir.path(),
    );
    request.inputs.packages[1] = PackageManifest::directory(&core, package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/map-churn-owners.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn map_churn_cranelift() {
    map_churn(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn map_churn_llvm() {
    map_churn(Backend::Llvm);
}
fn bytes_callable(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-bytes.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn bytes_callable_cranelift() {
    bytes_callable(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn bytes_callable_llvm() {
    bytes_callable(Backend::Llvm);
}

fn map_string_words(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/map-string-words.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn map_string_words_cranelift() {
    map_string_words(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn map_string_words_llvm() {
    map_string_words(Backend::Llvm);
}

fn callable_item_conversions(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-item-conversions.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn callable_item_conversions_cranelift() {
    callable_item_conversions(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn callable_item_conversions_llvm() {
    callable_item_conversions(Backend::Llvm);
}

// A capture first used in an arm the first call skips is read on every other path
// (native-model-fault-1023): both engines agree with the evaluator.
fn capture_first_use_branch(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-capture-first-use-branch.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn capture_first_use_branch_cranelift() {
    capture_first_use_branch(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn capture_first_use_branch_llvm() {
    capture_first_use_branch(Backend::Llvm);
}

// Captures first used under a guard, pattern, `?`, isolate, finalized resource, `for`,
// generic layout, stored, recursive, child-task, handle, String, Arc and region shape.
fn capture_families(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/callable-capture-families.hirsel");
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
fn capture_families_cranelift() {
    capture_families(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn capture_families_llvm() {
    capture_families(Backend::Llvm);
}

fn captured_callback(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-captured-callback.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn captured_callback_cranelift() {
    captured_callback(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn captured_callback_llvm() {
    captured_callback(Backend::Llvm);
}

fn aggregate_callback(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-aggregate.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-aggregate-captured.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-aggregate-overwrite.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-aggregate-viewed.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_callback_cranelift() {
    aggregate_callback(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_callback_llvm() {
    aggregate_callback(Backend::Llvm);
}

fn aggregate_owned_projection(backend: Backend) {
    ordered_case(
        backend,
        include_str!(
            "../../../../core/front/cases/body/callable-aggregate-owned-projection.hirsel"
        ),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_owned_projection_cranelift() {
    aggregate_owned_projection(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn aggregate_owned_projection_llvm() {
    aggregate_owned_projection(Backend::Llvm);
}

fn owning_callable_scoped_views(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-own-scoped.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn owning_callable_scoped_views_cranelift() {
    owning_callable_scoped_views(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn owning_callable_scoped_views_llvm() {
    owning_callable_scoped_views(Backend::Llvm);
}

fn scoped_callback_mutation(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-mut-reset.hirsel"),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (source, rule, call) in [
        (
            include_str!("../../../../core/front/cases/body/callable-mut-replace-refused.hirsel"),
            "OWN-11",
            "replace_cb(mut cb,fn(x:u64)->u64{x})",
        ),
        (
            include_str!("../../../../core/front/cases/body/callable-mut-wrap-refused.hirsel"),
            "OWN-21",
            "wrap_cb(mut cb)",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "{source}\npub fn main()->Result[(),Exit] {{let mut cb:scoped fn(u64)->u64=fn(x:u64)->u64{{x}};{call};Ok(())}}\n"
        );
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert_eq!(
            product
                .diagnostics
                .iter()
                .map(|d| d.rule.as_str())
                .collect::<Vec<_>>(),
            [rule]
        );
        assert!(product.incomplete.is_empty());
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        assert!(
            matches!(product.build(&entry,&native_options(backend,dir.path())),Err(NativeStop::Check(message)) if message.contains(rule))
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_callback_mutation_cranelift() {
    scoped_callback_mutation(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_callback_mutation_llvm() {
    scoped_callback_mutation(Backend::Llvm);
}

fn slots_needs_drop(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let core = dir.path().join("core");
    std::fs::create_dir(&core).unwrap();
    for file in std::fs::read_dir(root.join("core/core")).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_some_and(|e| e == "hirsel") {
            std::fs::copy(&path, core.join(path.file_name().unwrap())).unwrap();
        }
    }
    let file = core.join("list.hirsel");
    let mut source = std::fs::read_to_string(&file).unwrap();
    source.push_str(include_str!(
        "../../../../core/front/fixtures/slots-needs-drop.hirsel"
    ));
    std::fs::remove_file(&file).unwrap();
    std::fs::write(file, source).unwrap();
    let mut request = source_request(
        "pub fn main()->Result[(),Exit] {if list.needs_drop_law() {Ok(())}else{Error(Exit(status:1))}}",
        dir.path(),
    );
    request.inputs.packages[1] = PackageManifest::directory(&core, package("core"), true).unwrap();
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
fn slots_needs_drop_cranelift() {
    slots_needs_drop(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn slots_needs_drop_llvm() {
    slots_needs_drop(Backend::Llvm);
}

fn map_clone(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/map-clone.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn map_clone_cranelift() {
    map_clone(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn map_clone_llvm() {
    map_clone(Backend::Llvm);
}

fn invocation_region_headers(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-closure-header-anchor-gap.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn invocation_region_headers_cranelift() {
    invocation_region_headers(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn invocation_region_headers_llvm() {
    invocation_region_headers(Backend::Llvm);
}

fn scoped_result_regions(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-scoped-region-result.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_result_regions_cranelift() {
    scoped_result_regions(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_result_regions_llvm() {
    scoped_result_regions(Backend::Llvm);
}

fn dynamic_plain_callable_fits(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-dynamic-plain-fit.hirsel"),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(
        include_str!("../../../../core/front/cases/body/callable-capability-spawn.hirsel"),
        dir.path(),
    );
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = (1 << 9) | (1 << 4);
    let built = product
        .build(&DefPath::from_full("app@1/main/main").unwrap(), &options)
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn dynamic_plain_callable_fits_cranelift() {
    dynamic_plain_callable_fits(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn dynamic_plain_callable_fits_llvm() {
    dynamic_plain_callable_fits(Backend::Llvm);
}

fn scoped_callable_returns(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-returned-descriptors.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-outer-environment.hirsel"),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for source in [
        include_str!(
            "../../../../core/front/cases/body/callable-returned-environment-refused.hirsel"
        ),
        include_str!("../../../../core/front/cases/body/callable-returned-call-refused.hirsel"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source =
            format!("{source}\npub fn main()->Result[(),Exit] {{let _ = make(1u64); Ok(())}}\n");
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert_eq!(
            product
                .diagnostics
                .iter()
                .map(|d| d.rule.as_str())
                .collect::<Vec<_>>(),
            ["OWN-21"]
        );
        assert!(product.incomplete.is_empty());
        assert!(
            matches!(product.build(&DefPath::from_full("app@1/main/main").unwrap(),&native_options(backend,dir.path())),Err(NativeStop::Check(message)) if message.contains("OWN-21"))
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_callable_returns_cranelift() {
    scoped_callable_returns(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_callable_returns_llvm() {
    scoped_callable_returns(Backend::Llvm);
}

fn scoped_environment_placement(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-scoped-placement.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-written-anchor.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-written-anchor-activation.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_environment_placement_cranelift() {
    scoped_environment_placement(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn scoped_environment_placement_llvm() {
    scoped_environment_placement(Backend::Llvm);
}

fn current_callback_descriptors(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-captured-current.hirsel"),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    for (source, call) in [
        (
            include_str!(
                "../../../../core/front/cases/body/callable-captured-replaced-refused.hirsel"
            ),
            "checked()",
        ),
        (
            include_str!(
                "../../../../core/front/cases/body/callable-local-nested-mode-refused.hirsel"
            ),
            "f()",
        ),
    ] {
        let source = format!("{source}\npub fn main()->Result[(),Exit] {{{call};Ok(())}}\n");
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert_eq!(
            product
                .diagnostics
                .iter()
                .map(|d| d.rule.as_str())
                .collect::<Vec<_>>(),
            ["OWN-9"]
        );
        assert!(product.incomplete.is_empty());
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        assert!(
            matches!(product.build(&entry,&native_options(backend,dir.path())),Err(NativeStop::Check(message)) if message.contains("OWN-9"))
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn current_callback_descriptors_cranelift() {
    current_callback_descriptors(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn current_callback_descriptors_llvm() {
    current_callback_descriptors(Backend::Llvm);
}

fn marked_scoped_parameters(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-region-mut.hirsel"),
    );
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/callable-scoped-parameters.hirsel"),
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (source, rule, call) in [
        (
            include_str!("../../../../core/front/cases/body/callable-region-store-refused.hirsel"),
            "OWN-11",
            "swap(mut alias,r)",
        ),
        (
            include_str!(
                "../../../../core/front/cases/body/callable-region-local-store-refused.hirsel"
            ),
            "MEM-7",
            "replace(mut alias)",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = format!(
            "{source}\npub fn main()->Result[(),Exit] {{region r {{let mut alias=r;{call};Ok(())}}}}\n"
        );
        let mut request = source_request(&source, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert_eq!(
            product
                .diagnostics
                .iter()
                .map(|d| d.rule.as_str())
                .collect::<Vec<_>>(),
            [rule]
        );
        assert!(product.incomplete.is_empty());
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        assert!(
            matches!(product.build(&entry,&native_options(backend,dir.path())),Err(NativeStop::Check(message)) if message.contains(rule))
        );
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn marked_scoped_parameters_cranelift() {
    marked_scoped_parameters(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn marked_scoped_parameters_llvm() {
    marked_scoped_parameters(Backend::Llvm);
}
