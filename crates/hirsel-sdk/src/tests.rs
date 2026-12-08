use super::stubs::stub_path;
use super::*;
use hirsel_core_syntax::{ParseMode, format_generated};

mod http_contract;

/// Whitespace-insensitive containment: line breaks belong to the printer, so
/// generated declarations are matched over their token text.
trait Has {
    fn has(&self, needle: &str) -> bool;
}
impl Has for str {
    fn has(&self, needle: &str) -> bool {
        // Layout belongs to the printer: line breaks, indentation and the
        // trailing comma it inserts before a closer do not change a declaration.
        fn tokens(text: &str) -> String {
            let mut joined: String = text.split_whitespace().collect();
            while [",)", ",]", ",}"].iter().any(|pair| joined.contains(pair)) {
                for pair in [",)", ",]", ",}"] {
                    joined = joined.replace(pair, &pair[1..]);
                }
            }
            joined
        }
        tokens(self).contains(&tokens(needle))
    }
}

fn blob(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u32).to_le_bytes());
    out.extend_from_slice(value);
}

fn tool(name: &str) -> Option<std::path::PathBuf> {
    std::env::var_os(name).map(|path| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path)
            .canonicalize()
            .unwrap()
    })
}

fn scalar(op: u8) -> Vec<u8> {
    vec![3, 0, 0, 0, 0, op]
}
fn entry(module: &str, name: &str) -> Exported {
    Exported {
        kind: EntryKind::Compute,
        identity: format!("\x02app@1/{module}/{name}(take u64)->u64").into_bytes(),
        args: scalar(6),
        result: scalar(6),
        recovery: None,
        reply_max: 8192,
        reads: None,
        args_fp: u64::MAX,
        result_fp: 7,
        revision: vec![1; 32],
        slots: vec![],
        value: vec![],
    }
}
#[test]
fn sdk_schema_opcodes_and_shapes() {
    for op in 0..=13 {
        let s = Schema::read(&scalar(op)).unwrap();
        assert_eq!(s.root, json!([op]));
        assert!(!s.declarations("T").is_empty());
    }
    for (tail, want) in [
        (vec![14, 3], "Uint8Array"),
        (vec![15, 13, 6], "ReadonlyMap<string, bigint>"),
        (vec![16, 16, 5], "Option<Option<number>>"),
        (vec![17, 6, 13], "Result<bigint, string>"),
        (vec![17, 3, 20], "Result<number, never>"),
        (vec![18, 2, 0, 0, 0, 6, 13], "[bigint, string]"),
    ] {
        let mut bytes = scalar(0);
        bytes.pop();
        bytes.extend(tail);
        let s = Schema::read(&bytes).unwrap();
        assert!(s.declarations("T").contains(want));
    }
    let s = Schema {
        root: json!([19, 0]),
        definitions: vec![
            json!({"name":"S","kind":1,"body":[{"name":"A","removed":false,"fields":[]},{"name":"B","removed":false,"fields":[[6]]},{"name":"C","removed":false,"fields":[[6],[13]]}]}),
        ],
        key: false,
    };
    let d = s.declarations("T");
    assert!(d.contains("{ tag: \"A\" }"));
    assert!(d.contains("{ tag: \"B\"; value: bigint }"));
    assert!(d.contains("{ tag: \"C\"; values: [bigint, string] }"));
    let empty = Schema {
        root: json!([19, 0]),
        definitions: vec![json!({"name":"Empty","kind":1,"body":[]})],
        key: false,
    };
    assert!(
        empty
            .declarations("Empty")
            .contains("export type EmptyDef0 = never;")
    );
}
#[test]
fn sdk_stub_paths_namespace_by_module() {
    // Oracle: docs/spec/sdk.md section 4. Stubs are api.call.<module>.<name>,
    // nested for a nested module; a clash or a function/namespace overlap is
    // DuplicateStubName before any output is written.
    let mut d = Describe {
        digest: vec![1],
        target: "t".into(),
        n_place: 16,
        revision: vec![],
        exported: vec![entry("a", "get"), entry("b", "get"), entry("x/y", "get")],
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let files = generate(&d).unwrap();
    let output = tempfile::tempdir().unwrap();
    let place = output.path().join("place");
    write(&d, &place).unwrap();
    let node = tool("HIRSEL_SDK_NODE").unwrap_or_else(|| "node".into());
    assert!(
        std::process::Command::new(node)
            .current_dir(&place)
            .args([
                "--input-type=module",
                "-e",
                r#"
import assert from 'node:assert/strict';
import {bind} from './entries.js';
const {call} = bind({call: (want, args, decode) =>
  [new TextDecoder().decode(want.identity), decode(args)]});
assert.deepEqual(call.a.get(123n), ['\x02app@1/a/get(take u64)->u64', 123n]);
assert.deepEqual(call.b.get(321n), ['\x02app@1/b/get(take u64)->u64', 321n]);
assert.deepEqual(call.x.y.get(42n), ['\x02app@1/x/y/get(take u64)->u64', 42n]);
"#,
            ])
            .status()
            .unwrap()
            .success()
    );
    assert!(files["entries.d.ts"].contains(
        "export function bind(client: Transport): {call: { \"a\": { \"get\": (args: codec.Args0, options?: CallOptions) => PendingCall<Outcome<codec.Result0>> }; \"b\": { \"get\": (args: codec.Args1, options?: CallOptions) => PendingCall<Outcome<codec.Result1>> }; \"x\": { \"y\": { \"get\": (args: codec.Args2, options?: CallOptions) => PendingCall<Outcome<codec.Result2>> } } }; subscribe: {  }; subscribeDecoded: {  }; room: {  } };\n"
    ));
    assert_eq!(
        stub_path(&entry("x", "%74oggle").identity).unwrap(),
        ["x", "toggle"]
    );
    assert_eq!(
        stub_path(b"\x02runner@1/runner_launch/echo(take u64)->u64").unwrap(),
        ["runner_launch", "echo"]
    );
    let generic_cases: &[(&[u8], [&str; 2])] = &[
        (
            b"\x02app@1/main/pick[u64]{plain[u64]}($0,$0)->$0",
            ["main", "pick"],
        ),
        (
            b"\x02app@1/main/swap[u64,core@1/core/Text]{send[u64]}(take($0,$1))->($1,$0)",
            ["main", "swap"],
        ),
        (b"\x02app@1/main/a%5Bb(u64)->u64", ["main", "a[b"]),
    ];
    for &(identity, expected) in generic_cases {
        assert_eq!(stub_path(identity).unwrap(), expected);
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("absent");
    d.exported.push(entry("x", "y"));
    assert_eq!(
        write(&d, &out).unwrap_err().to_string(),
        "DuplicateStubName(x.y::get, x::y)"
    );
    assert!(!out.exists());
    d.exported.truncate(2);
    d.exported[0].identity = generic_cases[0].0.to_vec();
    d.exported[1].identity = b"\x02app@1/main/pick[u32]{plain[u32]}($0,$0)->$0".to_vec();
    assert_eq!(
        write(&d, &out).unwrap_err().to_string(),
        "DuplicateStubName(main::pick, main::pick)"
    );
    assert!(!out.exists());
    let existing = dir.path().join("existing");
    std::fs::create_dir(&existing).unwrap();
    std::fs::write(existing.join("codec.js"), "original").unwrap();
    assert!(write(&d, &existing).is_err());
    assert_eq!(
        std::fs::read_to_string(existing.join("codec.js")).unwrap(),
        "original"
    );
}
#[test]
fn sdk_generation_preserves_identity_fingerprints_and_entry_kinds() {
    let mut query = entry("m", "rows");
    query.kind = EntryKind::Query;
    query.value = scalar(0);
    query.slots = vec![
        ExportedSlot {
            name: "data".into(),
            kind: SlotKind::Table,
            key: vec![4, 0, 0, 0, 0, 6],
            key_json: scalar(6),
            value: scalar(13),
        },
        ExportedSlot {
            name: "other".into(),
            kind: SlotKind::Cell,
            key: vec![],
            key_json: scalar(0),
            value: scalar(5),
        },
    ];
    let mut computed = entry("m", "total");
    computed.kind = EntryKind::Query;
    computed.value = scalar(6);
    let d = Describe {
        digest: vec![1, 2],
        target: "x86_64-unknown-linux-gnu".into(),
        n_place: u64::MAX,
        revision: vec![],
        exported: vec![entry("m", "toggle"), query, computed],
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let files = generate(&d).unwrap();
    assert_eq!(files, generate(&d).unwrap());
    assert!(files["place.js"].contains("export async function openPlace("));
    assert!(!files["place.js"].contains("from './http.js'"));
    assert!(files["entries.js"].contains("n_place:18446744073709551615n"));
    assert!(files["entries.js"].contains("args_fp:18446744073709551615n"));
    assert!(files["entries.js"].contains("ns(call,[\"m\"])[\"toggle\"]"));
    assert!(files["entries.js"].contains("ns(subscribe,[\"m\"])[\"rows\"]"));
    assert!(files["entries.js"].contains("ns(subscribeDecoded,[\"m\"])[\"rows\"]"));
    assert!(files["entries.js"].contains("ns(subscribe,[\"m\"])[\"total\"]"));
    assert!(files["entries.js"].contains("ns(subscribeDecoded,[\"m\"])[\"total\"]"));
    assert!(files["codec.d.ts"].contains("export type Args0 = bigint"));
    assert!(files["codec.d.ts"].contains("export type Key1_0 = bigint"));
    assert!(files["codec.d.ts"].contains("export type RowValue1_0 = string"));
    assert!(files["codec.d.ts"].contains("export type Value1 = undefined"));
    assert!(files["codec.d.ts"].contains("export type RowValue1_1 = number"));
    assert!(!files["codec.js"].contains("require("));
    assert_eq!(files["package.json"], crate::ESM);
}

#[test]
fn sdk_open_place_exposes_every_bound_namespace() {
    let mut query = entry("berths", "current");
    query.kind = EntryKind::Query;
    query.value = scalar(0);

    let mut room = entry("berths", "admit");
    room.kind = EntryKind::Room;
    room.value = scalar(0);
    room.result.clear();
    blob(&mut room.result, &room.value);
    blob(&mut room.result, &0u32.to_le_bytes());
    blob(&mut room.result, &scalar(3));
    blob(&mut room.result, &scalar(13));
    for limit in [2u32, 0, 8192, 32768] {
        room.result.extend_from_slice(&limit.to_le_bytes());
    }

    let description = Describe {
        digest: vec![1, 2],
        target: "x86_64-unknown-linux-gnu".into(),
        n_place: 1048576,
        revision: vec![],
        exported: vec![entry("berths", "list"), query, room],
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let output = tempfile::tempdir().unwrap();
    let place = output.path().join("place");
    write(&description, &place).unwrap();
    let node = tool("HIRSEL_SDK_NODE").unwrap_or_else(|| "node".into());
    let status = std::process::Command::new(node)
        .current_dir(place)
        .args(["--input-type=module", "-e", include_str!("open_place.mjs")])
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn sdk_describe_and_nominal_schemas() {
    // Describe {digest: [], target: "t", n_place: 17, revision: [], exported: [], tables: [], bindings: [], hooks: [], host_entries: []}.
    let bytes = [
        255, 255, 255, 255, 12, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, b't', 17, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    let describe = Describe::read(&bytes).unwrap();
    assert_eq!(describe.target, "t");
    assert_eq!(describe.n_place, 17);
    assert!(describe.exported.is_empty());
    for at in 0..bytes.len() {
        assert!(Describe::read(&bytes[..at]).is_err());
    }
    let mut extra = bytes.to_vec();
    extra.push(0);
    assert!(Describe::read(&extra).is_err());
    assert_eq!(
        Describe::read(&bytes[8..]).err().unwrap().to_string(),
        "UnsupportedDescribeVersion(0, 12)"
    );
    let mut unsupported = bytes;
    for old in [3, 4, 5, 6, 7, 8, 9, 10, 11, 13] {
        unsupported[4] = old;
        assert_eq!(
            Describe::read(&unsupported).err().unwrap().to_string(),
            format!("UnsupportedDescribeVersion({old}, 12)")
        );
    }
    // One nominal record R{x:u32}, root reference 0.
    let schema = [
        3, 1, 0, 0, 0, 1, 0, 0, 0, b'R', 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, b'x', 5, 19, 0,
        0, 0, 0,
    ];
    let record = Schema::read(&schema).unwrap();
    assert!(record.declarations("R").contains("\"x\": number"));
    assert!(record.javascript("R").contains("makeCodec([19,0]"));
    // Same definition identity, via u64 instead of a record body.
    let via = [
        3, 1, 0, 0, 0, 1, 0, 0, 0, b'V', 0, 0, 0, 0, 2, 6, 19, 0, 0, 0, 0,
    ];
    assert!(
        Schema::read(&via)
            .unwrap()
            .declarations("V")
            .contains("export type VDef0 = bigint;")
    );
}
#[test]
fn sdk_describe_names_or_refuses_every_collection_kind_hook_role_and_http_mode() {
    // Bug: a Store catalog byte, hook role or HTTP mode the SDK does not know
    // reached the manifest and the generated bindings as a bare number.
    // Oracle: store-catalog-work.hirsel `kind_byte` (1..=6, SequenceKind is 6),
    // runner-lifecycle.hirsel `HookRole` (Connect, Disconnect) and
    // runner-http-binding.hirsel `Mode` (Read, Subscribe, Stream, Keyed).
    fn describe(collection: u8, mode: u32, role: u32) -> Vec<u8> {
        let mut wire = vec![255, 255, 255, 255];
        wire.extend(hirsel_core_ids::launch::DESCRIBE_VERSION.to_le_bytes());
        blob(&mut wire, &[]);
        blob(&mut wire, b"t");
        wire.extend(17u64.to_le_bytes());
        blob(&mut wire, &[]);
        wire.extend(0u32.to_le_bytes());
        wire.extend(1u32.to_le_bytes());
        blob(&mut wire, b"items");
        wire.extend(1u32.to_le_bytes());
        wire.extend(0u32.to_le_bytes());
        wire.push(collection);
        wire.extend(1u32.to_le_bytes());
        blob(&mut wire, b"watch");
        wire.extend(0u32.to_le_bytes());
        blob(&mut wire, b"/watch");
        blob(&mut wire, b"entry");
        wire.extend(0u32.to_le_bytes());
        wire.extend(mode.to_le_bytes());
        wire.extend(200u16.to_le_bytes());
        wire.extend(400u16.to_le_bytes());
        for bound in [1024u64, 1024, 1000, 1000] {
            wire.extend(bound.to_le_bytes());
        }
        wire.extend(0u32.to_le_bytes());
        wire.extend(1u32.to_le_bytes());
        wire.extend(role.to_le_bytes());
        blob(&mut wire, b"\x02app@1/main/leave");
        blob(&mut wire, &[1; 32]);
        wire.extend(8192u64.to_le_bytes());
        wire.extend(50u64.to_le_bytes());
        wire.extend(0u32.to_le_bytes()); // host entries
        wire.extend(0u32.to_le_bytes());
        wire
    }
    let known = Describe::read(&describe(6, 3, 1)).unwrap();
    assert!(known.bindings[0].mode == HttpMode::Keyed);
    let manifest: Value = serde_json::from_str(&manifest_json(&known).unwrap()).unwrap();
    assert_eq!(
        manifest["tables"],
        json!([{"name":"items","id":1,"owner":0,"kind":"seqtable"}])
    );
    assert_eq!(manifest["hooks"][0]["role"], "disconnect");
    for (collection, mode, role, refusal) in [
        (0, 3, 1, "Malformed: collection kind"),
        (7, 3, 1, "Malformed: collection kind"),
        (6, 4, 1, "Malformed: HTTP binding mode"),
        (6, 3, 2, "Malformed: session hook role"),
    ] {
        assert_eq!(
            Describe::read(&describe(collection, mode, role))
                .err()
                .unwrap()
                .to_string(),
            refusal
        );
    }
}

#[test]
fn sdk_place_errors_retain_tiny_allowance_capacity_and_duplicate_identity() {
    let capacity = [0, 0, 0, 0, 9, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(
        place_error(&capacity).unwrap(),
        "PlaceCapacity(Room { requested: 9, available: 1 })"
    );
    let duplicate = [1, 0, 0, 0, 2, 0, 0, 0, 1, 2];
    assert_eq!(
        place_error(&duplicate).unwrap(),
        "AlreadyRegistered([1, 2])"
    );
    assert!(place_error(&capacity[..19]).is_err());
    assert_eq!(place_error(&[2, 0, 0, 0]).unwrap(), "Bounds");
    assert!(place_error(&[3, 0, 0, 0]).is_err());
}
#[test]
fn sdk_describe_result_is_the_complete_returned_codec() {
    let e = entry("m", "commit");
    let mut bytes = vec![255, 255, 255, 255, 12, 0, 0, 0];
    blob(&mut bytes, &[]);
    blob(&mut bytes, b"t");
    bytes.extend_from_slice(&17u64.to_le_bytes());
    blob(&mut bytes, &[42; 32]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&1u32.to_le_bytes());
    blob(&mut bytes, &e.identity);
    blob(&mut bytes, &e.args);
    blob(&mut bytes, &[3, 0, 0, 0, 0, 17, 6, 13]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&e.reply_max.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&e.args_fp.to_le_bytes());
    bytes.extend_from_slice(&e.result_fp.to_le_bytes());
    blob(&mut bytes, &e.revision);
    bytes.extend_from_slice(&0u32.to_le_bytes());
    let bindings_start = bytes.len();
    bytes.extend_from_slice(&0u32.to_le_bytes());
    bytes.extend_from_slice(&0u32.to_le_bytes());
    let sizing_start = bytes.len();
    bytes.extend_from_slice(&0u32.to_le_bytes()); // host entries
    bytes.extend_from_slice(&0u32.to_le_bytes()); // sizing: None
    for end in sizing_start..bytes.len() {
        assert_eq!(
            Describe::read(&bytes[..end]).err().unwrap().to_string(),
            "Malformed: truncated"
        );
    }
    let description = Describe::read(&bytes).unwrap();
    assert_eq!(description.revision, [42; 32]);
    assert!(description.sizing.is_none());
    assert!(matches!(
        description.exported[0].recovery,
        Some(Recovery::Recovered)
    ));
    assert_eq!(description.exported[0].args_fp, u64::MAX);
    assert_eq!(description.exported[0].result_fp, 7);
    assert_eq!(description.exported[0].revision, e.revision);
    let files = generate(&description).unwrap();
    assert!(files["codec.d.ts"].contains("export type Result0 = Result<bigint, string>"));
    assert!(files["entries.js"].contains("codec.Result0.decode"));
    assert!(!files["codec.js"].contains("export const Error0"));

    http_contract::assert_form_with_host_entry(&bytes[..bindings_start], &e.identity);
}

#[test]
fn sdk_event_entry_contract() {
    // DESIGN §1 fixes tag 5 and the result codec tuple. This fixture has a
    // zero-width unit R and a u8 P, with no declared slots.
    let feed = entry("main", "board");
    let mut result = Vec::new();
    blob(&mut result, b"hirsel.event.v1");
    blob(&mut result, &scalar(0));
    result.extend_from_slice(&0u32.to_le_bytes());
    blob(&mut result, &scalar(3));
    let mut wire = vec![255, 255, 255, 255, 12, 0, 0, 0];
    blob(&mut wire, &[]);
    blob(&mut wire, b"test");
    wire.extend_from_slice(&1048576u64.to_le_bytes());
    blob(&mut wire, &[42; 32]);
    wire.extend_from_slice(&1u32.to_le_bytes());
    wire.extend_from_slice(&5u32.to_le_bytes());
    blob(&mut wire, &feed.identity);
    blob(&mut wire, &scalar(0));
    let domain = wire.len() + 8;
    let fp = 0xcb169ffb36dbd486u64;
    blob(&mut wire, &result);
    wire.extend_from_slice(&0u32.to_le_bytes());
    wire.extend_from_slice(&feed.reply_max.to_le_bytes());
    wire.extend_from_slice(&0u32.to_le_bytes());
    wire.extend_from_slice(&0x679b0e2adaf39430u64.to_le_bytes());
    wire.extend_from_slice(&fp.to_le_bytes());
    blob(&mut wire, &feed.revision);
    wire.extend_from_slice(&0u32.to_le_bytes());
    wire.extend_from_slice(&0u32.to_le_bytes());
    let hooks_start = wire.len();
    wire.extend_from_slice(&0u32.to_le_bytes()); // no session hooks
    wire.extend_from_slice(&0u32.to_le_bytes()); // host entries
    wire.extend_from_slice(&0u32.to_le_bytes()); // sizing: None
    let description = Describe::read(&wire).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_str(&manifest_json(&description).unwrap()).unwrap();
    assert!(manifest.get("hooks").is_none());
    assert_eq!(manifest["entries"][0]["kind"], "event");
    assert_eq!(manifest["entries"][0]["result"]["root"], json!([0]));
    assert_eq!(
        manifest["entries"][0]["event"]["payload"]["root"],
        json!([3])
    );
    wire[domain] = b'x';
    assert!(Describe::read(&wire).is_err());
    wire[domain] = b'h';
    wire.truncate(hooks_start);
    wire.extend_from_slice(&1u32.to_le_bytes());
    wire.extend_from_slice(&0u32.to_le_bytes());
    blob(&mut wire, b"\x02app@1/main/admit");
    blob(&mut wire, &[1; 32]);
    wire.extend_from_slice(&8192u64.to_le_bytes());
    wire.extend_from_slice(&50u64.to_le_bytes());
    wire.extend_from_slice(&0u32.to_le_bytes()); // host entries
    wire.extend_from_slice(&0u32.to_le_bytes()); // sizing: None
    let mut extended = Describe::read(&wire).unwrap();
    let files = generate(&extended).unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&files["manifest.json"]).unwrap();
    // Hand-built Describe bytes above and the SDK manifest v2 contract.
    let scalar_ast = |op| json!({"root":[op], "definitions":[], "key":false});
    assert_eq!(
        manifest,
        json!({
            "version": 2,
            "launch": {"digest":[], "target":"test", "n_place":"1048576", "revision":vec![42;32]},
            "tables": [],
            "entries": [{"module":["main"],"name":"board","kind":"event","recovery":null,
                "identity":feed.identity, "revision":feed.revision, "args_fp":"7465576384521540656",
                "result_fp":fp.to_string(), "slots":[], "args":scalar_ast(0),
                "result":scalar_ast(0), "event":{"payload":scalar_ast(3)}}],
            "hooks":[{"role":"connect","identity":b"\x02app@1/main/admit".to_vec(),
                "revision":vec![1;32], "byte_limit":"8192", "step_limit":"50"}]
        })
    );
    let frame = include_bytes!("../../../core/programs/runner/frame-schema.bin");
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let place = first.path().join("place");
    write_with_frame(&extended, frame, &place).unwrap();
    write_with_frame(&extended, frame, &second.path().join("place")).unwrap();
    fn contents(dir: &Path) -> BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                files.extend(
                    contents(&path)
                        .into_iter()
                        .map(|(name, bytes)| (Path::new(&entry.file_name()).join(name), bytes)),
                );
            } else {
                files.insert(entry.file_name().into(), std::fs::read(path).unwrap());
            }
        }
        files
    }
    assert_eq!(contents(first.path()), contents(second.path()));
    let browser = tempfile::tempdir().unwrap();
    let browser_place = browser.path().join("place");
    write_with_frame_as(&extended, frame, &browser_place, TsOutput::BrowserOnly).unwrap();
    // The shared client is reused by every Place in this SDK tree.
    write_with_frame_as(&extended, frame, &browser_place, TsOutput::BrowserOnly).unwrap();
    assert!(write_with_frame_as(&extended, frame, &place, TsOutput::BrowserOnly).is_err());
    let mut expected = contents(first.path());
    for name in [
        "place/package.json",
        "client/package.json",
        "client/node.js",
        "client/node.d.ts",
    ] {
        assert!(expected.remove(Path::new(name)).is_some(), "{name}");
    }
    assert_eq!(contents(browser.path()), expected);
    let mut watch_key = feed.identity.clone();
    watch_key.extend(0x679b0e2adaf39430u64.to_le_bytes());
    watch_key.extend(fp.to_le_bytes());
    watch_key.push(0);
    extended.bindings.push(crate::http::HttpBinding {
        op: "watch".into(),
        method: HttpMethod::Get,
        path: "/watch".into(),
        entry: watch_key,
        fields: vec![],
        mode: HttpMode::Subscribe,
        ok_status: 200,
        error_status: 400,
        body_max: 1024,
        arg_max: 1024,
        deadline_ms: 1000,
        steps: 1000,
        defaults: vec![],
    });
    http_contract::add_http_transactions(&mut extended);
    http_contract::add_http_form(&mut extended);
    write_with_frame(&extended, frame, &first.path().join("place-http")).unwrap();
    extended.exported.truncate(1);
    extended.bindings.clear();
    let protocol = place.join("protocol");
    write_ts_protocol(frame, &protocol).unwrap();
    let browser_protocol = browser_place.join("protocol");
    write_ts_protocol_as(frame, &browser_protocol, TsOutput::BrowserOnly).unwrap();
    let mut expected = contents(&protocol);
    assert!(expected.remove(Path::new("package.json")).is_some());
    assert_eq!(contents(&browser_protocol), expected);
    assert!(write_ts_protocol_as(frame, &protocol, TsOutput::BrowserOnly).is_err());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(
        contents(&protocol),
        contents(&repo.join("crates/hirsel-sdk/client/protocol"))
    );
    let node = tool("HIRSEL_SDK_NODE").unwrap_or_else(|| "node".into());
    let status = std::process::Command::new(&node)
        .current_dir(&place)
        .args([
            "--input-type=module",
            "-e",
            include_str!("contract_vectors.mjs"),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let tsc = if let Some(tarball) = tool("HIRSEL_SDK_TYPESCRIPT") {
        assert!(
            std::process::Command::new("tar")
                .arg("-xf")
                .arg(tarball)
                .arg("-C")
                .arg(second.path())
                .status()
                .unwrap()
                .success()
        );
        Some(second.path().join("package/bin/tsc"))
    } else {
        None
    };
    std::fs::write(
        place.join("consumer.ts"),
        include_str!("contract_consumer.ts"),
    )
    .unwrap();
    let word = json!({"root": [6], "definitions": [], "key": false});
    let compute = json!({
        "sha256": "fixture",
        "descriptor": {"state": "local/app@1/main/Doc", "entries": [{
            "id": 0, "path": ["main", "echo"], "role": "call", "parameters": [&word],
            "parameterNames": ["value"], "result": &word
        }, {
            "id": 1, "path": ["main", "restore"], "role": "open", "parameters": [&word],
            "parameterNames": ["image"],
            "result": {"root": [17, [0], [6]], "definitions": [], "key": false}
        }, {
            "id": 2, "path": ["main", "fresh"], "role": "open", "parameters": [],
            "parameterNames": [], "result": {"root": [0], "definitions": [], "key": false}
        }, {
            "id": 3, "path": ["main", "apply"], "role": "step", "parameters": [&word],
            "parameterNames": ["edit"], "result": &word
        }, {
            "id": 4, "path": ["main", "window"], "role": "view", "parameters": [],
            "parameterNames": [], "result": &word
        }]}
    });
    let compute = crate::compute::files(&serde_json::to_vec(&compute).unwrap(), "fixture", None)
        .unwrap()
        .into_iter()
        .map(|(path, contents)| (path.into(), contents))
        .collect();
    write_files(&compute, &first.path().join("compute")).unwrap();
    std::fs::write(
        first.path().join("tsconfig.json"),
        include_str!("contract_tsconfig.json"),
    )
    .unwrap();
    // SvelteKit includes JavaScript sources even when the SDK emits declarations.
    let mut command = if let Some(path) = tsc {
        let mut command = std::process::Command::new(&node);
        command.arg(path);
        command
    } else {
        std::process::Command::new("tsc")
    };
    let result = command
        .current_dir(first.path())
        .args(["--noEmit", "--project", "tsconfig.json"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
    // A dangling definition or wrong root must fail before any directory is written.
    for bad in [
        &frame[..frame.len() - 1],
        &[3, 0, 0, 0, 0, 19, 0, 0, 0, 0],
        &scalar(0),
    ] {
        let absent = first.path().join("bad");
        assert!(write_with_frame(&extended, bad, &absent).is_err());
        assert!(!absent.exists());
    }
    assert_eq!(manifest["hooks"][0]["byte_limit"], "8192");
    assert_eq!(manifest["hooks"][0]["step_limit"], "50");
    let projection: Value = serde_json::from_slice(
        &hirsel_core_ids::embed::binding_projection(files["manifest.json"].as_bytes()).unwrap(),
    )
    .unwrap();
    assert_eq!(projection["hooks"], manifest["hooks"]);
    assert_eq!(
        projection["entries"][0]["event"]["payload"]["root"],
        json!([3])
    );
}

/// 063b292f put type comments into the shared codec and compute runtimes and grew the
/// scalar compute package's `index.js` + `codec.js` past the release ceiling, which only the
/// three-hour release build checked. The bound is the one `compute_smoke.py` enforces.
#[test]
fn sdk_compute_loader_fits_release_ceiling() {
    let ceiling: usize = include_str!("compute_loader_bytes").trim().parse().unwrap();
    let word = json!({"root": [6], "definitions": [], "key": false});
    let digest = "0".repeat(64);
    let section = json!({
        "sha256": &digest,
        "descriptor": {"state": null, "entries": [{
            "id": 0, "path": ["scalar", "identity"], "role": "call", "parameters": [&word],
            "parameterNames": ["value"], "result": &word
        }]}
    });
    let files =
        crate::compute::files(&serde_json::to_vec(&section).unwrap(), &digest, None).unwrap();
    let size = files["index.js"].len() + files["codec.js"].len();
    assert!(
        size < ceiling,
        "scalar compute index.js + codec.js is {size} bytes, ceiling {ceiling}"
    );
}

#[test]
fn sdk_hirsel_generates_typed_bindings_without_server_bodies() {
    let mut tx = entry("main", "write_note");
    tx.kind = EntryKind::Transact;
    tx.recovery = Some(Recovery::Recovered);
    tx.args = scalar(13);
    tx.result = vec![3, 0, 0, 0, 0, 17, 5, 13];

    let mut granted = entry("main", "secret_ping");
    granted.kind = EntryKind::Granted;
    granted.args = scalar(0);
    granted.result = scalar(6);

    // Query with:
    //  slot 0: composite ordered Desc key `(u32, Desc[String])` (Hirsel `key` + `key_of`)
    //  slot 1: non-key composite ordered suffix `(String, f64)` (NO Hirsel `key` bound -> SuffixSlot!)
    //  slot 2: Cell[u64]
    let mut desc_key = vec![4, 0, 0, 0, 0, 18, 2, 0, 0, 0, 5, 21, 13];
    let mut desc_key_json = vec![3, 0, 0, 0, 0, 18, 2, 0, 0, 0, 5, 13];
    let mut non_key = vec![4, 0, 0, 0, 0, 18, 2, 0, 0, 0, 13, 12];
    let mut non_key_json = vec![3, 0, 0, 0, 0, 18, 2, 0, 0, 0, 13, 12];
    let mut query = entry("main", "board");
    query.kind = EntryKind::Query;
    query.args = scalar(0);
    query.value = scalar(0);
    query.slots = vec![
        ExportedSlot {
            name: "ranked".into(),
            kind: SlotKind::Table,
            key: std::mem::take(&mut desc_key),
            key_json: std::mem::take(&mut desc_key_json),
            value: scalar(13),
        },
        ExportedSlot {
            name: "scores".into(),
            kind: SlotKind::Table,
            key: std::mem::take(&mut non_key),
            key_json: std::mem::take(&mut non_key_json),
            value: scalar(6),
        },
        ExportedSlot {
            name: "counter".into(),
            kind: SlotKind::Cell,
            key: vec![],
            key_json: scalar(0),
            value: scalar(6),
        },
    ];

    // Event feed
    let mut ev_result = Vec::new();
    blob(&mut ev_result, b"hirsel.event.v1");
    blob(&mut ev_result, &scalar(0));
    ev_result.extend_from_slice(&0u32.to_le_bytes());
    blob(&mut ev_result, &scalar(13));
    let mut event = entry("main", "updates");
    event.kind = EntryKind::Event;
    event.args = scalar(0);
    event.args_fp = codec_fingerprint(&event.args);
    event.result = ev_result;
    event.result_fp = codec_fingerprint(&event.result);
    event.value = scalar(0);

    // Second module entry sharing leaf name `board` to test collision-free disambiguation
    let other_compute = entry("extra", "board");

    // Room entry to prove `live.hirsel` maps every entry kind in slot order (including Room).
    let mut room = entry("main", "lounge");
    room.kind = EntryKind::Room;
    room.args = scalar(0);
    room.value = scalar(0);
    room.result.clear();
    blob(&mut room.result, &room.value);
    blob(&mut room.result, &0u32.to_le_bytes());
    blob(&mut room.result, &scalar(3));
    blob(&mut room.result, &scalar(13));
    for limit in [4u32, 0, 16, 64] {
        room.result.extend_from_slice(&limit.to_le_bytes());
    }

    let description = Describe {
        digest: vec![1, 2, 3],
        target: "x86_64-unknown-linux-gnu".into(),
        n_place: 16_777_216,
        revision: vec![9; 32],
        exported: vec![tx, granted, query, event, other_compute, room],
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };

    let files = generate_hirsel(&description, "board_sdk").unwrap();
    assert_eq!(files, generate_hirsel(&description, "board_sdk").unwrap());
    // Published bytes are a fixed point of the printer that produced them: a
    // second pass returns the same bytes for every generated file.
    for (name, mode) in [
        ("hirsel.hcfg", ParseMode::Data),
        ("place.hirsel", ParseMode::Source),
        ("live.hirsel", ParseMode::Source),
    ] {
        let reprinted = format_generated(name, &files[name], mode).unwrap();
        assert_eq!(reprinted, files[name], "{name} is not canonical");
    }

    let manifest = &files["hirsel.hcfg"];
    assert!(manifest.has("name: \"local/board_sdk\""));
    assert!(manifest.has("(\"place.hirsel\", \"place\")"));
    assert!(manifest.has("(\"live.hirsel\", \"live\")"));
    assert!(manifest.has("Toolchain(package: \"std\", major: 1, authority: [])"));
    assert!(manifest.has("Toolchain(package: \"runner\", major: 1, authority: [])"));
    assert!(!manifest.has("store"));

    let source = &files["place.hirsel"];
    let live = &files["live.hirsel"];
    // Must never link server selectors, registries, or store tables in either module.
    for (name, body) in [("place.hirsel", source), ("live.hirsel", live)] {
        for forbidden in [
            "runner.table_slot",
            "runner.Slots",
            "runner.feed(",
            "code.describe",
            "store.",
        ] {
            assert!(
                !body.contains(forbidden),
                "unexpected {forbidden} in {name}:\n{body}"
            );
        }
    }
    // Disambiguated entry names (`main_board` vs `extra_board`), typed APIs, pending & acknowledge.
    assert!(source.has("pub fn subscribe_main_board("));
    assert!(source.has("pub fn write_note("));
    assert!(source.has("pub fn start_write_note("));
    assert!(source.has("pub fn settle_write_note("));
    assert!(source.has("pub fn secret_ping("));
    assert!(source.has("pub fn subscribe_updates("));
    assert!(source.has("pub fn decode_updates_event("));
    assert!(source.has("pub fn pending(api: Api)"));
    assert!(source.has("pub fn acknowledge(mut api: Api,"));
    assert!(source.has("pub fn main_board_decode_raw("));
    assert!(source.has("pub fn main_board_apply_raw_delta("));
    assert!(source.has("pub fn lounge_room_entry("));
    // Desc composite key uses KeyedSlot + Arc[Row[K, V]]
    assert!(source.has("pub type MainBoardSlot0Key = (u32, std.codec.Desc[String])"));
    assert!(source.has("pub fn ranked_rows(i: MainBoardImage) -> View[List[Arc[runner.client.Row[MainBoardSlot0Key,"));
    assert!(source.has("pub fn ranked_map(i: MainBoardImage) -> View[Map[MainBoardSlot0Key, Arc[runner.client.Row[MainBoardSlot0Key,"));
    assert!(source.has("pub fn get_ranked(i: MainBoardImage, key: MainBoardSlot0Key)"));
    // Non-key composite ordered suffix `(String, f64)` uses SuffixSlot indexed by canonical Bytes!
    assert!(source.has("pub type MainBoardSlot1Key = (String, f64)"));
    assert!(source.has("runner.client.SuffixSlot[MainBoardSlot1Key, MainBoardSlot1Row]"));
    assert!(source.has("pub fn scores_map(i: MainBoardImage) -> View[Map[Bytes, Arc[runner.client.Row[MainBoardSlot1Key,"));
    assert!(source.has("pub fn get_scores(i: MainBoardImage, key: MainBoardSlot1Key) -> Option[View[MainBoardSlot1Row]] in i {"));
    assert!(source.has("encode_key_e2_s1(key)"));
    assert!(source.has("runner.client.decode_cell_slot(rows, 2u16)?"));

    // Typed live-actor facade (`live.hirsel`) backed by `runner@1/live` and LANG-14 safe wake.
    assert!(live.has("pub opaque type Live {"));
    assert!(live.has("pub fn open_live("));
    assert!(live.has("pub fn open_live_notifying("));
    assert!(live.has("pub fn posted_wake() -> runner.live.Wake"));
    assert!(live.has("runner.live.open_notifying("));
    assert!(live.has("pub fn status(live: Live) -> View[runner.live.ConnectionState]"));
    assert!(live.has("pub fn pending(live: Live) -> View[List[runner.live.PendingIntent]]"));
    assert!(live.has("pub fn acknowledge(mut live: Live, intent: runner.live.IntentId)"));
    assert!(live.has("pub fn close(take live: Live) -> runner.live.CloseReport waits"));
    assert!(live.has("pub fn subscribe_main_board(mut live: Live,"));
    assert!(live.has("pub fn subscribe_updates(mut live: Live,"));
    assert!(live.has("pub fn subscribe_lounge(mut live: Live,"));
    assert!(live.has("pub fn rows_ranked(live: Live, handle: MainBoardHandle)"));
    assert!(live.has("pub fn map_ranked(live: Live, handle: MainBoardHandle)"));
    assert!(live.has(
        "pub fn get_ranked(live: Live, handle: MainBoardHandle, key: place.MainBoardSlot0Key)"
    ));
    assert!(live.has("pub fn rows_scores(live: Live, handle: MainBoardHandle)"));
    assert!(
        live.has(
            "pub fn map_scores(live: Live, handle: MainBoardHandle) -> Option[View[Map[Bytes,"
        )
    );
    assert!(live.has(
        "pub fn get_scores(live: Live, handle: MainBoardHandle, key: place.MainBoardSlot1Key)"
    ));
    assert!(live.has("pub fn rows_counter(live: Live, handle: MainBoardHandle)"));
    assert!(live.has(
        "pub fn get_counter(live: Live, handle: MainBoardHandle, key: place.MainBoardSlot2Key)"
    ));
    assert!(live.has("pub fn write_note(mut live: Live,"));
    assert!(live.has("pub fn start_write_note(mut live: Live,"));
    assert!(live.has("pub fn settle_write_note(mut live: Live,"));
    assert!(live.has("pub fn decode_write_note_fate("));
    assert!(live.has("pub fn secret_ping(mut live: Live,"));
    assert!(live.has("pub fn extra_board(mut live: Live,"));
    assert!(live.has(
        "runner.live.transact_entry_meta(place.write_note_entry(), (Recovered : runner.Recovery))"
    ));
    assert!(live.has("runner.live.granted_entry_meta(place.secret_ping_entry())"));
    assert!(live.has(
        "runner.live.query_entry_meta(place.main_board_entry(), place.main_board_row_checks())"
    ));
    assert!(
        live.has("runner.live.event_entry_meta(place.updates_entry(), place.updates_row_checks())")
    );
    assert!(live.has("runner.live.compute_entry_meta(place.extra_board_entry())"));
    assert!(
        live.has(
            "runner.live.room_entry_meta(place.lounge_room_entry(), place.lounge_row_checks())"
        )
    );

    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("board-sdk");
    write_hirsel(&description, &out).unwrap();
    assert!(out.join("hirsel.hcfg").is_file());
    assert!(out.join("place.hirsel").is_file());
    assert!(out.join("live.hirsel").is_file());
    // Atomic republish overwrites cleanly, while invalid package names are refused.
    write_hirsel(&description, &out).unwrap();
    assert!(write_hirsel(&description, &dir.path().join("runner")).is_err());
}
