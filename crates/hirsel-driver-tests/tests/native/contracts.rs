use super::case_runs::{ordered_case, run_lines_native};
use crate::support::{native_defaults, native_options, source_request, workspace};
use hirsel_core_driver::{Backend, CheckRequest, Driver, Meter, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::{ModuleSource, PackageManifest};
use hirsel_driver_fixtures::{assert_not_started, run_clean};
use hirsel_pkg::grant::kind as grant_kind;
use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "explicit native integration target"]
fn crc32c_contract_on_both_native_engines() {
    let source = include_str!("../../../../core/std/tests/crc32.hirsel");
    let start = source.find("fn castagnoli_vectors()").unwrap();
    for engine in [Backend::Cranelift, Backend::Llvm] {
        run_lines_native(engine, &source[start..]);
    }
}

#[test]
fn websocket_world_reply() {
    let dir = tempfile::tempdir().unwrap();
    let libraries = workspace().join("core");
    let entry = DefPath::from_full("std@1/tests/websocket_upgrade/websocket_world_reply").unwrap();
    let mut request = CheckRequest::libraries(&libraries, &dir.path().join("store")).unwrap();
    let std = request
        .inputs
        .packages
        .iter_mut()
        .find(|p| p.package == package("std"))
        .unwrap();
    std.sources.push(ModuleSource {
        file: libraries.join("std/tests/websocket_upgrade.hirsel"),
        modules: vec!["tests".into(), "websocket_upgrade".into()],
        signatures: false,
        foreign: None,
        captured: None,
    });
    request.entry = Some(entry.clone());
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let mut options = native_defaults(dir.path());
    options.root_limit = 16 << 20;
    options.grant_mask = ["Net", "Clock", "Tasks"]
        .into_iter()
        .fold(0, |mask, kind| mask | 1 << grant_kind(kind).unwrap());
    options.net_rules = [
        "Connect 127.0.0.1/32 1-65535",
        "Listen 127.0.0.1/32 0-65535",
    ]
    .map(|rule| hirsel_core_net::GrantRule::parse(rule).unwrap())
    .to_vec();
    let built = product.build(&entry, &options).unwrap();
    run_clean(&built.executable, 0);
}

