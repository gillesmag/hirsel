use super::tests::{FIXTURE_META, write_fixture};
use super::*;
use crate::RunMeta;

#[test]
fn diff_compares_sampled_periods_at_the_same_achieved_scope() {
    let dir = tempfile::tempdir().unwrap();
    let run_diff = |base: &Path, head: &Path, by, group| {
        query(
            base,
            Query::Diff {
                head,
                by,
                group,
                min_delta_pct: 0.0,
            },
            20,
        )
    };
    let diff = |base: &Path, head: &Path| run_diff(base, head, By::SelfCost, Group::DefPath);
    let base_samples = [(2, 9_007_199_254_740_993)];
    let scopes = [
        Some("enabled"),
        Some("user_only"),
        Some("unavailable"),
        None,
    ];
    let profiles = scopes.map(|scope| {
        let path = dir.path().join(scope.unwrap_or("unknown"));
        write_fixture(&path, &FIXTURE_META, scope, &base_samples);
        path
    });
    let compatible = [
        [true, false, false, false],
        [false, true, true, false],
        [false, true, true, false],
        [false, false, false, true],
    ];
    for (base, expected) in profiles.iter().zip(compatible) {
        for (head, accepted) in profiles.iter().zip(expected) {
            let report = diff(base, head);
            if accepted {
                let report = report.unwrap().result;
                assert_eq!(report["statistical_noise"], true);
                assert_eq!(report["rows"][0]["delta"], 0);
            } else {
                let error = report.err().expect("different scopes must refuse");
                assert!(
                    error.to_string().contains("achieved kernel scope"),
                    "{error}"
                );
            }
        }
    }

    let cycles = dir.path().join("cycles");
    let fallback = dir.path().join("fallback");
    for (path, event, unit, reason) in [
        (&cycles, "cycles", "cycles", ""),
        (
            &fallback,
            "cpu-clock",
            "nanoseconds",
            "cycles unavailable: No such device",
        ),
    ] {
        write_fixture(
            path,
            &RunMeta {
                primary_event: event,
                primary_unit: unit,
                fallback_reason: reason,
                ..FIXTURE_META
            },
            Some("user_only"),
            &base_samples,
        );
    }
    let error = diff(&cycles, &fallback)
        .err()
        .expect("different events must refuse");
    assert!(
        error.to_string().contains("different primary_event"),
        "{error}"
    );

    let base = &profiles[2];
    let head = dir.path().join("head");
    write_fixture(
        &head,
        &RunMeta {
            freq_hz: 499,
            duration_ns: 1_000,
            ..FIXTURE_META
        },
        Some("user_only"),
        &[(1, 9_223_372_036_854_775_811), (2, 9_007_199_254_740_994)],
    );
    let top = |path: &Path, by, group| {
        query(
            path,
            Query::Top {
                by,
                event: None,
                group,
                filter: None,
            },
            20,
        )
        .unwrap()
        .result
    };
    let cost_at = |report: &Value, function, field| {
        report["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["function"] == function)
            .unwrap()[field]
            .clone()
    };
    // The outer frame adds its own period and sees the inner frame's period
    // only inclusively. The definition includes each sample once.
    for (by, field, outer_delta) in [
        (By::SelfCost, "self_total", "9223372036854775811"),
        (By::Inclusive, "inclusive_total", "9223372036854775812"),
    ] {
        for (group, expected) in [
            (
                Group::DefPath,
                vec![("app/math/recur", json!("9223372036854775812"))],
            ),
            (
                Group::Instance,
                vec![("recur@u64", json!(outer_delta)), ("recur@u8", json!(1))],
            ),
        ] {
            let report = run_diff(base, &head, by, group).unwrap();
            assert_eq!(report.quality["freq_hz"], 997);
            assert_eq!(report.result["head_quality"]["freq_hz"], 499);
            let base_top = top(base, by, group);
            let head_top = top(&head, by, group);
            for (function, delta) in expected {
                assert_eq!(cost_at(&report.result, function, "delta"), delta);
                assert_eq!(
                    cost_at(&report.result, function, "base"),
                    cost_at(&base_top, function, field)
                );
                assert_eq!(
                    cost_at(&report.result, function, "head"),
                    cost_at(&head_top, function, field)
                );
            }
        }
    }
    let reverse = diff(&head, base).unwrap().result;
    assert_eq!(reverse["rows"][0]["delta"], "-9223372036854775812");
}
