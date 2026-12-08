use super::super::documents::{Document, Text};
use super::super::snapshot::EditorSnapshot;
use super::super::workspace::EditorInputs;
use super::super::{Phase, Query, QueryKind, State};
use super::{Client, cli, driver, file_uri, point, write};
use hirsel_core_syntax::ParseMode;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

#[test]
fn stdio_formatting_preserves_untouched_lines_and_uses_negotiated_positions() {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    for (name, source, punctuation) in [
        (
            "text.hirsel",
            "fn text() -> bool { \"😀\" == \"other\" }\n\nfn other() {}\n",
            " ==",
        ),
        ("text.hcfg", "user_v1.Config(name: \"😀\", value: 1)\n", ","),
    ] {
        let path = root.join(name);
        write(&path, source);
        cli(&driver, &root, &path, &["fmt"], 0);
        let canonical = fs::read_to_string(&path).unwrap();
        let line = canonical
            .lines()
            .position(|line| line.contains('😀'))
            .unwrap();
        let original_line = canonical.lines().nth(line).unwrap();
        let emoji = original_line.find('😀').unwrap();
        let mark = emoji + original_line[emoji..].find(punctuation).unwrap();
        let original = canonical.replacen(
            original_line,
            &format!("{}  {}", &original_line[..mark], &original_line[mark..]),
            1,
        );
        let original = format!("{}\r\n", original.strip_suffix('\n').unwrap());
        let edited_line = original.lines().nth(line).unwrap();
        let final_line = original.lines().count() - 1;
        let final_text = original.lines().last().unwrap();
        for encoding in ["utf-8", "utf-16"] {
            let mut client = Client::start(&driver, &root, &root.join("cache"));
            client.request(
                1,
                "initialize",
                json!({"capabilities": {"general": {"positionEncodings": [encoding]}}}),
            );
            assert_eq!(
                client.response(1)["result"]["capabilities"]["positionEncoding"],
                encoding
            );
            client.open(&path, &original);
            let params = json!({"textDocument": {"uri": file_uri(&path)}});
            client.request(2, "textDocument/formatting", params.clone());
            let edits = client.response(2)["result"].clone();
            let whitespace_start = mark + usize::from(punctuation.starts_with(' '));
            assert_eq!(
                edits,
                json!([
                    {
                        "range": {
                            "start": point(edited_line, whitespace_start, line, encoding),
                            "end": point(edited_line, whitespace_start + 2, line, encoding),
                        },
                        "newText": "",
                    },
                    {
                        "range": {
                            "start": point(final_text, final_text.len(), final_line, encoding),
                            "end": {"line": final_line + 1, "character": 0},
                        },
                        "newText": "\n",
                    },
                ])
            );
            let edited = apply_edits(&original, &edits, encoding);
            assert_eq!(edited, canonical);
            client.change(&path, 2, json!([{"text": edited}]));
            client.request(3, "textDocument/formatting", params);
            assert_eq!(client.response(3)["result"], json!([]));
            client.shutdown(4);
        }
        assert_eq!(fs::read_to_string(path).unwrap(), canonical);
    }
}

#[test]
fn stdio_range_formatting_edits_only_the_enclosing_group() {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = root.join("range.hirsel");
    let first = "fn first(  ) -> u64 { 1u64 }";
    let second = "fn second(  ) -> u64 { 2u64 }";
    let source = format!("{first}\n\n{second}\n");
    write(&path, &source);
    cli(&driver, &root, &path, &["fmt"], 0);
    let canonical = fs::read_to_string(&path).unwrap();
    let (first_canonical, second_canonical) = canonical.split_once("\n\n").unwrap();
    assert!(second_canonical.contains("fn second"), "{canonical}");
    assert!(canonical != source, "{canonical}");
    for encoding in ["utf-8", "utf-16"] {
        let mut client = Client::start(&driver, &root, &root.join("cache"));
        client.request(
            1,
            "initialize",
            json!({"capabilities": {"general": {"positionEncodings": [encoding]}}}),
        );
        assert_eq!(
            client.response(1)["result"]["capabilities"]["documentRangeFormattingProvider"],
            true
        );
        client.open(&path, &source);
        let request = |text: &str| {
            let line = text.lines().next().unwrap();
            json!({
                "textDocument": {"uri": file_uri(&path)},
                "range": {
                    "start": {"line": 0, "character": 0},
                    "end": point(line, line.len(), 0, encoding),
                },
            })
        };
        client.request(2, "textDocument/rangeFormatting", request(&source));
        let edits = client.response(2)["result"].clone();
        let edited = apply_edits(&source, &edits, encoding);
        assert_eq!(edited, format!("{first_canonical}\n\n{second}\n"));
        // The second declaration keeps its authored bytes.
        assert!(edited.ends_with(&format!("\n\n{second}\n")), "{edited}");
        client.change(&path, 2, json!([{"text": edited}]));
        client.request(3, "textDocument/rangeFormatting", request(&edited));
        assert_eq!(client.response(3)["result"], json!([]));
        client.request(
            4,
            "textDocument/formatting",
            json!({
                "textDocument": {"uri": file_uri(&path)},
            }),
        );
        let whole = apply_edits(&edited, &client.response(4)["result"], encoding);
        assert_eq!(whole, canonical);
        client.shutdown(5);
    }
    assert_eq!(fs::read_to_string(path).unwrap(), canonical);
}

