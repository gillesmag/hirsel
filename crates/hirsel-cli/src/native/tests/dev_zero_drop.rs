use super::{
    PUBLIC, PackageLaw, fs,
    place_starter::{address, checked, input, start_dev, starter},
};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::Command,
    time::{Duration, Instant},
};

fn http_get(address: &str, path: &str) -> (String, Vec<u8>) {
    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        client,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut raw = Vec::new();
    client.read_to_end(&mut raw).unwrap();
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response separator");
    (
        String::from_utf8(raw[..sep].to_vec()).unwrap(),
        raw[sep + 4..].to_vec(),
    )
}

fn open_dev_events(address: &str) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "GET /__hirsel_dev/events HTTP/1.1\r\nHost: {address}\r\nAccept: text/event-stream\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        assert!(reader.read_line(&mut line).unwrap() > 0, "dev events EOF");
        if line == ": connected\n" {
            return reader;
        }
    }
}

fn next_dev_event(reader: &mut BufReader<TcpStream>, timeout: Duration) -> Option<(String, Value)> {
    reader.get_ref().set_read_timeout(Some(timeout)).unwrap();
    let deadline = Instant::now() + timeout;
    let mut event_name: Option<String> = None;
    let mut data_buf = String::new();
    let mut line = String::new();
    while Instant::now() < deadline {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {
                if line == "\n" || line == "\r\n" {
                    if let Some(name) = event_name.take() {
                        let parsed = serde_json::from_str(&data_buf).unwrap_or(Value::Null);
                        return Some((name, parsed));
                    }
                    data_buf.clear();
                } else if let Some(rest) = line.strip_prefix("event:") {
                    event_name = Some(rest.trim().to_owned());
                } else if let Some(rest) = line.strip_prefix("data:") {
                    if !data_buf.is_empty() {
                        data_buf.push('\n');
                    }
                    data_buf.push_str(rest.trim());
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return None;
            }
            Err(err) => panic!("reading dev event: {err}"),
        }
    }
    None
}

