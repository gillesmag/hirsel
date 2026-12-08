fn record_inputs(backend: Backend) {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let mut options = native_options(backend, dir.path());
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    let source = "pub fn main() -> Result[(), Exit] { Error(Exit(status: value())) }\nfn value() -> u8 { 7 }\n";
    let product = driver
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let cold = product.build(&entry, &options).unwrap();
    assert_eq!(cold.compiled, 2);
    assert!(cold.linked);
    run_clean(&cold.executable, 7);
    let warm = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(source_request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(warm.rechecked.is_empty());
    let built = warm.build(&entry, &options).unwrap();
    assert_eq!(built.compiled, 0);
    assert!(!built.linked);
    std::fs::remove_file(&built.executable).unwrap();
    let restored = warm.build(&entry, &options).unwrap();
    assert_eq!(restored.compiled, 0);
    assert!(!restored.linked);
    run_clean(&restored.executable, 7);
    std::fs::write(&restored.executable, b"replaced user-visible executable").unwrap();
    let restored = warm.build(&entry, &options).unwrap();
    assert_eq!(restored.compiled, 0);
    assert!(!restored.linked);
    run_clean(&restored.executable, 7);
    let body = source.replace("{ 7 }", "{ 8 }");
    let product = driver
        .check(source_request(&body, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert_eq!(product.rechecked.len(), 1);
    let edited = product.build(&entry, &options).unwrap();
    assert_eq!(edited.compiled, 1);
    assert!(edited.linked);
    run_clean(&edited.executable, 8);
    let signature = body
        .replace("value()", "value(8u8)")
        .replace("fn value(8u8)", "fn value(n: u8)")
        .replace("{ 8 }", "{ n }");
    let product = driver
        .check(
            source_request(&signature, dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert_eq!(product.rechecked.len(), 2);
    let edited = product.build(&entry, &options).unwrap();
    assert_eq!(edited.compiled, 2);
    assert!(edited.linked);
    run_clean(&edited.executable, 8);

    fn quote(path: &Path) -> String {
        format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
    }
    let original = options.link.clone();
    let editor =
        hirsel_native_link::link_closure::editor_name(crate::host::HOST_TARGET.object_format());
    let select = format!("-print-prog-name={editor}");
    let selected = command(Command::new(original.driver()).arg(&select)).unwrap();
    let selected = String::from_utf8(selected).unwrap();
    let original_ld = if selected.trim().contains('/') {
        PathBuf::from(selected.trim())
    } else {
        let paths = std::env::var_os("PATH").unwrap();
        std::env::split_paths(&paths)
            .map(|p| p.join(selected.trim()))
            .find(|p| p.is_file())
            .unwrap()
    };
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let ld = bin.join(editor);
    let ld_script = format!("#!/bin/sh\nexec {} \"$@\"\n", quote(&original_ld));
    crate::executable::write(&ld, ld_script.as_bytes(), 0o755).unwrap();
    let cc = dir.path().join("cc");
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = {select} ]; then printf '%s\\n' {}; exit; fi\nexec {} -B{} \"$@\"\n",
        quote(&ld),
        quote(original.driver()),
        quote(&bin)
    );
    crate::executable::write(&cc, script.as_bytes(), 0o755).unwrap();
    let version = command(Command::new(&cc).arg("--version")).unwrap();
    assert_eq!(
        version,
        command(Command::new(original.driver()).arg("--version")).unwrap()
    );
    options.link = crate::native::Link::Driver(cc.clone());
    let changed = product.build(&entry, &options).unwrap();
    assert_eq!(changed.compiled, 0);
    assert!(changed.linked, "different C driver, same version");
    assert!(!product.build(&entry, &options).unwrap().linked);
    let new_cc = dir.path().join("replacement-cc");
    crate::executable::write(
        &new_cc,
        format!("{script}# replacement\n").as_bytes(),
        0o755,
    )
    .unwrap();
    std::fs::rename(new_cc, &cc).unwrap();
    assert_eq!(
        version,
        command(Command::new(&cc).arg("--version")).unwrap()
    );
    let changed = product.build(&entry, &options).unwrap();
    assert_eq!(changed.compiled, 0);
    assert!(changed.linked, "replaced C driver, same version");
    let same_cc = dir.path().join("same-cc");
    crate::executable::write(&same_cc, &std::fs::read(&cc).unwrap(), 0o755).unwrap();
    std::fs::rename(same_cc, &cc).unwrap();
    let unchanged = product.build(&entry, &options).unwrap();
    assert_eq!(unchanged.compiled, 0);
    assert!(!unchanged.linked, "identical C driver bytes must reuse");
    let new_ld = bin.join("replacement-ld");
    crate::executable::write(
        &new_ld,
        format!("{ld_script}# replacement\n").as_bytes(),
        0o755,
    )
    .unwrap();
    std::fs::rename(new_ld, &ld).unwrap();
    let changed = product.build(&entry, &options).unwrap();
    assert_eq!(changed.compiled, 0);
    assert!(changed.linked, "replaced link editor");
    run_clean(&changed.executable, 8);
    std::fs::remove_file(ld).unwrap();
    let refused = match product.build(&entry, &options) {
        Ok(b) => panic!(
            "unexpected success after linker removal: linked={}",
            b.linked
        ),
        Err(e) => e.to_string(),
    };
    assert!(
        refused.contains("tool selection") || refused.contains("missing link editor"),
        "{refused}"
    );
    options.link = original.clone();
    let runtime = dir.path().join("runtime.a");
    std::fs::write(&runtime, std::fs::read(&options.runtime).unwrap()).unwrap();
    options.runtime = runtime.clone();
    let c = dir.path().join("extra.c");
    let object = dir.path().join("extra.o");
    std::fs::write(&c, "void hirsel_driver_cache_probe(void) {}\n").unwrap();
    command(
        Command::new(original.driver())
            .arg("-c")
            .arg(c)
            .arg("-o")
            .arg(&object),
    )
    .unwrap();
    command(Command::new("ar").arg("rcs").arg(runtime).arg(object)).unwrap();
    let changed = product.build(&entry, &options).unwrap();
    assert_eq!(changed.compiled, 2);
    assert!(changed.linked, "changed runtime bytes");
    run_clean(&changed.executable, 8);
}
#[test]
#[ignore = "explicit native integration target"]
fn executable_tool_runtime_records_cranelift() {
    record_inputs(Backend::Cranelift);
}
#[test]
#[ignore = "explicit native integration target"]
fn executable_tool_runtime_records_llvm() {
    record_inputs(Backend::Llvm);
}

#[test]
#[ignore = "explicit native integration target"]
fn dev_cranelift_uses_single_pass_for_core_and_batched_matches_serial() {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let dev = standalone_options(Backend::Cranelift, dir.path());
    let core_fn = Identity::plain(DefPath::from_full("core@1/core/noop").unwrap());
    let std_fn = Identity::plain(DefPath::from_full("std@1/string/len").unwrap());
    assert!(!options::optimized(&dev, &core_fn));
    assert!(!options::optimized(&dev, &std_fn));
    let mut opt = dev.clone();
    opt.codegen = hirsel_core_ids::CodegenProfile::Speed;
    assert!(options::optimized(&opt, &core_fn));
    assert!(options::optimized(&opt, &std_fn));

    // Build a multi-function program reaching core bodies and shared cleanup
    // glues under both pooled worker batching and single-job serial batching:
    // dev Cranelift must use single-pass and produce identical executable bytes.
    let mut source = String::new();
    for i in 0..16u8 {
        source.push_str(&format!(
            "fn helper_{i}(n: u8) -> u8 {{\n    let mut xs: List[u8] = list.with_capacity(4)\n    let _ = list.push_within(mut xs, n)\n    xs[0]\n}}\n"
        ));
    }
    source.push_str("pub fn main() -> Result[(), Exit] {\n    let mut sum = 0u8\n");
    for i in 0..16u8 {
        source.push_str(&format!("    sum = sum + helper_{i}(1u8)\n"));
    }
    source.push_str("    Error(Exit(status: sum))\n}\n");

    let product = record_check(&source, &core_sources(), dir.path(), "store");

    let before = crate::cranelift_allocator_counts()[0];
    let parallel_opts = configured(
        standalone_options(Backend::Cranelift, dir.path()),
        |configured_options| {
            configured_options.cas = dir.path().join("cas-parallel");
            configured_options.output = dir.path().join("bin-parallel");
        },
    );
    let parallel = product.build(&entry, &parallel_opts).unwrap();
    let after = crate::cranelift_allocator_counts()[0];
    assert!(
        after > before,
        "dev Cranelift must emit functions through single-pass allocator"
    );
    assert!(parallel.compiled >= 17);
    run_clean(&parallel.executable, 16);

    let serial_opts = configured(
        standalone_options(Backend::Cranelift, dir.path()),
        |configured_options| {
            configured_options.cas = dir.path().join("cas-serial");
            configured_options.output = dir.path().join("bin-serial");
        },
    );
    let serial = hirsel_guard::with_one_job(|| product.build(&entry, &serial_opts).unwrap());
    assert_eq!(serial.compiled, parallel.compiled);
    assert_eq!(
        std::fs::read(&parallel.executable).unwrap(),
        std::fs::read(&serial.executable).unwrap(),
        "batched worker emission must match single-job emission bit-for-bit"
    );
}
