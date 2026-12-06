//! `hirsel mcp`: Drive a running Place from an agent over MCP on stdio.
//!
//! The command is one Drive session with its own credential. Compute entries
//! and transact or granted entries named by `--allow` become tools. Query
//! entries become resources, with change notices for subscribed URIs. Every
//! call and read opens its own Place session through the `hirsel call`
//! client. The specification is docs/spec/cli.md, "Driving a Place from an
//! agent".
use super::catalog::Kind;
use super::query::Query;
use super::session::{Cancel, EntryRequest, call};
use super::*;
use hirsel_cli_args::{McpOption, Request};
use std::collections::{BTreeSet, HashMap};
use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::thread;

mod schema;

/// Session revisions this server negotiates, newest first.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const URI_PREFIX: &str = "hirsel://place/";
const GUIDANCE: &str = "The Place may or may not have applied this call. Read the Place's state before deciding whether to call again.";

pub(crate) fn run(request: Request<McpOption>) -> Result<i32, Error> {
    let mut url = None;
    let mut credential_env = None;
    let mut allowed = BTreeSet::new();
    for option in request.options {
        match option {
            McpOption::Url(value) => url = Some(value),
            McpOption::CredentialEnv(value) => credential_env = Some(value),
            McpOption::DriveAllow(value) => {
                allowed.insert(value);
            }
        }
    }
    let url = Url::parse(&url.ok_or("mcp requires --url with a ws:// or wss:// Place address")?)?;
    let credential =
        super::credential(&credential_env.ok_or("mcp requires --credential-env VAR")?)?;
    let timeout = Duration::from_millis(settings::CALL_TIMEOUT_MS);
    let catalog = Catalog::fetch(&url, timeout)?;
    let drive = Drive::new(catalog, url, credential, timeout, &allowed)?;
    drive.serve(std::io::stdin().lock())
}

/// One exposed entry.
struct Exposed<'a> {
    name: String,
    entry: &'a Entry,
}

struct Drive {
    catalog: Catalog,
    url: Url,
    frame: Schema,
    credential: Vec<u8>,
    timeout: Duration,
    tools: Vec<usize>,
    resources: Vec<usize>,
}

impl Drive {
    fn new(
        catalog: Catalog,
        url: Url,
        credential: Vec<u8>,
        timeout: Duration,
        allowed: &BTreeSet<String>,
    ) -> Result<Self, Error> {
        let mut tools = Vec::new();
        let mut resources = Vec::new();
        let mut names = BTreeSet::new();
        let mut unmatched = allowed.clone();
        for (index, entry) in catalog.entries.iter().enumerate() {
            let path = entry.path();
            let mutation = matches!(entry.kind, Kind::Transact | Kind::Granted);
            if mutation && !unmatched.remove(&path) {
                continue;
            }
            match entry.kind {
                Kind::Compute | Kind::Transact | Kind::Granted => {
                    if !names.insert(tool_name(entry)) {
                        return Err(format!(
                            "two entries share the tool name `{}`",
                            tool_name(entry)
                        )
                        .into());
                    }
                    tools.push(index);
                }
                Kind::Query => resources.push(index),
                Kind::Room | Kind::Event => {}
            }
        }
        if let Some(path) = unmatched.into_iter().next() {
            return Err(
                format!("--allow {path} names no transact or granted entry of the Place").into(),
            );
        }
        Ok(Self {
            catalog,
            url,
            frame: Schema::read(hirsel_bundled::FRAME_SCHEMA)?,
            credential,
            timeout,
            tools,
            resources,
        })
    }

    fn request<'a>(&'a self, entry: &'a Entry, cancel: &Cancel) -> EntryRequest<'a> {
        EntryRequest {
            url: &self.url,
            frame: &self.frame,
            launch: &self.catalog.launch,
            entry,
            timeout: self.timeout,
            credential: Some(&self.credential),
            cancel: Some(cancel.clone()),
        }
    }

