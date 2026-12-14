use crate::{ProfileWriter, RunMeta};

use super::*;

#[test]
fn annotate_matches_path_components_and_reports_ambiguous_suffixes() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    db.execute_batch(
        "INSERT INTO function VALUES (1,'app/math/f','f','f','hirsel');
         INSERT INTO line_cpu_summary VALUES
             ('/project/core/matmul.hirsel',95,1,'cycles',17,1),
             ('/project/core/othermatmul.hirsel',95,1,'cycles',23,1);",
    )
    .unwrap();
    for target in ["matmul.hirsel:95", "core/matmul.hirsel:95"] {
        let report = annotate(&db, target, 10).unwrap();
        assert_eq!(report["returned_rows"], 1);
        assert_eq!(report["rows"][0]["file"], "/project/core/matmul.hirsel");
        assert_eq!(report["rows"][0]["line"], 95);
        assert_eq!(report["rows"][0]["cpu"][0]["self_total"], 17);
    }
    db.execute(
        "INSERT INTO codegen_remark VALUES
             (1,'/project/tests/matmul.hirsel',3,1,'step_sync','emitted','source_remark',1,'{}')",
        [],
    )
    .unwrap();
    assert_eq!(
        annotate(&db, "matmul.hirsel:95", 10)
            .unwrap_err()
            .to_string(),
        "ambiguous source path \"matmul.hirsel\": /project/core/matmul.hirsel, /project/tests/matmul.hirsel"
    );
    db.execute(
        "INSERT INTO line_cpu_summary VALUES ('matmul.hirsel',95,1,'cycles',8,1)",
        [],
    )
    .unwrap();
    let exact = annotate(&db, "matmul.hirsel:95", 10).unwrap();
    assert_eq!(exact["rows"][0]["cpu"][0]["self_total"], 8);
}

#[test]
fn top_names_anonymous_frames_by_source_location() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    db.execute_batch(
        "INSERT INTO thread VALUES (1,1,1,'main',0,NULL);
         INSERT INTO function VALUES (1,'','','','hirsel');
         INSERT INTO frame(id,function_id,file,line,inlined) VALUES
             (1,1,'math.hirsel',7,0),(2,1,'math.hirsel',12,0),(3,NULL,'loop.hirsel',3,0);
         INSERT INTO callsite VALUES (1,NULL,1,0),(2,1,2,1),(3,NULL,3,0);
         INSERT INTO cpu_sample VALUES
             (1,1,1,NULL,NULL,0,2,'0x20','cycles',11,'fiber','fiber_root'),
             (2,2,1,NULL,NULL,0,3,'0x30','cycles',5,'fiber','fiber_root');",
    )
    .unwrap();

    for group in [Group::DefPath, Group::Instance] {
        let top = totals(&db, "cycles", By::SelfCost, group, "*", Some(10)).unwrap();
        assert_eq!(
            top.iter().map(Total::json).collect::<Vec<_>>(),
            [
                json!({"function":"math.hirsel:12","self_total":11,"inclusive_total":11,"sample_count":1}),
                json!({"function":"loop.hirsel:3","self_total":5,"inclusive_total":5,"sample_count":1}),
                json!({"function":"math.hirsel:7","self_total":0,"inclusive_total":11,"sample_count":1}),
            ]
        );
    }
}

#[test]
fn annotate_aggregates_cpu_remarks_and_allocations_before_joining_lines() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../schema.sql")).unwrap();
    db.execute_batch(
        "INSERT INTO function VALUES (1,'app/math/f','f@u64','f','hirsel'),
                                     (2,'app/math/f','f@u8','f','hirsel'),
                                     (3,'app/math/g','g','g','hirsel');
         INSERT INTO line_cpu_summary VALUES ('math.hirsel',7,1,'instructions',20,2),
                                            ('math.hirsel',7,2,'instructions',15,1),
                                            ('math.hirsel',7,3,'instructions',90,9);
         INSERT INTO frame(id,function_id,file,line,inlined) VALUES
            (1,1,'math.hirsel',7,0),(2,2,'math.hirsel',7,0);
         INSERT INTO callsite VALUES (1,NULL,1,0),(2,NULL,2,0);
         INSERT INTO mem_alloc_agg VALUES
            (1,'region',1,16,1.0,16.0,0,0),(2,'region',1,24,2.0,48.0,0,0);
         INSERT INTO codegen_remark VALUES
            (1,'math.hirsel',7,3,'bounds_check','elided','source_remark',1,'{}'),
            (2,'math.hirsel',7,3,'bounds_check','elided','source_remark',2,'{}'),
            (2,'math.hirsel',7,9,'step_sync','emitted','source_remark',1,'{}'),
            (2,'math.hirsel',8,1,'overflow_check','emitted','source_remark',1,'{}');",
    )
    .unwrap();

    let by_definition = annotate(&db, "app/math/f", 20).unwrap();
    assert_eq!(by_definition["returned_rows"], 2);
    assert_eq!(
        by_definition["rows"][0],
        json!({
            "file": "math.hirsel", "line": 7, "source": null,
            "cpu": [{"event": "instructions", "self_total": 35, "sample_count": 3}],
        "allocations": [{"allocation_kind": "region", "observed_count": 2, "observed_bytes": 40,
                         "estimated_count": 3.0, "estimated_bytes": 64.0}],
            "remarks": [
                {"kind": "bounds_check", "outcome": "elided", "evidence_level": "source_remark", "count": 3},
                {"kind": "step_sync", "outcome": "emitted", "evidence_level": "source_remark", "count": 1},
            ],
        })
    );
    assert_eq!(by_definition["rows"][1]["cpu"], json!([]));
    let by_line = annotate(&db, "math.hirsel:7", 20).unwrap();
    assert_eq!(by_line["returned_rows"], 1);
    assert_eq!(by_line["rows"][0]["cpu"][0]["self_total"], 125);
    assert_eq!(by_line["rows"][0]["cpu"][0]["sample_count"], 12);
}

