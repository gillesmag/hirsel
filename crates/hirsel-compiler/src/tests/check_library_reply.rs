use super::*;
use serde::de::{Deserializer, Visitor, value::Error};
use serde_json::Value;
use std::collections::BTreeSet;

#[test]
fn check_library_worker_reply_matches_strict_reader() {
    if let Some(reason) = host::missing_confinement() {
        assert!(
            std::env::var_os("HIRSEL_TEST_DELEGATED_CGROUP").is_none(),
            "{reason}"
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(
        real_worker_path(),
        dir.path().join("scratch"),
        Caps::HOST,
        1,
        0,
        u64::MAX,
    )
    .with_engine_free(engine_free_worker_path());
    let leaf = |name| {
        encode_c_v7(
            name,
            (1, 0, 0),
            "",
            &[],
            &[("leaf.hirsel", &["leaf"], b"pub fn one() -> u64 { 1 }\n")],
        )
    };
    let exact_name = "github.com/acme/wire_exact";
    let floor_name = "github.com/acme/wire_leaf";
    let (exact_root, exact_content) = leaf(exact_name);
    let (floor_root, floor_content) = leaf(floor_name);
    let (root, content) = encode_c_v7(
        "github.com/acme/wire",
        (1, 0, 0),
        "",
        &[
            ("exact", exact_name, 1, TestBinding::Exact(exact_root)),
            (
                "floor",
                floor_name,
                1,
                TestBinding::Floor {
                    tested: floor_root,
                    minor: 0,
                    patch: 0,
                },
            ),
            ("std", "std", 1, TestBinding::Toolchain),
        ],
        &[(
            "wire.hirsel",
            &["wire"],
            br#"//! Name resolution helpers.

/// Resolve a hostname.
pub fn resolve(n: Net) waits {
    let mut ips: List[Ip] = list.new()
    let _ = host.resolve(n, "example.test", mut ips, Never)
}

pub fn pure() -> u64 { 1 }
"#,
        )],
    );
    let checked = service
        .check_library(&CheckLibraryRequest {
            root,
            content: &content,
            closure: &[
                LibraryEntry {
                    root: exact_root,
                    content: &exact_content,
                },
                LibraryEntry {
                    root: floor_root,
                    content: &floor_content,
                },
            ],
            history: &[HistoryRow {
                origin: "https://registry.example".into(),
                identity: format!("{floor_name}@1"),
                version: "1.0.0".into(),
                root: floor_root,
            }],
        })
        .expect("the real worker reply must decode through the strict reader");
    assert!(matches!(
        checked.bindings.as_slice(),
        [
            CheckedBinding::Exact { .. },
            CheckedBinding::Floor { .. },
            CheckedBinding::Toolchain { .. }
        ]
    ));
    assert_eq!(checked.canonical_json_bytes().unwrap(), checked.facts_bytes);
    assert_eq!(
        checked.interface.modules[0].doc.as_deref(),
        Some("Name resolution helpers.")
    );
    assert_eq!(
        checked.interface.modules[0]
            .items
            .iter()
            .find(|item| item.name == "resolve")
            .and_then(|item| item.doc.as_deref()),
        Some("Resolve a hostname.")
    );
    assert_eq!(checked.authority.carried["wire/resolve"].takes, ["Net"]);
    let reached = &checked.authority.reached["wire/resolve"];
    assert_eq!(reached.kinds, ["Net"]);
    assert_eq!(reached.operations, BTreeSet::from(["host.resolve".into()]));

    let mut reply: Value = serde_json::from_slice(&checked.facts_bytes).unwrap();
    let interface = &reply["interface"];
    let module = &interface["modules"][0];
    let item = module["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "resolve")
        .unwrap();
    let authority = &reply["authority"];
    assert_fields::<CheckedLibrary>(&reply);
    assert_fields::<CheckedHeader>(&reply["header"]);
    assert_fields::<InterfaceV1>(interface);
    assert_fields::<InterfaceModule>(module);
    assert_fields::<InterfaceItem>(item);
    assert_fields::<AuthorityCard>(authority);
    assert_fields::<CarriedAuthority>(&authority["carried"]["wire/resolve"]);
    assert_fields::<ReachedAuthority>(&authority["reached"]["wire/resolve"]);

    let mut previous_layout = reply.clone();
    previous_layout["interface"]["modules"][0]
        .as_object_mut()
        .unwrap()
        .remove("doc")
        .unwrap();
    let error = serde_json::from_value::<CheckedLibrary>(previous_layout).unwrap_err();
    assert_eq!(error.to_string(), "missing field `doc`");

    reply["authority"]["reached"]["wire/resolve"]
        .as_object_mut()
        .unwrap()
        .remove("operations")
        .unwrap();
    let error = serde_json::from_value::<CheckedLibrary>(reply).unwrap_err();
    assert_eq!(error.to_string(), "missing field `operations`");
}

fn assert_fields<T: serde::de::DeserializeOwned>(writer: &Value) {
    let mut fields = &[][..];
    let _ = T::deserialize(ReaderFields(&mut fields));
    let reader: BTreeSet<_> = fields.iter().copied().collect();
    let writer: BTreeSet<_> = writer
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(reader, writer, "{}", std::any::type_name::<T>());
}

// Serde supplies the declared field names even for optional fields the reader
// would accept when absent. Compare them with the real worker output.
struct ReaderFields<'a>(&'a mut &'static [&'static str]);

impl<'de> Deserializer<'de> for ReaderFields<'_> {
    type Error = Error;

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        *self.0 = fields;
        self.deserialize_any(visitor)
    }

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(serde::de::Error::custom(
            "field name probe does not read values",
        ))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier ignored_any
    }
}

#[test]
fn check_library_worker_without_a_named_store_refuses_before_writing() {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let mut command = Command::new(engine_free_worker_path());
    if !host::without_new_privs(&mut command) {
        return;
    }
    let (root, content) = encode_c_v7(
        "github.com/acme/no_store",
        (1, 0, 0),
        "",
        &[],
        &[("leaf.hirsel", &["leaf"], b"pub fn one() -> u64 { 1 }\n")],
    );
    let mut request = Vec::new();
    check_library::wire::write_wire_request(
        &mut request,
        &CheckLibraryRequest {
            root,
            content: &content,
            closure: &[],
            history: &[],
        },
        CheckLibraryCaps::REGISTRY,
    )
    .unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut worker = command
        .arg(check_library::WORKER_ARG)
        .env_clear()
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    worker.stdin.take().unwrap().write_all(&request).unwrap();
    let reply = worker.wait_with_output().unwrap();
    let stderr = String::from_utf8(reply.stderr).unwrap();
    assert_eq!(reply.status.code(), Some(2), "{stderr}");
    assert!(reply.stdout.is_empty());
    assert_eq!(
        stderr.lines().last(),
        Some("check_library: unavailable: HIRSEL_CHECK_STORE must name an absolute directory")
    );
    assert_scratch_empty(cwd.path());
}