    fn tools(&self) -> impl Iterator<Item = Exposed<'_>> {
        self.tools.iter().map(|&i| {
            let entry = &self.catalog.entries[i];
            Exposed {
                name: tool_name(entry),
                entry,
            }
        })
    }

    fn resources(&self) -> impl Iterator<Item = Exposed<'_>> {
        self.resources.iter().map(|&i| {
            let entry = &self.catalog.entries[i];
            Exposed {
                name: entry.path(),
                entry,
            }
        })
    }

    fn serve(&self, input: impl BufRead) -> Result<i32, Error> {
        let out = Output::default();
        let calls: Mutex<HashMap<String, Cancel>> = Mutex::default();
        let watches: Mutex<HashMap<String, Cancel>> = Mutex::default();
        thread::scope(|scope| -> Result<i32, Error> {
            for line in input.lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let message: Value = match serde_json::from_str(&line) {
                    Ok(message) => message,
                    Err(error) => {
                        out.error(&Value::Null, -32700, &error.to_string());
                        continue;
                    }
                };
                let id = message.get("id").cloned();
                let method = message["method"].as_str().unwrap_or_default();
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                let Some(id) = id else {
                    if method == "notifications/cancelled" {
                        let key = params["requestId"].to_string();
                        if let Some(cancel) = lock(&calls).remove(&key) {
                            cancel.cancel();
                        }
                    }
                    continue;
                };
                match method {
                    "initialize" => {
                        let asked = params["protocolVersion"].as_str().unwrap_or_default();
                        let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
                        out.result(&id, json!({
                            "protocolVersion": version,
                            "capabilities": {"tools": {}, "resources": {"subscribe": true}},
                            "serverInfo": {"name": "hirsel-drive", "version": env!("CARGO_PKG_VERSION")},
                        }));
                    }
                    "ping" => out.result(&id, json!({})),
                    "tools/list" => match self.tool_list() {
                        Ok(tools) => out.result(&id, json!({"tools": tools})),
                        Err(error) => out.error(&id, -32603, &error.to_string()),
                    },
                    "resources/list" => out.result(&id, json!({"resources": self.resources()
                        .filter(|r| unit_args(r.entry))
                        .map(|r| json!({"uri": resource_uri(r.entry), "name": r.name, "mimeType": "application/json"}))
                        .collect::<Vec<_>>()})),
                    "resources/templates/list" => out.result(&id, json!({"resourceTemplates": self.resources()
                        .filter(|r| !unit_args(r.entry))
                        .map(|r| json!({"uriTemplate": format!("{}{{?args}}", resource_uri(r.entry)), "name": r.name, "mimeType": "application/json"}))
                        .collect::<Vec<_>>()})),
                    "tools/call" => {
                        let cancel = Cancel::default();
                        let key = id.to_string();
                        lock(&calls).insert(key.clone(), cancel.clone());
                        let (out, calls) = (&out, &calls);
                        scope.spawn(move || {
                            let reply = self.call(&params, &cancel);
                            // A cancelled request receives no response.
                            if lock(calls).remove(&key).is_some() {
                                match reply {
                                    Ok(result) => out.result(&id, result),
                                    Err(error) => out.error(&id, -32602, &error.to_string()),
                                }
                            }
                        });
                    }
                    "resources/read" => {
                        let (out, cancel) = (&out, Cancel::default());
                        scope.spawn(move || match self.read(&params, &cancel) {
                            Ok(result) => out.result(&id, result),
                            Err((code, message, data)) => out.error_data(&id, code, &message, data),
                        });
                    }
                    "resources/subscribe" => {
                        let uri = params["uri"].as_str().unwrap_or_default().to_owned();
                        let cancel = Cancel::default();
                        if let Some(old) = lock(&watches).insert(uri.clone(), cancel.clone()) {
                            old.cancel();
                        }
                        let (out, watches) = (&out, &watches);
                        scope.spawn(move || {
                            let watching = self.watch(&uri, &cancel, out, &id);
                            if let Err((code, message, data)) = watching {
                                out.error_data(&id, code, &message, data);
                            }
                            let mut watches = lock(watches);
                            if watches.get(&uri).is_some_and(|c| Arc::ptr_eq(&c.0, &cancel.0)) {
                                watches.remove(&uri);
                            }
                        });
                    }
                    "resources/unsubscribe" => {
                        let uri = params["uri"].as_str().unwrap_or_default();
                        if let Some(cancel) = lock(&watches).remove(uri) {
                            cancel.cancel();
                        }
                        out.result(&id, json!({}));
                    }
                    _ => out.error(&id, -32601, &format!("method `{method}` is not supported")),
                }
            }
            // The client closed stdin: end every open Place session.
            for (_, cancel) in lock(&calls).drain() {
                cancel.cancel();
            }
            for (_, cancel) in lock(&watches).drain() {
                cancel.cancel();
            }
            Ok(0)
        })
    }

    fn tool_list(&self) -> Result<Vec<Value>, Error> {
        self.tools()
            .map(|tool| {
                Ok(json!({
                    "name": tool.name,
                    "description": format!("{} {} -> {}", tool.entry.kind.name(), tool.entry.path(), result_types(tool.entry).0),
                    "inputSchema": schema::input(&tool.entry.args)?,
                }))
            })
            .collect()
    }

    /// Call a tool once. Errors before sending are tool errors; the Fate is the result.
    fn call(&self, params: &Value, cancel: &Cancel) -> Result<Value, Error> {
        let name = params["name"].as_str().ok_or("tools/call has no name")?;
        let Some(tool) = self.tools().find(|tool| tool.name == name) else {
            return Err(format!("unknown tool `{name}`").into());
        };
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let argument = match schema::arguments(&tool.entry.args, arguments) {
            Ok(argument) => argument,
            Err(error) => {
                return Ok(tool_error(
                    json!({"tag": "Invalid", "reason": error.to_string()}),
                ));
            }
        };
        let mut fate = match call(self.request(tool.entry, cancel), &argument, None) {
            Ok(outcome) => decode_outcome(&tool.entry.result, outcome)?,
            Err(error) => {
                return Ok(tool_error(
                    json!({"tag": "NotSent", "reason": error.to_string()}),
                ));
            }
        };
        if matches!(fate["tag"].as_str(), Some("InDoubt" | "LocallyUnknown")) {
            fate["guidance"] = json!(GUIDANCE);
        }
        Ok(if fate["tag"] == "Returned" {
            tool_result(fate, false)
        } else {
            tool_error(fate)
        })
    }

    fn resource(&self, uri: &str) -> Result<(&Entry, Vec<u8>), ReadError> {
        let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
        let entry = path
            .strip_prefix(URI_PREFIX)
            .and_then(|path| self.resources().find(|r| r.name == path))
            .map(|r| r.entry)
            .ok_or_else(|| (-32002, format!("resource `{uri}` is not served"), None))?;
        let args = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("args="))
            .map(percent_decode)
            .transpose()
            .map_err(|error| (-32602, error, None))?;
        let value = match args {
            Some(text) => serde_json::from_str(&text)
                .map_err(|e| (-32602, format!("resource args: {e}"), None))?,
            None if unit_args(entry) => Value::Null,
            None => return Err((-32602, "this resource requires ?args=JSON".into(), None)),
        };
        let argument = encode(&entry.args, &value)
            .map_err(|e| (-32602, format!("resource args: {e}"), None))?;
        Ok((entry, argument))
    }

    /// Read the complete image once. A terminal Fate is an error with the Fate as data.
    fn read(&self, params: &Value, cancel: &Cancel) -> Result<Value, ReadError> {
        let uri = params["uri"].as_str().unwrap_or_default();
        let (entry, argument) = self.resource(uri)?;
        let mut query = Query::start(self.request(entry, cancel), &argument).map_err(internal)?;
        loop {
            let unit = query.next().map_err(internal)?;
            if query.ended() {
                return Err((-32603, "the query ended".into(), Some(unit)));
            }
            if unit["tag"] == "Cut" {
                return Ok(
                    json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": unit.to_string()}]}),
                );
            }
        }
    }

    /// Answer the subscribe once the complete image arrives, then notify each change.
    fn watch(&self, uri: &str, cancel: &Cancel, out: &Output, id: &Value) -> Result<(), ReadError> {
        let (entry, argument) = self.resource(uri)?;
        let mut query = Query::start(self.request(entry, cancel), &argument).map_err(internal)?;
        let mut answered = false;
        loop {
            let unit = match query.next() {
                Ok(unit) => unit,
                Err(_) if answered => return Ok(()),
                Err(error) => return Err(internal(error)),
            };
            if !answered {
                if query.ended() {
                    return Err((-32603, "the query ended".into(), Some(unit)));
                }
                if unit["tag"] == "Cut" {
                    out.result(id, json!({}));
                    answered = true;
                }
                continue;
            }
            if cancel.cancelled() {
                return Ok(());
            }
            out.notify("notifications/resources/updated", json!({"uri": uri}));
            if query.ended() {
                return Ok(());
            }
        }
    }
}