#[test]
fn stdio_range_formatting_uses_authored_indent_and_suffix() {
    let driver = driver();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let suffix = format!("  // {}", "suffix ".repeat(15).trim_end());
    for (name, head, group, expected_group, tail) in [
        (
            "nested.hirsel",
            "fn f() {\n      ",
            "call(  \"x\"  )",
            "call(\n          \"x\",\n      )",
            "\n  other(  )\n}\n",
        ),
        (
            "nested.hcfg",
            "user_v1.Config(\n      name: ",
            "[  \"x\"  ],",
            "[\n          \"x\",\n      ],",
            "\n  value:  1\n)\n",
        ),
    ] {
        let path = root.join(name);
        let source = format!("{head}{group}{suffix}{tail}");
        let expected = format!("{head}{expected_group}{suffix}{tail}");
        let request = |text: &str| {
            let (line, content) = text
                .lines()
                .enumerate()
                .find(|(_, line)| line.contains("\"x\""))
                .unwrap();
            let start = content.find("\"x\"").unwrap();
            json!({
                "textDocument": {"uri": file_uri(&path)},
                "range": {
                    "start": point(content, start, line, "utf-16"),
                    "end": point(content, start + 3, line, "utf-16"),
                },
            })
        };
        let mut client = Client::start(&driver, &root, &root.join("cache"));
        client.request(1, "initialize", json!({}));
        assert_eq!(
            client.response(1)["result"]["capabilities"]["documentRangeFormattingProvider"],
            true
        );
        client.open(&path, &source);
        client.request(2, "textDocument/rangeFormatting", request(&source));
        let answer = client.response(2);
        let edited = apply_edits(&source, &answer["result"], "utf-16");
        assert_eq!(edited, expected, "{name}: {answer}");
        client.change(&path, 2, json!([{"text": edited}]));
        client.request(3, "textDocument/rangeFormatting", request(&edited));
        assert_eq!(client.response(3)["result"], json!([]));
        client.shutdown(4);
    }
}

#[test]
fn formatting_refuses_stale_generations_and_immutable_paths() {
    let range = || {
        QueryKind::RangeFormat(
            serde_json::from_value(json!({
                "start": {"line": 0, "character": 0},
                "end": {"line": 0, "character": 100},
            }))
            .unwrap(),
        )
    };
    for (name, mode, source) in [
        (
            "sample.hirsel",
            ParseMode::Source,
            "fn f(  ) -> u64 { 1u64 }\n",
        ),
        ("sample.hcfg", ParseMode::Data, "user_v1.Config(  )\n"),
    ] {
        let path = Path::new("/nonexistent").join(name);
        for immutable in [false, true] {
            let state = state(&path, source, mode, immutable);
            for kind in [QueryKind::Format, range()] {
                let answer = state.answer(query(&state, &path, kind));
                if immutable {
                    assert_eq!(answer["result"], json!([]), "{name}: {answer}");
                    assert!(answer.get("error").is_none(), "{name}: {answer}");
                } else {
                    assert!(
                        !answer["result"].as_array().unwrap().is_empty(),
                        "{name}: {answer}"
                    );
                }
            }
        }
        let mut state = state(&path, source, mode, false);
        let queries = [QueryKind::Format, range()].map(|kind| query(&state, &path, kind));
        state.invalidate();
        for query in queries {
            let answer = state.answer(query);
            assert_eq!(answer["error"]["code"], -32801, "{name}: {answer}");
        }
    }
}

fn state(path: &Path, source: &str, mode: ParseMode, immutable: bool) -> State {
    let mut inputs = EditorInputs::default();
    inputs.generation = 1;
    inputs.overlay.insert(
        path.to_owned(),
        Document::open(file_uri(path), 1, source.to_owned()),
    );
    let mut snapshot = EditorSnapshot::open_documents(inputs.clone());
    snapshot.origins.insert(
        path.to_owned(),
        Text::new(source.as_bytes().to_vec().into()),
    );
    snapshot.modes.insert(path.to_owned(), mode);
    if immutable {
        snapshot.immutable.insert(path.to_owned());
    }
    let mut state = State::default();
    state.phase = Phase::Running;
    state.inputs = inputs;
    state.snapshot = Some(snapshot);
    state
}

fn query(state: &State, path: &Path, kind: QueryKind) -> Query {
    Query {
        id: json!(7),
        generation: state.snapshot.as_ref().unwrap().inputs.generation,
        path: path.to_owned(),
        kind,
    }
}

pub(super) fn apply_edits(original: &str, edits: &Value, encoding: &str) -> String {
    let offset = |position: &Value| {
        let line = position["line"].as_u64().unwrap() as usize;
        let character = position["character"].as_u64().unwrap() as usize;
        let start = if line == 0 {
            0
        } else {
            original.match_indices('\n').nth(line - 1).unwrap().0 + 1
        };
        let tail = &original[start..];
        let text = tail.split(['\r', '\n']).next().unwrap();
        let within_line = (0..=text.len())
            .filter(|&offset| text.is_char_boundary(offset))
            .find(|&offset| {
                if encoding == "utf-8" {
                    offset == character
                } else {
                    text[..offset].encode_utf16().count() == character
                }
            })
            .unwrap();
        start + within_line
    };
    let mut result = String::new();
    let mut previous_end = 0;
    for edit in edits.as_array().unwrap() {
        let start = offset(&edit["range"]["start"]);
        let end = offset(&edit["range"]["end"]);
        assert!(previous_end <= start && start <= end, "{edits}");
        result.push_str(&original[previous_end..start]);
        result.push_str(edit["newText"].as_str().unwrap());
        previous_end = end;
    }
    result.push_str(&original[previous_end..]);
    result
}
