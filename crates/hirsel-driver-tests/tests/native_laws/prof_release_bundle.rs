/// Ship just the executable and its bundle, away from the linker's DWARF
/// directory. Attach must name the definition and line without a nearby sidecar.
#[test]
fn profiler_attaches_to_release_with_only_its_debug_bundle() {
    use hirsel_native_link::native_debug::{SymbolSource, resolve_symbols};
    use object::{Object as _, ObjectSection as _};

    if !crate::testing::host_probes::LINUX_LIVE_PROFILING {
        return;
    }
    let law = PackageLaw::new();
    law.app("app", "");
    law.write(
        "app/main.hirsel",
        r#"fn hot(seed: u64) -> u64 {
    let mut n = seed
    for i in 0u64 .. 3000000000u64 {
        n = (n * 5u64 + i % 19u64) % 2147483647u64
    }
    n
}
pub fn main() -> Result[(), Exit] {
    if hot(1u64) == 0u64 { Error(Exit(status: 1)) } else { Ok(()) }
}
"#,
    );
    PackageLaw::pass(law.run(&[
        "build",
        "app",
        "--release",
        "--set",
        "build.root_limit=67108864",
        "--debug-lines",
        "off",
        "-o",
        "program",
    ]));
    let shipped = law.path("shipped");
    std::fs::create_dir(&shipped).unwrap();
    let exe = shipped.join("program");
    let bundle = shipped.join("program.hirsel-debug");
    std::fs::rename(law.path("program"), &exe).unwrap();
    std::fs::rename(law.path("program.hirsel-debug"), &bundle).unwrap();
    let bytes = std::fs::read(&exe).unwrap();
    assert!(!matches!(
        resolve_symbols(&exe, &bytes, None).unwrap(),
        SymbolSource::EmbeddedDwarf | SymbolSource::DetachedDwarf(_)
    ));
    // The same machine code with a different image identity cannot use our bundle.
    let mut wrong = bytes.clone();
    let image = object::File::parse(bytes.as_slice()).unwrap();
    if let Some(note) = image.section_by_name(".note.gnu.build-id") {
        let (offset, size) = note.file_range().unwrap();
        wrong[(offset + size - 1) as usize] ^= 1;
    } else {
        wrong.push(0);
    }
    assert!(!matches!(
        resolve_symbols(&exe, &wrong, Some(&bundle)).unwrap(),
        SymbolSource::DetachedDwarf(_)
    ));

    let mut child = Command::new(&exe).spawn().unwrap();
    let capture = law.tool(&[
        "prof",
        "attach",
        &child.id().to_string(),
        "--duration",
        "0.5",
        "--pmu",
        "cpu-clock",
        "--debug",
        "shipped/program.hirsel-debug",
        "--source-root",
        "app",
        "--out",
        "attach.hprof",
    ]);
    let _ = child.kill();
    child.wait().unwrap();
    PackageLaw::pass(capture);
    let profile = hirsel_prof::Profile::open(&law.path("attach.hprof")).unwrap();
    let db = profile.connection();
    let hot: i64 = db
        .query_row(
            "SELECT count(*) FROM cpu_sample s JOIN callsite c ON c.id=s.callsite_id
         JOIN frame fr ON fr.id=c.frame_id JOIN function f ON f.id=fr.function_id
         WHERE f.def_path='local/app@1/main/hot' AND fr.file LIKE '%main.hirsel' AND fr.line=4",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        hot > 0,
        "no self samples on the arithmetic in hot at line 4"
    );
    let missing = {
        let mut frames = db
            .prepare(
                "SELECT DISTINCT f.instance_label,f.def_path,fr.file,fr.line
            FROM frame fr JOIN function f ON f.id=fr.function_id
            WHERE (f.module_kind='hirsel' OR f.name GLOB 'hirsel.g.*')
            AND (f.def_path IS NULL OR fr.file IS NULL OR fr.line IS NULL OR fr.line=0)",
            )
            .unwrap();
        frames
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert!(
        missing.is_empty(),
        "sampled Hirsel frames without a definition or line: {missing:?}"
    );
}