type ReadError = (i64, String, Option<Value>);

fn internal(error: Error) -> ReadError {
    (-32603, error.to_string(), None)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn tool_result(fate: Value, error: bool) -> Value {
    json!({"content": [{"type": "text", "text": fate.to_string()}], "structuredContent": fate, "isError": error})
}

fn tool_error(fate: Value) -> Value {
    tool_result(fate, true)
}

fn tool_name(entry: &Entry) -> String {
    entry.path().replace('/', ".")
}

fn resource_uri(entry: &Entry) -> String {
    format!("{URI_PREFIX}{}", entry.path())
}

fn unit_args(entry: &Entry) -> bool {
    entry.args.root() == &json!([0])
}

fn percent_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'%' => {
                let pair = text
                    .get(at + 1..at + 3)
                    .ok_or("truncated percent escape in args")?;
                out.push(
                    u8::from_str_radix(pair, 16).map_err(|_| "invalid percent escape in args")?,
                );
                at += 3;
            }
            b'+' => {
                out.push(b' ');
                at += 1;
            }
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "args are not UTF-8".into())
}

/// Serialised JSON-RPC lines on stdout.
#[derive(Default)]
struct Output(Mutex<()>);

impl Output {
    fn send(&self, message: Value) {
        let _guard = lock(&self.0);
        let mut stdout = hirsel_guard::output::stdout().lock();
        let _ = writeln!(stdout, "{message}");
        let _ = stdout.flush();
    }

    fn result(&self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    fn error(&self, id: &Value, code: i64, message: &str) {
        self.error_data(id, code, message, None);
    }

    fn error_data(&self, id: &Value, code: i64, message: &str, data: Option<Value>) {
        let mut error = json!({"code": code, "message": message});
        if let Some(data) = data {
            error["data"] = data;
        }
        self.send(json!({"jsonrpc": "2.0", "id": id, "error": error}));
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }
}
