use crate::record_only::{
    assert_record_archive_defines_record_only_symbols, delivered_record_only_symbols,
};
use crate::runtime::env_record_runtime;
use crate::support::{native_options, source_request, workspace};
use hirsel_core_driver::prelude::*;
use hirsel_core_driver::{Driver, Meter, native::Backend, native::ReplayPlan, package};
use hirsel_core_ids::DefPath;
use hirsel_core_resolve::PackageManifest;
use hirsel_driver_fixtures::tape_run;

#[test]
fn cores_recording_replays_with_zero_dedicated_shards() {
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_tape_format::{
        BareGrant, Decoder, END, Frame, GrantBody, Index, launch::read_launch, op,
    };
    use std::os::unix::fs::FileExt;

    let dir = tempfile::tempdir().unwrap();
    let source = include_str!("../../../../core/front/fixtures/recording/cores.hirsel");
    let root = workspace();
    let mut request = source_request(source, dir.path());
    request.inputs.packages[1] =
        PackageManifest::directory(&root.join("core/core"), package("core"), true).unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request, &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let record_runtime = env_record_runtime();
    assert_record_archive_defines_record_only_symbols(&record_runtime);

    for backend in [Backend::Cranelift, Backend::Llvm] {
        let mut options = native_options(backend, dir.path());
        options.standalone = true;
        options.workers = Some(2);
        options.grant_mask = GrantKind::Tasks.bit() | GrantKind::Cores.bit();
        options.cores = Some(1);
        options.output = dir.path().join(format!("{backend:?}-plain"));
        let plain = product.build(&entry, &options).unwrap();
        let symbols = delivered_record_only_symbols(&plain.executable);
        assert!(symbols.is_empty(), "{backend:?}: {symbols:?}");
        let tape = dir.path().join(format!("{backend:?}.tape"));
        let (status, _, stderr) = tape_run(&plain.executable, &[], Some(&tape));
        assert_eq!(status, Some(0), "{backend:?} plain: {stderr}");
        assert!(
            !tape.exists(),
            "{backend:?}: standalone binary recorded a tape"
        );

        options.runtime = record_runtime.clone();
        options.recording = true;
        options.output = dir.path().join(format!("{backend:?}-record"));
        let recording = product.build(&entry, &options).unwrap();
        let (status, _, stderr) = tape_run(&recording.executable, &[], Some(&tape));
        assert_eq!(status, Some(0), "{backend:?} record: {stderr}");
        let file = std::fs::File::open(&tape).unwrap();
        let read = |at, buf: &mut [u8]| file.read_at(buf, at);
        let (mut index, header) = Index::open(read).unwrap();
        assert_eq!(header.arg[0], 0, "no argv");
        assert_eq!(header.arg[1], 64, "only CORES is set");
        assert_eq!(header.arg[header.arg.len() - 33], 1, "count before build");
        assert_eq!(
            read_launch(&header.arg, header.revision).unwrap().0.cores(),
            1
        );
        let mut stream = index.take(0).unwrap();
        let mut decoder = Decoder::default();
        let mut spawns = 0;
        let mut grants = Vec::new();
        while let Some((flags, payload)) = stream.next(read).unwrap() {
            for frame in decoder.block(payload, flags & END != 0).unwrap() {
                match frame {
                    Frame::Op {
                        op: op::UNIT_SPAWN, ..
                    } => spawns += 1,
                    Frame::Grant { body, .. } => grants.push(body),
                    _ => {}
                }
            }
        }
        assert_eq!(spawns, 5, "{backend:?}: one per admitted spawn");
        assert_eq!(grants, [GrantBody::Bare(BareGrant::Tasks)]);

        options.grant_mask = 0;
        options.cores = None;
        options.workers = Some(1);
        options.output = dir.path().join(format!("{backend:?}-replay"));
        options.replay = Some(ReplayPlan {
            path: tape.to_str().unwrap().into(),
            diagnose: false,
        });
        let replay = product.build(&entry, &options).unwrap();
        let (status, _, stderr) = tape_run(&replay.executable, &[], None);
        assert_eq!(status, Some(0), "{backend:?} replay: {stderr}");
    }
}
