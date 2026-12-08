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
    let routes = "    let files =";
    let mapped = fs::read_to_string(&main_path).unwrap().replacen(
        routes,
        concat!(
            "    if path == b\"/theme.css\" {\n",
            "        return Some(assets.SiteAsset(name: \"theme.css\", content_type: \"text/css\"))\n",
            "    }\n    let files =",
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

#[test]
fn dev_leaf_edit_and_signature_change_zero_drop_laws() {
    let law = PackageLaw::new();
    let command = starter(&law);
    let main_path = law.path("app/main.hirsel");
    let starter_src = fs::read_to_string(&main_path).unwrap();

    // Add a live Query (`greeting`) and a presence Room (`lobby`) to the starter Place.
    let register_anchor = "    runner.site_http(mut entries, respond_site)";
    assert_eq!(starter_src.matches(register_anchor).count(), 1);
    let extra_reg = concat!(
        "    runner.site_http(mut entries, respond_site)\n",
        "    runner.query(mut entries, code.describe(greeting), runner.slots(), 65536u64, runner.DEFAULT_STEPS)?\n",
        "    let cursor: std.codec.Codec[Cursor] = std.codec.of()\n",
        "    let ping: std.codec.Codec[Bytes] = std.codec.of_bytes()\n",
        "    runner.room(mut entries, code.describe(lobby), runner.slots(), cursor, ping, ",
        "runner.RoomBounds(peers: 4u32, spokes: 0u32, state: 64u32, message: 64u32), ",
        "65536u64, 1024u64, runner.DEFAULT_STEPS)?"
    );
    // A Room's roster lives in the session's relay grant.
    let session_anchor =
        "    let mut session = runner.wire_defaults(65536u64, std.http_origin.native_origin())\n";
    assert_eq!(starter_src.matches(session_anchor).count(), 1);
    let extra_defs = r#"
type Cursor: codec + send {
    x: u32,
    y: u32,
}

fn lobby(
    _tx: store.Tx,
    _tables: Tables,
    _caller: runner.Caller,
    take _arg: (),
) -> Result[runner.Answer[runner.Grant], Capacity] {
    Ok(runner.Answer(value: Join, covers: runner.covers()))
}

fn greeting(
    _tx: store.Tx,
    _tables: Tables,
    take _input: (),
) -> Result[runner.Answer[String], Capacity] {
    Ok(runner.Answer(value: "hello-v1", covers: runner.covers()))
}
"#;
    let v1_src = format!(
        "{}{extra_defs}",
        starter_src
            .replacen(register_anchor, extra_reg, 1)
            .replacen(
                session_anchor,
                &format!("{session_anchor}    session.n_relay = 262144u64\n"),
                1
            )
    );
    fs::write(&main_path, &v1_src).unwrap();

    let mut dev_cmd = command("dev");
    dev_cmd.args(["--backend", "cranelift"]);
    let mut dev = start_dev(&law, dev_cmd, false);
    dev.wait_for("Sign in http://127.0.0.1:");
    let output = fs::read_to_string(&dev.output).unwrap();
    let sign_in_url = output
        .lines()
        .find(|line| line.starts_with("Sign in "))
        .expect("Sign in URL")
        .strip_prefix("Sign in ")
        .unwrap()
        .to_owned();

    let node_script = r#"
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const signInUrl = new URL(process.env.SIGN_IN_URL);
const token = new URLSearchParams(signInUrl.hash.slice(1)).get('dev-token');
const mainPath = process.env.MAIN_PATH;
const origin = signInUrl.origin;
globalThis.location = new URL(origin);

const {openPlace} = await import('./app/web/dist/sdk/main/place.js');
const {MemoryStorage} = await import('./app/web/dist/sdk/client/memory.js');
const {Frame} = await import('./app/web/dist/sdk/client/protocol/frame.js');

// Subscribe to /__hirsel_dev/events over HTTP fetch streaming.
const devEvents = [];
const sseAbort = new AbortController();
const sseReady = new Promise((resolve, reject) => {
  (async () => {
    const res = await fetch(origin + '/__hirsel_dev/events', {signal: sseAbort.signal});
    assert.equal(res.status, 200);
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    let resolved = false;
    while (true) {
      const {done, value} = await reader.read();
      if (done) break;
      buf += dec.decode(value, {stream: true});
      let idx;
      while ((idx = buf.indexOf('\n\n')) >= 0) {
        const block = buf.slice(0, idx);
        buf = buf.slice(idx + 2);
        if (!resolved && block.includes(': connected')) {
          resolved = true;
          resolve();
          continue;
        }
        let name = null;
        let data = '';
        for (const line of block.split('\n')) {
          if (line.startsWith('event:')) name = line.slice(6).trim();
          else if (line.startsWith('data:')) data += line.slice(5).trim();
        }
        if (name) devEvents.push({event: name, data: JSON.parse(data || '{}')});
      }
    }
  })().catch(err => { if (err.name !== 'AbortError') reject(err); });
});
await sseReady;

let socketOpens = 0;
let socketCloses = 0;
let resetFrames = 0;
class ObservedSocket extends WebSocket {
  constructor(endpoint, protocols) {
    super(endpoint, protocols);
    socketOpens += 1;
    this.addEventListener('close', () => { socketCloses += 1; });
    this.addEventListener('message', ({data}) => {
      const frame = Frame.decode(new Uint8Array(data));
      if (frame.tag === 'Reset') resetFrames += 1;
    });
  }
}

const place = await openPlace('/hirsel', {
  profile: 'dev',
  storage: new MemoryStorage(),
  crashDurable: false,
  credential: async () => new TextEncoder().encode(token),
  socket: (endpoint, protocols) => new ObservedSocket(endpoint, protocols),
});

// An edit waits for a build, which a loaded test host may take minutes over.
const waitFor = async (pred, label, timeoutMs = 300000) => {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (pred()) return;
    await new Promise(r => setTimeout(r, 10));
  }
  throw new Error('timed out waiting for: ' + label);
};

try {
  await place.whenReady();
  const greeting = place.subscribeDecoded.modules.main.entries.greeting(undefined);
  const room = place.room.modules.main.entries.lobby(undefined, {});
  await waitFor(() => greeting.value().tag === 'Ready', 'initial greeting');
  assert.equal(greeting.value().value, 'hello-v1');
  await waitFor(() => room.self !== undefined && room.peers().size === 1, 'initial room seat');
  room.set({x: 7, y: 9});
  await waitFor(
    () => room.peers().get(room.self)?.state?.x === 7 && room.peers().get(room.self)?.state?.y === 9,
    'initial room presence state',
  );
  assert.equal(socketOpens, 1);

  // 1. Leaf edit: a Query body edit reaches the open socket (save -> delivery latency).
  const v1 = readFileSync(mainPath, 'utf8');
  const editStart = performance.now();
  writeFileSync(mainPath, v1.replace('"hello-v1"', '"hello-v2"'));
  await waitFor(
    () => greeting.value().tag === 'Ready' && greeting.value().value === 'hello-v2',
    'leaf edit updated greeting on same WS',
  );
  const leafLatencyMs = Math.round(performance.now() - editStart);
  console.log(`LEAF_EDIT_LATENCY_MS=${leafLatencyMs}`);

  // No reconnect, no Reset, and the Room keeps its presence count and state.
  assert.equal(socketOpens, 1, 'leaf edit must not open a second WS');
  assert.equal(socketCloses, 0, 'leaf edit must not close WS');
  assert.equal(resetFrames, 0, 'leaf edit must not send Reset');
  assert.equal(room.peers().size, 1, 'Room presence count unchanged');
  assert.deepEqual(room.peers().get(room.self)?.state, {x: 7, y: 9});

  await waitFor(
    () => devEvents.some(e => e.event === 'activated' && e.data.generation >= 2),
    'dev channel activated event after leaf edit',
  );
  assert(
    !devEvents.some(e => e.event === 'schema-changed' || e.event === 'reload'),
    'compatible leaf edit must not emit schema-changed or reload: ' + JSON.stringify(devEvents),
  );

  // 2. Signature change: greeting's result type String -> u32 changes its result_fp.
  const v3 = v1
    .replace('Result[runner.Answer[String], Capacity]', 'Result[runner.Answer[u32], Capacity]')
    .replace('value: "hello-v1"', 'value: 42u32');
  const eventsBefore = devEvents.length;
  writeFileSync(mainPath, v3);

  await waitFor(
    () => {
      const slice = devEvents.slice(eventsBefore);
      const sc = slice.findIndex(e => e.event === 'schema-changed');
      const rl = slice.findIndex(e => e.event === 'reload');
      return sc >= 0 && rl > sc;
    },
    'schema-changed followed by reload on dev channel',
  );
  // Broken greeting sub ends cleanly (Gone) without sending incompatible codec bytes.
  await waitFor(() => greeting.value().tag === 'Ended', 'incompatible greeting sub ended');
  // The rejoin restores the Room seat and presence state.
  await waitFor(
    () =>
      room.self !== undefined &&
      room.peers().size === 1 &&
      room.peers().get(room.self)?.state?.x === 7 &&
      room.peers().get(room.self)?.state?.y === 9,
    'Room seat and presence restored after signature-change rejoin',
  );
  assert.equal(socketOpens, 1, 'proxy rejoin kept client WS open without reconnect');
} finally {
  sseAbort.abort();
  await place.close();
}
process.exit(0);
"#;
    law.write("check_zero_drop.mjs", node_script);
    let node = input("HIRSEL_PLACE_TEST_NODE");
    checked(
        Command::new(&node)
            .arg("check_zero_drop.mjs")
            .env("SIGN_IN_URL", &sign_in_url)
            .env("MAIN_PATH", &main_path)
            .current_dir(law.dir.path()),
    );
    dev.stop();
}
