use super::{assert_envelope_law, assert_stream_law, hirsel_bin, run_isolated, stdout};
use hirsel_envelope::SCHEMA_VERSION;
use std::{fs, process::Command};

#[test]
fn s6_live_inventory_envelope_schema_law() {
    use hirsel_cli_args::COMMANDS;
    use serde_json::json;
    use std::collections::BTreeMap;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let catalog = assert_envelope_law(&run_isolated(root, &["help", "--json"]), 0, "help");
    let commands = catalog["result"]["commands"].as_array().unwrap();
    let by_name: BTreeMap<_, _> = commands
        .iter()
        .map(|doc| (doc["name"].as_str().unwrap(), doc))
        .collect();
    assert_eq!(commands.len(), by_name.len(), "duplicate catalog entries");
    assert_eq!(commands.len(), COMMANDS.len());
    let schema = hirsel_envelope::schema::envelope_schema();
    let defs = &catalog["result"]["defs"];
    assert_eq!(defs, &schema["$defs"]);

    for spec in COMMANDS {
        let name = spec.name;
        let entry = by_name[name];
        assert_eq!(entry, &hirsel_cli_args::describe(spec), "{name}");
        assert!(
            entry.get("$defs").is_none(),
            "{name}: inline shared definitions"
        );
        let contract = &entry["result"];
        assert_eq!(contract["exit_codes"], json!(spec.exits.codes()), "{name}");
        assert_eq!(
            contract["exit_forwarded"].as_bool(),
            spec.exits.forwards().then_some(true),
            "{name}"
        );
        if !entry["formats"]
            .as_array()
            .unwrap()
            .contains(&json!("json"))
        {
            continue;
        }

        let mut args: Vec<_> = name.split_whitespace().collect();
        args.extend(["--help", "--json"]);
        let mut help = assert_envelope_law(&run_isolated(root, &args), 0, "help");
        let help = help["result"].as_object_mut().unwrap();
        assert_eq!(help.remove("$defs").as_ref(), Some(defs), "{name}");
        assert_eq!(help, entry.as_object().unwrap(), "{name}");
        assert_eq!(contract["v"], SCHEMA_VERSION, "{name}");
        assert_eq!(
            contract["contract"],
            json!(hirsel_cli_args::default_contract(name)),
            "{name}"
        );
        assert_eq!(contract["envelope_ref"], "#/$defs/Envelope", "{name}");

        // Exercise the actual parser gate without starting a host or changing state.
        args.truncate(args.len() - 2);
        args.push("--not-an-option");
        if entry["options"].as_array().unwrap().iter().any(|option| {
            option["names"]
                .as_array()
                .unwrap()
                .contains(&json!("--json"))
        }) {
            args.push("--json");
        }
        let output = run_isolated(root, &args);
        assert!(output.stderr.is_empty(), "{name}: {output:?}");
        let refusal = match contract["type"].as_str() {
            Some("ndjson") => {
                assert_eq!(
                    contract["records"],
                    json!(["snapshot", "event", "gap", "refusal", "end"])
                );
                assert_eq!(contract["stream_ref"], "#/$defs/StreamRecord");
                assert_eq!(contract["refusal_ref"], "#/$defs/StreamRefusal");
                assert_stream_law(&output, 2, name)
            }
            Some("finite") => {
                assert_eq!(contract["refusal_ref"], "#/$defs/Refusal");
                assert_envelope_law(&output, 2, name)
            }
            other => panic!("{name}: unexpected JSON contract type {other:?}"),
        };
        assert_eq!(refusal["contract"], contract["contract"], "{name}");
        assert!(
            contract["exit_codes"]
                .as_array()
                .unwrap()
                .contains(&refusal["exit"]),
            "{name}"
        );
        assert!(refusal["result"].is_null(), "{name}: {refusal}");
    }
}

#[test]
fn s6_cache_verdict_and_custody_envelope_schema_law() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let key = "01".repeat(32);
    let verdict = |verb, options: &[&str], exit| {
        let mut args = vec![
            "cache",
            "verdict",
            verb,
            "--domain",
            "tool:law-v1",
            "--key",
            &key,
            "--test-cache",
            "passes",
            "--offline",
            "--json",
        ];
        args.extend_from_slice(options);
        assert_envelope_law(
            &run_isolated(root, &args),
            exit,
            &format!("cache verdict {verb}"),
        )
    };
    let miss = verdict("get", &[], 1);
    assert_eq!(miss["error"]["code"], "verdict_missing");
    assert_eq!(miss["result"]["hit"], false);
    let invalid = verdict("put", &["--outcome", "null"], 2);
    assert_eq!(invalid["contract"], "execute");
    assert_eq!(invalid["error"]["code"], "invalid_input");
    let put = verdict("put", &["--outcome", r#"{"Proved":{"axioms":[]}}"#], 0);
    assert_eq!(put["result"]["stored"], true);
    assert_eq!(put["contract"], "execute");
    assert_eq!(put["outcome"]["effect"], "committed");
    let hit = verdict("get", &[], 0);
    assert_eq!(hit["contract"], "read");
    assert_eq!(hit["result"]["hit"], true);
    assert_eq!(hit["result"]["outcome"], put["result"]["outcome"]);

    let key_file = root.join("recovery-key");
    fs::write(&key_file, [1; 32]).unwrap();
    let public = Command::new(hirsel_bin())
        .current_dir(root)
        .args(["secret", "recovery-public"])
        .stdin(fs::File::open(key_file).unwrap())
        .output()
        .unwrap();
    assert!(public.status.success(), "{public:?}");
    let init = run_isolated(
        root,
        &[
            "secret",
            "init",
            "--state",
            "custody",
            "--recovery-recipient",
            stdout(&public).trim(),
        ],
    );
    assert!(init.status.success(), "{init:?}");
    let custody = |verb, options: &[&str], exit| {
        let mut args = vec!["store", verb, "--custody", "custody", "--json"];
        args.extend_from_slice(options);
        let out = run_isolated(root, &args);
        assert!(out.stderr.is_empty(), "{out:?}");
        let reply = assert_envelope_law(&out, exit, &format!("store {verb}"));
        assert_eq!(reply["contract"], "execute");
        reply
    };
    let ids = ["--deployment", "example", "--tenant", "owner"];
    let created = custody("custody-init", &ids, 0);
    assert_eq!(created["result"]["epoch"], 1);
    assert_eq!(created["outcome"]["effect"], "committed");
    assert_eq!(
        custody("custody-init", &ids, 1)["error"]["code"],
        "conflict"
    );
    assert_eq!(
        custody("custody-recipient", &["--epoch", "1"], 1)["error"]["code"],
        "conflict"
    );
    let rotated = custody("custody-recipient", &[], 0);
    assert_eq!(rotated["result"]["epoch"], 2);
    assert_eq!(rotated["result"]["signer"], created["result"]["signer"]);
}