/// core.md "Floats": the unary float operations and IEEE comparison predicates.
fn float_contract(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/float-unary.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn float_unary_cranelift() {
    float_contract(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn float_unary_llvm() {
    float_contract(Backend::Llvm);
}
/// FORM #97: a NaN reaches `to_bits` and `total_order` as the canonical NaN after each
/// path that only moves bits (memory, growth, parameters, results, indirect calls,
/// tasks, channels, clone_in, compact fields). The case's `main` checks every run
/// line; its exit status names the first path that differs.
fn float_nan_paths(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/float-nan-paths.hirsel");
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
fn float_nan_paths_cranelift() {
    float_nan_paths(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn float_nan_paths_llvm() {
    float_nan_paths(Backend::Llvm);
}
/// MEM-4: build_in and dest.put, a put that overflows and a foreign child, on each engine.
fn dest_put(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/dest-put.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn dest_put_cranelift() {
    dest_put(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn dest_put_llvm() {
    dest_put(Backend::Llvm);
}
/// PACK-12: every way out of a byte bound, a step bound and an isolate around one
/// call leaves each entered scope once, with the rows fused, on each engine.
fn contained_call(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/contained-call.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn contained_call_cranelift() {
    contained_call(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn contained_call_llvm() {
    contained_call(Backend::Llvm);
}
/// MEM-17, T1.5: own clone and its refusal's drop and refund, on each engine.
fn clone_own(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/clone-own.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_own_cranelift() {
    clone_own(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_own_llvm() {
    clone_own(Backend::Llvm);
}
/// MEM-17: clone lowers scalar results inside inline-array literals.
fn clone_scalar(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/clone-scalar.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_scalar_cranelift() {
    clone_scalar(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_scalar_llvm() {
    clone_scalar(Backend::Llvm);
}
/// MEM-17: clone shares counted edges, on each engine.
fn clone_counted(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/clone-counted.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_counted_cranelift() {
    clone_counted(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_counted_llvm() {
    clone_counted(Backend::Llvm);
}
/// MEM-17: clone_in copies region values into another region, on each engine.
fn clone_in(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/clone-in.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_in_cranelift() {
    clone_in(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_in_llvm() {
    clone_in(Backend::Llvm);
}
/// MEM-10: an optional link field is put and read, on each engine.
fn compact_option_link(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/compact-option-link.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn compact_option_link_cranelift() {
    compact_option_link(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn compact_option_link_llvm() {
    compact_option_link(Backend::Llvm);
}
/// MEM-4, MEM-12: a FixedSpan field is emitted from a List view, packed, on each engine.
fn stream_fixed_span(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/stream-fixed-span.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_fixed_span_cranelift() {
    stream_fixed_span(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_fixed_span_llvm() {
    stream_fixed_span(Backend::Llvm);
}
/// MEM-4: views of completed elements of an open writer, on each engine.
fn stream_completed(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/stream-completed.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_completed_cranelift() {
    stream_completed(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_completed_llvm() {
    stream_completed(Backend::Llvm);
}
/// LANG-6, MEM-4: an emitted Text operand's temporary is dropped only where it was made.
fn stream_text_temp(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/stream-text-temp.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_text_temp_cranelift() {
    stream_text_temp(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_text_temp_llvm() {
    stream_text_temp(Backend::Llvm);
}
/// MEM-24: finish_trim refunds round8(n) - round8(used) to the limit, on each engine.
fn stream_finish_trim(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/stream-finish-trim.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_finish_trim_cranelift() {
    stream_finish_trim(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stream_finish_trim_llvm() {
    stream_finish_trim(Backend::Llvm);
}

fn span_rigid(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/span-rigid.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn span_rigid_cranelift() {
    span_rigid(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn span_rigid_llvm() {
    span_rigid(Backend::Llvm);
}

fn generic_row_through_seq(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/generic-row-through-seq.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_row_through_seq_cranelift() {
    generic_row_through_seq(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_row_through_seq_llvm() {
    generic_row_through_seq(Backend::Llvm);
}

fn uninitialized_take_names(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/uninit-take-name.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn uninitialized_take_names_cranelift() {
    uninitialized_take_names(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn uninitialized_take_names_llvm() {
    uninitialized_take_names(Backend::Llvm);
}
// SEM-5 / FORM #65: insertion and lookup derive compact key helpers from its
// value row's typed locator. Equal values in separate blobs hit; prefixes miss.
fn stable_key_map(backend: Backend) {
    ordered_case(
        backend,
        include_str!("../../../../core/front/cases/body/key-stable-map.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn stable_key_map_cranelift() {
    stable_key_map(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn stable_key_map_llvm() {
    stable_key_map(Backend::Llvm);
}

fn closed_collection_comparison(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/compare-collections.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn closed_collection_comparison_cranelift() {
    closed_collection_comparison(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn closed_collection_comparison_llvm() {
    closed_collection_comparison(Backend::Llvm);
}

fn loop_capture_entry(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/loop-capture-entry.hirsel");
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_capture_entry_cranelift() {
    loop_capture_entry(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_capture_entry_llvm() {
    loop_capture_entry(Backend::Llvm);
}

fn word_load_bit_counts(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let source = include_str!("../../../../core/front/cases/body/word-bit-counts.hirsel");
    for (check, exit) in [
        ("positive()", 0),
        ("word(8)==0u64", 101),
        ("word(18446744073709551615)==0u64", 101),
        ("word(18446744073709551608)==0u64", 101),
        ("short()==0u64", 101),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let main = format!(
            "{source}\npub fn main()->Result[(),Exit] {{ if {check} {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
        );
        let mut request = source_request(&main, dir.path());
        request.inputs.packages[1] =
            PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/main").unwrap();
        let built = product
            .build(&entry, &native_options(backend, dir.path()))
            .unwrap();
        let output = Command::new(&built.executable).output().unwrap();
        assert_eq!(output.status.code(), Some(exit), "{check}: {output:?}");
        assert!(output.stdout.is_empty(), "{check}: {output:?}");
        if exit == 101 {
            assert!(output.stderr.starts_with(b"Bounds"), "{check}: {output:?}");
        } else {
            assert!(output.stderr.is_empty(), "{check}: {output:?}");
        }
    }
}
#[test]
#[ignore = "explicit native integration target"]
fn word_load_bit_counts_cranelift() {
    word_load_bit_counts(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn word_load_bit_counts_llvm() {
    word_load_bit_counts(Backend::Llvm);
}

fn holder_payload_read(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/holder-payload-read.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn holder_payload_read_cranelift() {
    holder_payload_read(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn holder_payload_read_llvm() {
    holder_payload_read(Backend::Llvm);
}

fn loop_anchor_lifetimes(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/loop-anchor-accepted.hirsel");
    let declared = include_str!("../../../../core/front/cases/body/loop-declared-anchors.hirsel")
        .replace("positive()", "declared_positive()");
    let source = format!(
        "{source}\n{declared}\npub fn main()->Result[(),Exit] {{ if positive() && declared_positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_anchor_lifetimes_cranelift() {
    loop_anchor_lifetimes(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn loop_anchor_lifetimes_llvm() {
    loop_anchor_lifetimes(Backend::Llvm);
}

fn mut_scoped_anchors(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/mut-scoped-anchors.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn mut_scoped_anchors_cranelift() {
    mut_scoped_anchors(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn mut_scoped_anchors_llvm() {
    mut_scoped_anchors(Backend::Llvm);
}

fn temporary_owner_views(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/cases/body/index-temporary-owner.hirsel");
    let source = format!(
        "{source}\npub fn main()->Result[(),Exit] {{ if positive() {{ Ok(()) }} else {{ Error(Exit(status:1)) }} }}"
    );
    let mut request = source_request(&source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let built = product
        .build(&entry, &native_options(backend, dir.path()))
        .unwrap();
    run_clean(&built.executable, 0);
}
#[test]
#[ignore = "explicit native integration target"]
fn temporary_owner_views_cranelift() {
    temporary_owner_views(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn temporary_owner_views_llvm() {
    temporary_owner_views(Backend::Llvm);
}
/// MEM-12: seq.index_in's region block and seq.get's checked offset load, and the
/// refusal that charges nothing, on each engine.
fn seq_index(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/seq-index.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn seq_index_cranelift() {
    seq_index(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn seq_index_llvm() {
    seq_index(Backend::Llvm);
}
/// FAIL-4: construction temporaries on a failing field and on a refused admission, on
/// each engine (values here; the drop order is the evaluator's trace).
fn constructor_temporaries(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/constructor-temporaries.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn constructor_temporaries_cranelift() {
    constructor_temporaries(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn constructor_temporaries_llvm() {
    constructor_temporaries(Backend::Llvm);
}

/// LANG-10: a read of a `Never` binder ends its block with `unreachable` (FORM #31a) and
/// a Never field takes no bytes, on each engine.
fn never_values(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/never-values.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn never_values_cranelift() {
    never_values(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn never_values_llvm() {
    never_values(Backend::Llvm);
}

fn packed_writer_reservation(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/packed-writer-reservation.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_writer_reservation_cranelift() {
    packed_writer_reservation(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_writer_reservation_llvm() {
    packed_writer_reservation(Backend::Llvm);
}

fn packed_scan_offsets(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/packed-scan-offsets.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_scan_offsets_cranelift() {
    packed_scan_offsets(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn packed_scan_offsets_llvm() {
    packed_scan_offsets(Backend::Llvm);
}

fn for_carrier_bounds(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/for-carrier-bounds.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn for_carrier_bounds_cranelift() {
    for_carrier_bounds(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn for_carrier_bounds_llvm() {
    for_carrier_bounds(Backend::Llvm);
}

fn guarded_byte_prefix(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/guarded-byte-prefix.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn guarded_byte_prefix_cranelift() {
    guarded_byte_prefix(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn guarded_byte_prefix_llvm() {
    guarded_byte_prefix(Backend::Llvm);
}

fn generic_stable_kernels(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/generic-stable-kernels.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_kernels_cranelift() {
    generic_stable_kernels(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_kernels_llvm() {
    generic_stable_kernels(Backend::Llvm);
}

fn generic_stable_keys(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/generic-stable-keys.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_keys_cranelift() {
    generic_stable_keys(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn generic_stable_keys_llvm() {
    generic_stable_keys(Backend::Llvm);
}

fn clone_stable(backend: Backend) {
    run_lines_native(
        backend,
        include_str!("../../../../core/front/cases/body/clone-stable.hirsel"),
    );
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_stable_cranelift() {
    clone_stable(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn clone_stable_llvm() {
    clone_stable(Backend::Llvm);
}

fn wire_net_source(backend: Backend) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let mut request = source_request(
        r#"
fn one_rule(take r: Rule) -> List[Rule] {
    let mut rules: List[Rule] = list.new()
    list.push(mut rules, take r)
    take rules
}
pub fn main(n: Net) -> Result[(), Exit] waits {
    match host.connect(n, Addr(ip: V4(8, 8, 8, 8), port: 80), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 1)) }
    let (listener0, local) = match host.listen(n, Addr(ip: V4(127, 0, 0, 1), port: 0), 16) {
        Ok(take opened) => take opened,
        Error(Denied) => return Error(Exit(status: 3)),
        Error(_) => return Error(Exit(status: 2))
    }
    let mut listener = listener0
    let client = result.unwrap(host.connect(n, local, Never))
    let (server, peer) = result.unwrap(host.accept(mut listener, Never))
    if local.port == 0 || peer.port == 0 { return Error(Exit(status: 6)) }
    match peer.ip { V4(127, 0, 0, 1) => {}, _ => return Error(Exit(status: 7)) }
    match host.listen(n, Addr(ip: V4(0, 0, 0, 0), port: 0), 16) { Error(Denied) => {}, _ => return Error(Exit(status: 4)) }
    let child = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(127, 0, 0, 1), bits: 32, ports: (80u16, 80u16), reach: Any))))
    match host.connect(child, Addr(ip: V4(127, 0, 0, 1), port: 81), Never) { Error(Denied) => {}, _ => return Error(Exit(status: 5)) }
    // NET-18: 126.0.0.0/7 holds public addresses, so the public child keeps it,
    // and a loopback connect it covers is refused and counted once.
    let public = result.unwrap(net.narrow(n, one_rule(Rule(dir: Connect, prefix: V4(0, 0, 0, 0), bits: 0, ports: (1u16, 65535u16), reach: Public))))
    match host.connect(public, local, Never) { Error(Denied) => {}, _ => return Error(Exit(status: 8)) }
    if net.denials(n).not_public != 1 { return Error(Exit(status: 9)) }
    match net.class(V4(127, 0, 0, 1)) { Loopback => {}, _ => return Error(Exit(status: 10)) }
    match net.narrow(n, one_rule(Rule(dir: Listen, prefix: V4(0, 0, 0, 0), bits: 0, ports: (1u16, 65535u16), reach: Public))) { Error(_) => {}, _ => return Error(Exit(status: 11)) }
    Ok(())
}
"#,
        dir.path(),
    );
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{}",
        serde_json::to_string(&product.machine_diagnostics().unwrap()).unwrap()
    );
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    options.grant_mask = 1 << 1;
    let bare = product.build(&entry, &options).unwrap();
    assert_not_started(
        &Command::new(bare.executable).output().unwrap(),
        &format!(
            "not started: Net requires --grant {}\n",
            hirsel_core_net::RULE_SYNTAX
        ),
    );
    options.net_rules = ["Connect 126.0.0.0/7 1-65535", "Listen 127.0.0.0/8 0-65535"]
        .map(|r| hirsel_core_net::GrantRule::parse(r).unwrap())
        .to_vec();
    let granted = product.build(&entry, &options).unwrap();
    assert!(
        granted.linked,
        "the executable key includes explicit Net rules"
    );
    run_clean(&granted.executable, 0);
    options.net_rules =
        vec![hirsel_core_net::GrantRule::parse("Connect 127.0.0.0/8 1-65535").unwrap()];
    let changed = product.build(&entry, &options).unwrap();
    assert!(changed.linked);
    run_clean(&changed.executable, 3);
}
#[test]
fn wire_net_source_cranelift() {
    wire_net_source(Backend::Cranelift);
}
#[test]
fn wire_net_source_llvm() {
    wire_net_source(Backend::Llvm);
}

/// CAP-1 and CAP-7. A wildcard grants only its own names, narrowing preserves
/// the intersection, and a Secret's source cannot also become public input.
#[test]
fn env_authority_bounds_the_snapshot_and_refuses_secret_overlap() {
    use hirsel_core_net::{EnvPatterns, EnvSnapshot, SecretGrant};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
pub fn access(e: Env) -> u8 {
    match env.get(e, "PRIVATE_VALUE") {
        Error(Denied) => {},
        _ => return 11,
    }
    let n = result.unwrap(env.narrow(e, "APP_A,PRIVATE_VALUE"))
    match (env.get(n, "PRIVATE_VALUE"), env.get(n, "APP_B")) {
        (Error(Denied), Error(Denied)) => {},
        _ => return 12,
    }
    match (env.name(n, 0), env.get(n, "APP_A")) {
        (Some(name), Ok(Some(value))) if env.len(n) == 1 && name == "APP_A" && value == "a" => {},
        _ => return 13,
    }
    0
}

pub fn main(e: Env, secret: Secret) -> Result[(), Exit] {
    let status = access(e)
    if status == 0 { Ok(()) } else { Error(Exit(status: status)) }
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
    let access = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/access").unwrap());
    let checked = product.units([access.clone()], 65536).unwrap();
    let modules = checked.modules().unwrap();
    let (module, function) = hirsel_core_materialize::join(&modules, &access).unwrap();
    let env = EnvSnapshot {
        patterns: EnvPatterns::parse("APP_*").unwrap(),
        entries: vec![
            ("APP_A".into(), b"a".to_vec()),
            ("APP_B".into(), b"b".to_vec()),
        ],
    };
    assert_eq!(
        hirsel_core_eval::run_stdio(&module, function, &[0], 1 << 20, &[], Some(env)).outcome,
        hirsel_core_eval::Outcome::Returned(vec![0]),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value",
    );

    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(Backend::Cranelift, dir.path());
    options.grant_mask = 1 << grant_kind("Env").unwrap();
    options
        .secret_grants
        .push(SecretGrant::new("secret", "env:PRIVATE_VALUE", "tls_send(test.example)").unwrap());
    let launch = |patterns| {
        let mut options = options.clone();
        options.env_patterns = EnvPatterns::parse(patterns);
        let built = product.build(&entry, &options).unwrap();
        Command::new(&built.executable)
            .env_clear()
            .env("APP_A", "a")
            .env("APP_B", "b")
            .env("PRIVATE_VALUE", "fixture")
            .output()
            .unwrap()
    };
    let accepted = launch("APP_*");
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "11 means an ungranted value escaped, 12 means narrowing widened or failed to remove a name, 13 means the intersection lost a covered value: {:?}",
        accepted.stderr
    );
    assert_not_started(
        &launch("APP_*,PRIVATE_*"),
        "not started: Env grant covers Secret source variable \"PRIVATE_VALUE\"\n",
    );
}

/// LANG-20: a computed String or FrozenBytes reads as its literal on both native engines.
#[test]
#[ignore = "explicit native integration target"]
fn computed_static_bytes_on_both_native_engines() {
    let case = include_str!("../../../../core/front/cases/body/constant-computed-static.hirsel");
    for engine in [Backend::Cranelift, Backend::Llvm] {
        run_lines_native(engine, case);
    }
}
