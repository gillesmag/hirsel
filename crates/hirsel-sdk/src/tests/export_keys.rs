use super::*;

#[test]
fn sdk_export_keys_separate_entries_from_child_modules() {
    let mut d = Describe {
        digest: vec![1],
        target: "t".into(),
        n_place: 16,
        revision: vec![],
        exported: namespace_entries(),
        tables: vec![],
        bindings: vec![],
        hooks: vec![],
        host_entries: vec![],
        sizing: None,
    };
    let node = tool("HIRSEL_SDK_NODE").unwrap_or_else(|| "node".into());
    for format in [TsOutput::Packaged, TsOutput::BrowserOnly] {
        let output = tempfile::tempdir().unwrap();
        let place = output.path().join("place");
        let frame = include_bytes!("../../../../core/programs/runner/frame-schema.bin");
        write_with_frame_as(&d, frame, &place, format).unwrap();
        assert!(std::process::Command::new(&node).current_dir(&place).args([
            "--experimental-default-type=module", "--input-type=module", "-e",
            r#"
import assert from 'node:assert/strict';
import {bind, stub, want} from './entries.js';
const {call, subscribe, subscribeDecoded, room} = bind({call: (id, frame, decode) => {
  assert.equal(id.args_fp, 0xffffffffffffffffn);
  assert.equal(id.result_fp, 7n);
  assert.equal(id.recovery.tag, 'None');
  return [want.indexOf(id), decode(frame)];
}});
const a = call.modules.a;
assert.deepEqual(a.modules.b.entries.c(123n), [0, 123n]);
assert.deepEqual(a.entries.b(321n), [1, 321n]);
assert.deepEqual(call.modules['a.b'].entries.c(42n), [2, 42n]);
assert.deepEqual(call.modules.entries.modules.modules.entries.constructor(9n), [3, 9n]);
assert.deepEqual(call.modules.__proto__.entries['a/b%%2E'](7n), [4, 7n]);
assert.deepEqual(stub.map(row => row.key), ['a.b/c', 'a/b', 'a%2Eb/c', 'entries.modules/constructor', '__proto__/a%2Fb%25%252E']);
for (const node of [call, a, a.modules.b, subscribe, subscribeDecoded, room]) {
  for (const dictionary of [node, node.modules, node.entries]) assert.equal(Object.getPrototypeOf(dictionary), null);
}
"#,
        ]).status().unwrap().success());
    }
    for (identity, expected) in [
        ("app@1/x/%74oggle(take u64)->u64", "x/toggle"),
        (
            "runner@1/runner_launch/echo(take u64)->u64",
            "runner_launch/echo",
        ),
        ("app@1/main/pick[u64]{plain[u64]}($0,$0)->$0", "main/pick"),
        (
            "app@1/main/swap[u64,core@1/core/Text]{send[u64]}(take($0,$1))->($1,$0)",
            "main/swap",
        ),
        ("app@1/main/a%5Bb(u64)->u64", "main/a[b"),
        ("app@1/a%2Eb/a%2Fb%252E(u64)->u64", "a%2Eb/a%2Fb%252E"),
    ] {
        let key = ExportKey::from_identity(format!("\x03{identity}").as_bytes()).unwrap();
        assert_eq!(key.to_string(), expected);
        assert_eq!(expected.parse::<ExportKey>().unwrap(), key);
    }
    for malformed in [
        "a.b", "/b", "a./b", "a/", "a/b/c", "a/b.c", "a/%2e", "a/%+1",
    ] {
        assert!(
            malformed.parse::<ExportKey>().is_err(),
            "accepted {malformed}"
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("absent");
    // A different role and a different full identity still occupy the same logical pair.
    let mut duplicate = exported("a", "%62", EntryKind::Granted, &scalar(6), &scalar(6), None);
    duplicate.identity = b"\x03app@1/a/%62[u32]{plain[u32]}($0)->$0".to_vec();
    d.exported.push(duplicate);
    let error = write(&d, &out).unwrap_err().to_string();
    assert!(error.starts_with("DuplicateStubName("), "{error}");
    assert!(error.contains("app@1/a/b(take u64)->u64"), "{error}");
    assert!(
        error.contains("app@1/a/%62[u32]{plain[u32]}($0)->$0"),
        "{error}"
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
