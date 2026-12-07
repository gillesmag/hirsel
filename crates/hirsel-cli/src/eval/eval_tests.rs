use super::desk_frame::{Collection, DeskReply, DeskRequest, Form, Identity, Row, State};
use super::desk_host::DeskTransport;
use super::{EvalWireRequest, execute_standalone, execute_warm, execute_with_driver};
use crate::launcher::session::DeskTarget;
use hirsel_client::codec::{decode, encode};
use hirsel_core_driver::{Driver, dev_build::Session};
use hirsel_core_ids::CompilerIdentity;
use serde_json::json;
use std::collections::BTreeMap;

struct MockDeskTransport {
    rows: Vec<Row>,
}

impl DeskTransport for MockDeskTransport {
    fn exchange(
        &mut self,
        _pin: u64,
        _target: DeskTarget,
        frame: &[u8],
    ) -> Result<(u64, Vec<u8>), String> {
        let req = decode::<DeskRequest>(frame).map_err(|e| e.to_string())?;
        let reply = match req {
            DeskRequest::Catalog => DeskReply::Cataloged(
                Identity {
                    store_hi: 1,
                    store_lo: 2,
                    head: 5,
                },
                vec![Collection {
                    name: "notes".into(),
                    table: "notes".into(),
                    form: Form::Table,
                    state: State::Public,
                    revision: Vec::new(),
                    key: Vec::new(),
                    values: Vec::new(),
                    rows: self.rows.len() as u64,
                    charge: 64,
                    tiered: false,
                }],
            ),
            DeskRequest::Count { .. } => DeskReply::Counted(self.rows.len() as u64),
            DeskRequest::Page { limits, .. } => {
                let take = (limits.rows as usize).min(self.rows.len());
                DeskReply::Paged {
                    rows: self.rows[..take].to_vec(),
                    next: None,
                }
            }
            DeskRequest::Get { keys, .. } => {
                let vals = keys
                    .iter()
                    .map(|k| {
                        self.rows
                            .iter()
                            .find(|r| r.key == *k)
                            .map(|r| r.value.clone())
                    })
                    .collect();
                DeskReply::Got(vals)
            }
            DeskRequest::Stats => DeskReply::Sized(
                Identity {
                    store_hi: 1,
                    store_lo: 2,
                    head: 5,
                },
                Vec::new(),
                Vec::new(),
            ),
            DeskRequest::ChangesPage { .. } => DeskReply::Changed {
                changes: Vec::new(),
                next: None,
            },
        };
        Ok((1, encode(&reply).map_err(|e| e.to_string())?))
    }
}

fn test_compiler() -> CompilerIdentity {
    CompilerIdentity::new(hirsel_core_ids::ContentHash::of_parts(
        "hirsel.eval.test.v1",
        [b"eval-test".as_slice()],
    ))
}

#[test]
fn eval_pure_expression_and_module_and_json() {
    let compiler = test_compiler();
    let req = EvalWireRequest {
        source: "1u64 + 2u64 * 3u64".into(),
        ..EvalWireRequest::default()
    };
    let reply = execute_standalone(compiler, &req);
    assert_eq!(reply.exit_code, 0, "{reply:?}");
    assert_eq!(reply.value.as_deref(), Some("7"));
    assert_eq!(reply.json, Some(json!(7)));

    let str_req = EvalWireRequest {
        source: "\"hirsel\"".into(),
        ..EvalWireRequest::default()
    };
    let str_reply = execute_standalone(compiler, &str_req);
    assert_eq!(str_reply.exit_code, 0, "{str_reply:?}");
    assert_eq!(str_reply.value.as_deref(), Some("\"hirsel\""));
    assert_eq!(str_reply.json, Some(json!("hirsel")));

    let mod_req = EvalWireRequest {
        source:
            "type Pair { a: u64, b: bool }\npub fn main() -> Pair { Pair(a: 42u64, b: true) }\n"
                .into(),
        is_module: true,
        ..EvalWireRequest::default()
    };
    let mod_reply = execute_standalone(compiler, &mod_req);
    assert_eq!(mod_reply.exit_code, 0, "{mod_reply:?}");
    assert_eq!(mod_reply.value.as_deref(), Some("Pair(a: 42, b: true)"));
    assert_eq!(mod_reply.json, Some(json!({"a": 42, "b": true})));
}

