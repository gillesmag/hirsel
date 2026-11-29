#[test]
fn profiler_replay_memory_peaks_match_the_runtime_metrics() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    std::fs::write(
        app.join("main.hirsel"),
        r#"
@compact(u32)
type Stamp {
    n: u64
}

fn stamp(r: Region) -> Result[Stamp in r, Capacity] {
    match build_in(r, bytes 8, fn(mut d: Dest[Stamp]) -> Result[Child[Stamp], BuildError] {
        dest.put(mut d, Stamp(n: 11))
    }) {
        Ok(take built) => Ok(finish(take built)),
        Error(Overflow) => fail("fixed document size"),
    }
}

fn reserve(n: u64) -> u64 {
    let b: Bytes = list.with_capacity(n)
    list.capacity(b)
}

pub fn main() -> Result[(), Exit] {
    let first = result.unwrap(bound bytes 160 { reserve(136) })
    let second = result.unwrap(bound bytes 160 { reserve(120) })
    let refused = bound bytes 160 {
        bound bytes 300 { reserve(8) }
    }
    if let Ok(_) = result.unwrap(refused) { return Error(Exit(status: 4)) }
    if first != 136 || second != 120 { return Error(Exit(status: 2)) }
    let field = region r { result.unwrap(stamp(r)).n }
    if field != 11 { return Error(Exit(status: 3)) }
    Ok(())
}
"#,
    )
    .unwrap();

    let recording = root.join(std::env::var_os("HIRSEL_CORE_RT_RECORD_ARCHIVE").unwrap());
    let observed = root.join(std::env::var_os("HIRSEL_CORE_RT_OBSERVED_RECORD_ARCHIVE").unwrap());
    let profiling = root.join(std::env::var_os("HIRSEL_CORE_RT_PROF_RECORD_ARCHIVE").unwrap());
    let tape = dir.path().join("run.tape");
    let charges = dir.path().join("charges.json");
    let profile = dir.path().join("memory.hprof");
    let args = |command: &[&str], runtime: &Path, options: &[&str]| {
        command
            .iter()
            .copied()
            .chain([
                app.to_str().unwrap(),
                "--backend",
                "cranelift",
                "--source-core",
                "--libraries",
                root.join("core").to_str().unwrap(),
                "--runtime",
                runtime.to_str().unwrap(),
                "--store",
                dir.path().join("store").to_str().unwrap(),
            ])
            .chain(options.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (code, _, err) = hirsel_native_fixtures::process::tape_request_output(
        hirsel_native_fixtures::process::tape_request_command(
            &args(&["run"], &recording, &["--record", tape.to_str().unwrap()]),
            dir.path(),
        ),
    );
    assert_eq!(code, Some(0), "record: {err}");
    let before = std::fs::read(&tape).unwrap();
    let (code, _, err) = hirsel_native_fixtures::process::tape_request_output(
        hirsel_native_fixtures::process::tape_request_command(
            &args(
                &["tape", "replay"],
                &observed,
                &[
                    "--tape",
                    tape.to_str().unwrap(),
                    "--logical-charge-report",
                    charges.to_str().unwrap(),
                ],
            ),
            dir.path(),
        ),
    );
    assert_eq!(code, Some(0), "runtime metrics replay: {err}");
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(charges).unwrap()).unwrap();
    let out = hirsel_native_fixtures::process::tape_request_command(
        &args(
            &["prof", "replay"],
            &profiling,
            &[
                "--tape",
                tape.to_str().unwrap(),
                "--mem=exact",
                "--set",
                "host.prof.mem_entries=4096",
                "--set",
                "host.prof.near_misses=12",
                "--set",
                "host.prof.threshold=75",
                "--out",
                profile.to_str().unwrap(),
            ],
        ),
        dir.path(),
    )
    .env("HIRSEL_PROFILE_CHUNK_BYTES", "4194304")
    .output()
    .unwrap();
    assert!(
        out.status.success(),
        "replay: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read(tape).unwrap(), before);

    let quality = hirsel_prof::query(&profile, hirsel_prof::Query::PeakMem, 20).unwrap();
    assert_eq!(quality.quality["capture_mode"], "replay");
    assert_eq!(quality.quality["mem_records_lost"], 0);
    assert_eq!(quality.quality["mem_unwind_failed"], 0);
    assert_eq!(quality.quality["mem_callsites_exact"], true);
    let profile = hirsel_prof::Profile::open(&profile).unwrap();
    let db = profile.connection();
    for (key, expected) in [
        ("host.prof.mem_entries", 4096),
        ("host.prof.near_misses", 12),
        ("host.prof.threshold", 75),
    ] {
        let actual: i64 = db
            .query_row("SELECT value FROM run_meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(actual, expected, "{key}");
    }
    let peaks = db
        .prepare(
            "SELECT metric,total_bytes,sum(live_bytes) FROM peak_snapshot
         JOIN peak_callsite ON snapshot_id=id WHERE scope_id IS NULL
         GROUP BY id ORDER BY metric",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    // Context's frozen prefix and map keys, then site owner, custody flag,
    // run and stack floor. Cancellation flags share one padded word.
    let prefix = 64 + 2 * 32 + 4 * 8 + 8;
    let limits_and_causes = 4 * 8 + 2 * 16 + 2 * 8;
    let isolates_and_steps = 24 + 32 + 16 + 8;
    // Region cache and destructor, heap, frame-list head and constructor,
    // boxed charge journal and the pending (payer, amount).
    let allocation = 16 + 8 + 2 * 8 + 16 + 16;
    // Spare cause, foreign run, erased contained instances, root limit/refusal,
    // glue Vec, heap constructor and pending decode (reclaimer, scratch, blocks Vec).
    let context_tail = 2 * 8 + 24 + 2 * 8 + 24 + 8 + 40;
    let context_fields =
        prefix + limits_and_causes + isolates_and_steps + allocation + context_tail;
    let cache_aligned = |bytes: i64| (bytes + 63) / 64 * 64;
    // RunningTask holds the task ID and recording group before the aligned Context.
    let task_header = 64 + cache_aligned(context_fields) + 16 + 16 + 24 + 40 + 5 * 8 + 8;
    // Stack, sp and body, input and result pointers, storage Layout, TaskLayout.
    let task_entry = 24 + 16 + 2 * 8 + 16 + 64;
    // Release FrameRecord is one word. The tail ends with the code pins Vec
    // and boxed recipe pins. The sanitizer state is zero-sized here.
    let task_tail = 8 + 16 + 8 + 8 + 24 + 24 + 16 + 8 + 24 + 16;
    let task = cache_aligned(task_header + task_entry + task_tail);
    // PACK-9.7's cause cell adds an owner word and two inline owner pointers.
    // Both observed builds retain a funding observer (data pointer and vtable)
    // in each cause cell and Region descriptor.
    let observer = 2 * 8;
    let cause_cell = 32 + 3 * 8 + 2 * 8 + 8 + observer;
    let region = 272 + observer;
    let retained = 16 + cause_cell + 16 + 24 + task + region + 4096;
    // The Stamp takes one 24-byte native slot in the first chunk.
    let runtime_peaks = [
        ("charged_bytes", 448),
        ("retained_bytes", retained),
        ("slack_bytes", 4096 - 24),
    ]
    .map(|(metric, expected)| {
        let measured = report[format!("peak_{metric}")].as_i64().unwrap();
        assert_eq!(measured, expected, "runtime peak {metric}");
        (metric.to_owned(), measured, measured)
    });
    assert_eq!(peaks, runtime_peaks);
    let budgets = db
        .prepare(
            "SELECT limit_val,peak_val,refused,exit_ts IS NULL FROM budget_scope_summary
         WHERE scope_kind='bytes' ORDER BY refused, peak_val DESC",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, bool>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    // At the configured 75% threshold, both 136/160 and 120/160 qualify.
    assert_eq!(
        budgets,
        [
            (160, 136, false, false),
            (160, 120, false, false),
            (300, 0, true, true),
        ]
    );
    let task_bytes: i64 = db.query_row(
        "SELECT sum(observed_count-freed_count) FROM mem_alloc_agg WHERE allocation_kind='task_storage'",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!(task_bytes, 0, "the root Task and both stores close");
}