pub(super) const FIXTURE_META: RunMeta<'static> = RunMeta {
    capture_mode: "attach",
    target: "x86_64-unknown-linux-gnu",
    cmdline: "[\"fixture\"]",
    build_id: "",
    image_digest: "",
    symbol_tier: "full_dwarf",
    clock: "CLOCK_MONOTONIC",
    primary_event: "instructions",
    primary_unit: "instructions",
    freq_hz: 997,
    fallback_reason: "",
    start_ns: 0,
    duration_ns: u64::MAX,
    samples_lost: 0,
};

pub(super) fn write_fixture(
    path: &Path,
    meta: &RunMeta<'_>,
    scope: Option<&str>,
    samples: &[(i64, u64)],
) {
    let writer = ProfileWriter::create(path).unwrap();
    let db = writer.connection();
    db.execute_batch(
        "INSERT INTO thread VALUES (1,1,1,'main',0,NULL);
         INSERT INTO function VALUES (1,'app/math/recur','recur@u64','recur','hirsel'),
                                     (2,'app/math/recur','recur@u8','recur','hirsel');
         INSERT INTO frame VALUES (1,NULL,NULL,1,'math.hirsel',1,1,0),
                                  (2,NULL,NULL,2,'math.hirsel',2,1,1);
         INSERT INTO callsite VALUES (1,NULL,1,0), (2,1,2,1);
         INSERT INTO source_snippet VALUES ('math.hirsel',1,2,'fn recur() {\n}\n');",
    )
    .unwrap();
    if let Some(scope) = scope {
        db.execute(
            "INSERT INTO run_meta VALUES ('kernel_capture', ?1)",
            [scope],
        )
        .unwrap();
    }
    for &(site, period) in samples {
        db.execute(
            "INSERT INTO cpu_sample VALUES
             (NULL,1,1,NULL,NULL,0,?1,'0x10',?2,?3,'fiber','fiber_root')",
            (site, meta.primary_event, Unsigned(period)),
        )
        .unwrap();
    }
    writer.finish(meta).unwrap();
}

fn fixture(path: &Path) {
    write_fixture(path, &FIXTURE_META, None, &[(2, 9_007_199_254_740_993)]);
}

#[test]
fn sql_is_read_only_and_json_keeps_large_unsigned_values_exact() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("query.hprof");
    fixture(&profile);
    let sql = |statement| {
        query(
            &profile,
            Query::Sql {
                statement,
                timeout: Duration::from_secs(5),
            },
            1,
        )
    };
    let rows = sql("SELECT period FROM cpu_sample UNION ALL SELECT 2").unwrap();
    assert_eq!(rows.quality["samples_total"], 1);
    assert_eq!(rows.quality["duration_ns"], "18446744073709551615");
    assert_eq!(
        rows.result,
        json!({
            "columns": ["period"], "rows": [["9007199254740993"]],
            "limit": 1, "returned_rows": 1, "truncated": true,
        })
    );
    for command in [
        "UPDATE run_meta SET value=1",
        "ATTACH DATABASE ':memory:' AS second",
        "CREATE TEMP TABLE second(a)",
        "SELECT 1; ATTACH DATABASE ':memory:' AS second",
    ] {
        let error = sql(command).err().expect("write or ATTACH must fail");
        assert!(
            error.to_string().contains("not authoriz"),
            "{command} => {error}"
        );
    }
    let slow = query(
        &profile,
        Query::Sql {
            statement: "WITH RECURSIVE big(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM big) SELECT sum(x) FROM big",
            timeout: Duration::from_millis(5),
        },
        1,
    );
    assert!(slow.err().unwrap().to_string().contains("timeout"));
    assert_eq!(
        sql("SELECT count(*) FROM cpu_sample").unwrap().result["rows"],
        json!([[1]])
    );
}

#[test]
fn grouping_instances_counts_an_event_once_per_definition() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("query.hprof");
    fixture(&profile);
    let get = |group| {
        query(
            &profile,
            Query::Top {
                by: By::Inclusive,
                event: None,
                group,
                filter: Some("app/math/*"),
            },
            20,
        )
        .unwrap()
        .result
    };
    let grouped = get(Group::DefPath);
    assert_eq!(
        grouped["rows"],
        json!([{
            "function": "app/math/recur", "self_total": "9007199254740993",
            "inclusive_total": "9007199254740993", "sample_count": 1,
        }])
    );
    let instances = get(Group::Instance);
    assert_eq!(instances["rows"].as_array().unwrap().len(), 2);
    assert_eq!(instances["rows"][0]["self_total"], 0);
    assert_eq!(instances["rows"][1]["self_total"], "9007199254740993");
    assert_eq!(instances["rows"][0]["inclusive_total"], "9007199254740993");
}