#[test]
fn eval_pure_refuses_desk_and_unbound_capabilities_e_l1() {
    let compiler = test_compiler();
    let req = EvalWireRequest {
        source: "desk.count(db, \"notes\")".into(),
        ..EvalWireRequest::default()
    };
    let reply = execute_standalone(compiler, &req);
    assert_eq!(
        reply.exit_code, 1,
        "desk must not resolve in pure eval: {reply:?}"
    );
    assert!(reply.value.is_none());
    assert!(!reply.diagnostics.is_empty());
}

#[test]
fn eval_desk_row_cap_is_uncatchable_e_l2() {
    let compiler = test_compiler();
    let mut driver = Driver::new(compiler);
    let mut transport = MockDeskTransport {
        rows: vec![
            Row {
                key: vec![0, 0, 0, 0, 0, 0, 0, 1],
                value: vec![1, 0, 10],
            },
            Row {
                key: vec![0, 0, 0, 0, 0, 0, 0, 2],
                value: vec![1, 0, 20],
            },
        ],
    };
    // Script catches every DeskError arm and returns 999u64 as default.
    // With row_limit=1 and 2 rows delivered, the cap MUST be uncatchable (exit 3, no value).
    let script = r#"
pub fn main(db: desk.Db) -> u64 {
    match desk.scan_raw(db, "notes", 10u64) {
        Ok(rows) => list.len(rows),
        Error(_) => 999u64,
    }
}
"#;
    let capped_req = EvalWireRequest {
        source: script.into(),
        is_module: true,
        row_limit: 1,
        ..EvalWireRequest::default()
    };
    let capped = execute_with_driver(
        &mut driver,
        None,
        false,
        &capped_req,
        &BTreeMap::new(),
        Some(&mut transport),
        None,
    );
    assert_eq!(capped.exit_code, 3, "row-limit cap must exit 3: {capped:?}");
    assert!(capped.value.is_none(), "capped run must print no value");
    assert_eq!(capped.receipt.cap.as_deref(), Some("row-limit"));

    // Raising row_limit by one succeeds and returns 2.
    let ok_req = EvalWireRequest {
        row_limit: 2,
        ..capped_req
    };
    let ok = execute_with_driver(
        &mut driver,
        None,
        false,
        &ok_req,
        &BTreeMap::new(),
        Some(&mut transport),
        None,
    );
    assert_eq!(ok.exit_code, 0, "{ok:?}");
    assert_eq!(ok.value.as_deref(), Some("2"));

    // Expression mode with `db` and generated `schema.notes()`.
    let expr_req = EvalWireRequest {
        source: "desk.count_at(db, schema.notes(), Unbounded, Unbounded)".into(),
        ..EvalWireRequest::default()
    };
    let expr_ok = execute_with_driver(
        &mut driver,
        None,
        false,
        &expr_req,
        &BTreeMap::new(),
        Some(&mut transport),
        None,
    );
    assert_eq!(expr_ok.exit_code, 0, "{expr_ok:?}");
    assert_eq!(expr_ok.value.as_deref(), Some("Ok(2)"));
}