#[test]
fn dev_channel_css_error_overlay_loopback_token_and_no_reload() {
    let law = PackageLaw::new();
    let command = starter(&law);
    let css_path = law.path("app/web/dist/theme.css");
    fs::write(&css_path, "body { color: #111; }\n").unwrap();
    let main_path = law.path("app/main.hirsel");
    let routes = "    let assets =";
    let mapped = fs::read_to_string(&main_path).unwrap().replacen(
        routes,
        concat!(
            "    if path == b\"/theme.css\" {\n",
            "        return Some(std.wsock.Asset(name: \"theme.css\", content_type: \"text/css\"))\n",
            "    }\n    let assets =",
        ),
        1,
    );
    fs::write(&main_path, &mapped).unwrap();

    let mut dev_cmd = command("dev");
    dev_cmd.args(["--backend", "cranelift"]);
    let mut dev = start_dev(&law, dev_cmd, false);
    dev.wait_for("Sign in http://127.0.0.1:");
    let output = fs::read_to_string(&dev.output).unwrap();
    let public = address(&output, PUBLIC);

    // 1. Loopback HTML has the injected script and serves /__hirsel_dev/client.js.
    let (head, body) = http_get(public, "/");
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let html = String::from_utf8(body).unwrap();
    assert!(
        html.contains("<script src=\"/__hirsel_dev/client.js\"></script>"),
        "{html}"
    );
    let (script_head, script_body) = http_get(public, "/__hirsel_dev/client.js");
    assert!(script_head.starts_with("HTTP/1.1 200 "), "{script_head}");
    assert!(
        String::from_utf8(script_body)
            .unwrap()
            .contains("EventSource('/__hirsel_dev/events')")
    );

    // 2. Decisive law (CSS): a CSS edit sends `css` and does NOT send `reload`.
    let mut events = open_dev_events(public);
    fs::write(&css_path, "body { color: #222; }\n").unwrap();
    let (name, payload) = next_dev_event(&mut events, Duration::from_secs(5))
        .expect("CSS edit must emit a css event");
    assert_eq!(name, "css", "expected css, got {name}: {payload}");
    assert!(
        payload["paths"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str() == Some("/theme.css")),
        "{payload}"
    );
    if let Some((name, payload)) = next_dev_event(&mut events, Duration::from_millis(400)) {
        assert_ne!(name, "reload", "CSS edit must not emit reload: {payload}");
    }
    // The swap the event asks for fetches the new bytes from the serving generation.
    let (theme_head, theme) = http_get(public, "/theme.css");
    assert!(theme_head.starts_with("HTTP/1.1 200 "), "{theme_head}");
    assert_eq!(theme, b"body { color: #222; }\n");

    // 3. Compiler error sends `error` with location; fixing sends `activated`.
    let original_main = mapped;
    fs::write(&main_path, format!("{original_main}\nfn broken_syntax(\n")).unwrap();
    let (err_name, err_payload) = next_dev_event(&mut events, Duration::from_secs(300))
        .expect("broken edit must emit error event");
    assert_eq!(err_name, "error", "{err_payload}");
    assert!(err_payload["summary"].as_str().is_some(), "{err_payload}");
    assert!(err_payload["line"].as_u64().is_some(), "{err_payload}");

    fs::write(
        &main_path,
        original_main.replace("owner: \"local\"", "owner: \"fixed\""),
    )
    .unwrap();
    let (ok_name, ok_payload) = next_dev_event(&mut events, Duration::from_secs(300))
        .expect("fixed edit must emit activated event");
    assert_eq!(ok_name, "activated", "{ok_payload}");
    assert!(
        ok_payload["generation"].as_u64().unwrap() >= 2,
        "{ok_payload}"
    );

    // 4. Loopback dev token: app.js stores #dev-token in sessionStorage on 127.0.0.1
    // and auto-signs in on reload without the hash fragment.
    let sign_in_line = output
        .lines()
        .find(|line| line.starts_with("Sign in "))
        .expect("Sign in URL")
        .strip_prefix("Sign in ")
        .unwrap()
        .to_owned();
    let node = input("HIRSEL_PLACE_TEST_NODE");
    let check_script = r#"
import assert from 'node:assert/strict';
import {SourceTextModule} from 'node:vm';

const signInUrl = process.env.SIGN_IN_URL;
const origin = new URL(signInUrl).origin;
const storageMap = new Map();
globalThis.sessionStorage = {
  getItem: k => storageMap.has(k) ? storageMap.get(k) : null,
  setItem: (k, v) => storageMap.set(k, String(v)),
  removeItem: k => storageMap.delete(k),
};
globalThis.history = {
  replaceState(_s, _t, next) {
    globalThis.location = new URL(next, origin);
  },
};

// One fetch at a time: the Place admits a bounded number of connections, and
// unlike a browser, node's fetch pool has no per-host cap.
let fetched = Promise.resolve();
const fetchText = url => {
  const next = fetched.then(async () => {
    const res = await fetch(url);
    assert.equal(res.status, 200, url.href);
    return res.text();
  });
  fetched = next.catch(() => {});
  return next;
};

async function bootPage(urlStr) {
  const modules = new Map();
  const load = url => {
    const id = url.href;
    if (!modules.has(id)) {
      modules.set(id, fetchText(url).then(text => new SourceTextModule(text, {identifier: id})));
    }
    return modules.get(id);
  };
  const checks = new Set();
  const makeEl = () => ({
    children: [], hidden: false, value: '', disabled: false,
    set textContent(t) { this._t = t; for (const fn of checks) fn(); },
    get textContent() { return this._t ?? ''; },
    querySelector() { return this._btn ??= makeEl(); },
    replaceChildren(...c) { this.children = c; for (const fn of checks) fn(); },
    addEventListener(n, fn) { this[n] = fn; },
  });
  const ids = ['status', 'login', 'workspace', 'token', 'notes', 'notes-status', 'edit', 'number', 'note'];
  const dom = Object.fromEntries(ids.map(id => [id, makeEl()]));
  dom.workspace.hidden = true;
  dom.edit.querySelector('button').disabled = true;
  globalThis.document = {getElementById: id => dom[id], createElement: makeEl};
  globalThis.location = new URL(urlStr);

  const app = await load(new URL('/app.js', origin));
  await app.link((name, from) => load(new URL(name, from.identifier)));
  await app.evaluate();

  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('timed out waiting for sign-in: ' + dom.status.textContent)), 15000);
    const check = () => {
      if (dom.status.textContent === 'Signed in.' && dom.workspace.hidden === false) {
        clearTimeout(timer);
        checks.delete(check);
        resolve();
      }
    };
    checks.add(check);
    check();
  });
  return dom;
}

// First load with #dev-token signs in and stores the token in sessionStorage.
await bootPage(signInUrl);
assert.equal(globalThis.location.hash, '', 'hash fragment was stripped');
assert(storageMap.size === 1, 'dev token was persisted in sessionStorage');

// Simulated reload WITHOUT #dev-token auto-signs in from sessionStorage.
await bootPage(origin + '/');
process.exit(0);
"#;
    law.write("check_dev_token.mjs", check_script);
    checked(
        Command::new(&node)
            .args(["--experimental-vm-modules", "check_dev_token.mjs"])
            .env("SIGN_IN_URL", &sign_in_line)
            .current_dir(law.dir.path()),
    );
    drop(events);
    dev.stop();

    // 5. Decisive law (No injection with --no-reload): exact bytes equal index.html.
    let mut no_reload = command("dev");
    no_reload.args(["--backend", "cranelift", "--no-reload"]);
    let dev2 = start_dev(&law, no_reload, false);
    let output2 = fs::read_to_string(&dev2.output).unwrap();
    let public2 = address(&output2, PUBLIC);
    let expected_html = fs::read(law.path("app/web/dist/index.html")).unwrap();
    let (head2, body2) = http_get(public2, "/");
    assert!(head2.starts_with("HTTP/1.1 200 "), "{head2}");
    assert_eq!(
        body2, expected_html,
        "--no-reload must serve exact HTML bytes"
    );
    let (script_head2, _) = http_get(public2, "/__hirsel_dev/client.js");
    assert!(
        script_head2.starts_with("HTTP/1.1 404 "),
        "--no-reload must not expose /__hirsel_dev/client.js: {script_head2}"
    );
    dev2.stop();
}