#[test]
fn eval_warm_session_reuses_core_image() {
    let compiler = test_compiler();
    let mut session = Session::default();
    let req1 = EvalWireRequest {
        source: "10u64 + 20u64".into(),
        ..EvalWireRequest::default()
    };
    let r1 = execute_warm(compiler, &mut session, &req1);
    assert_eq!(r1.exit_code, 0, "{r1:?}");
    assert_eq!(r1.value.as_deref(), Some("30"));

    let req2 = EvalWireRequest {
        source: "30u64 + 12u64".into(),
        ..EvalWireRequest::default()
    };
    let r2 = execute_warm(compiler, &mut session, &req2);
    assert_eq!(r2.exit_code, 0, "{r2:?}");
    assert_eq!(r2.value.as_deref(), Some("42"));
    assert!(
        r2.receipt.warm,
        "second warm eval must hit cached image: {r2:?}"
    );
}
#[test]
fn eval_what_if_cow_overlay_reads_own_writes_and_emits_diff() {
    let compiler = test_compiler();
    let mut driver = Driver::new(compiler);
    let mut transport = MockDeskTransport {
        rows: vec![
            Row {
                key: vec![0, 0, 0, 0, 0, 0, 0, 1],
                value: vec![1, 0, 10],
            },
            Row {
                key: vec![0, 0, 0, 0, 0, 0, 0, 2],
                value: vec![1, 0, 20],
            },
        ],
    };
    let original_rows = transport.rows.clone();

    // Script performs:
    // - put new key 3 (added)
    // - overwrite existing key 1 (changed)
    // - delete existing key 2 (removed)
    // - put + delete new key 4 (no-op, must be omitted from diff)
    // And verifies read-your-own-writes across get_u64, scan_raw, and count.
    let script = r#"
pub fn main(db: desk.Db) -> (u64, u64, bool, bool) {
    let mut v1: Bytes = list.new()
    list.push(mut v1, 99u8)
    let mut v3: Bytes = list.new()
    list.push(mut v3, 33u8)
    let _ = desk.put_u64(db, "notes", 3u64, v3)
    let _ = desk.put_u64(db, "notes", 1u64, v1)
    let _ = desk.delete_u64(db, "notes", 2u64)
    let _ = desk.put_u64(db, "notes", 4u64, v3)
    let _ = desk.delete_u64(db, "notes", 4u64)
    let c = match desk.count(db, "notes") {
        Ok(n) => n,
        Error(_) => 999u64,
    }
    let scan_n = match desk.scan_raw(db, "notes", 10u64) {
        Ok(rs) => list.len(rs),
        Error(_) => 999u64,
    }
    let saw_3 = match desk.get_u64(db, "notes", 3u64) {
        Ok(Some(take b)) => list.len(b) == 1u64 && b[0u64] == 33u8,
        _ => false,
    }
    let gone_2 = match desk.get_u64(db, "notes", 2u64) {
        Ok(None) => true,
        _ => false,
    }
    (c, scan_n, saw_3, gone_2)
}
"#;
    let req = EvalWireRequest {
        source: script.into(),
        is_module: true,
        what_if: true,
        ..EvalWireRequest::default()
    };
    let reply = execute_with_driver(
        &mut driver,
        None,
        false,
        &req,
        &BTreeMap::new(),
        Some(&mut transport),
        None,
    );
    assert_eq!(reply.exit_code, 0, "{reply:?}");
    assert_eq!(reply.value.as_deref(), Some("(2, 2, true, true)"));
    // Backing transport must be 100% untouched (Law L-D7).
    assert_eq!(transport.rows, original_rows);
    // Diff must contain exactly: changed key 1, removed key 2, added key 3 (no key 4 no-op).
    assert_eq!(reply.diff.len(), 3, "{:?}", reply.diff);
    assert_eq!(reply.diff[0].kind, "changed");
    assert_eq!(reply.diff[0].key_hex, "0000000000000001");
    assert_eq!(reply.diff[0].before_hex.as_deref(), Some("01000a"));
    assert_eq!(reply.diff[0].after_hex.as_deref(), Some("63"));
    assert_eq!(reply.diff[1].kind, "removed");
    assert_eq!(reply.diff[1].key_hex, "0000000000000002");
    assert_eq!(reply.diff[1].before_hex.as_deref(), Some("010014"));
    assert!(reply.diff[1].after_hex.is_none());
    assert_eq!(reply.diff[2].kind, "added");
    assert_eq!(reply.diff[2].key_hex, "0000000000000003");
    assert!(reply.diff[2].before_hex.is_none());
    assert_eq!(reply.diff[2].after_hex.as_deref(), Some("21"));
}

#[test]
fn eval_writes_refused_without_what_if_l_d7() {
    let compiler = test_compiler();
    let mut driver = Driver::new(compiler);
    let mut transport = MockDeskTransport {
        rows: vec![Row {
            key: vec![0, 0, 0, 0, 0, 0, 0, 1],
            value: vec![1, 0, 10],
        }],
    };
    let original_rows = transport.rows.clone();
    let script = r#"
pub fn main(db: desk.Db) -> u64 {
    let mut v: Bytes = list.new()
    list.push(mut v, 7u8)
    match desk.put_u64(db, "notes", 9u64, v) {
        Ok(()) => 1u64,
        Error(_) => 2u64,
    }
}
"#;
    let req = EvalWireRequest {
        source: script.into(),
        is_module: true,
        what_if: false,
        ..EvalWireRequest::default()
    };
    let reply = execute_with_driver(
        &mut driver,
        None,
        false,
        &req,
        &BTreeMap::new(),
        Some(&mut transport),
        None,
    );
    assert_eq!(
        reply.exit_code, 2,
        "write without --what-if must stop uncatchably (exit 2): {reply:?}"
    );
    assert!(reply.value.is_none(), "refused write must emit no value");
    assert!(reply.diff.is_empty());
    assert_eq!(transport.rows, original_rows);
}
