//! `hirsel call`: an ordinary wire client for one entry of a running place.
//!
//! Entry types come from the server executable's Describe. The Frame layout
//! comes from std.codec's schema of the bundled runner's Frame, the same
//! generated codec the TypeScript SDK uses. Arguments are typed before any
//! connection is made. The specification is docs/spec/sdk.md, "Calling an
//! entry from the terminal".
use hirsel_cli_args::{CallOption as Opt, Request};
pub(crate) use hirsel_client::live::random;
use hirsel_core_ids::hex;
use hirsel_sdk::{Describe, Schema};
use serde_json::{Map, Number, Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use url::{MESSAGE_LIMIT, MESSAGE_LIMIT_MIB, Url};

type Error = Box<dyn std::error::Error>;

mod catalog;
mod each;
pub mod mcp;
mod query;
mod session;
pub(crate) mod url;
use catalog::{Catalog, Entry, Launch};

pub struct Options {
    pub server: Option<PathBuf>,
    pub url: Option<String>,
    pub n_place: u64,
    pub place_timeout: Duration,
    pub timeout: Duration,
    stream: Option<(u64, u64)>,
    credential: Option<Vec<u8>>,
    follow: bool,
    list: bool,
    /// A JSONL file of calls for `--stream`, one line per position.
    each: Option<PathBuf>,
    /// The entry name and its flags, after `--`.
    pub call: Vec<String>,
}

use crate::launch_settings as settings;

impl Options {
    pub fn read(invocation: Request<Opt>) -> Result<Self, Error> {
        let server = invocation.positional.map(PathBuf::from);
        let allowance = server.as_deref().and_then(hirsel_launch::allowance);
        let mut settings = settings::Assignments::default();
        let mut options = Self {
            server,
            url: None,
            n_place: allowance.unwrap_or(settings::PLACE_DEFAULT_BYTES),
            place_timeout: Duration::from_millis(settings::PLACE_TIMEOUT_MS),
            timeout: Duration::from_millis(settings::CALL_TIMEOUT_MS),
            stream: None,
            credential: None,
            follow: false,
            list: false,
            each: None,
            call: invocation.arguments,
        };
        for option in invocation.options {
            match option {
                Opt::Url(text) => options.url = Some(text),
                Opt::CredentialEnv(name) => options.credential = Some(credential(&name)?),
                Opt::Follow => options.follow = true,
                Opt::CallList => options.list = true,
                Opt::CallEach(path) => options.each = Some(PathBuf::from(path)),
                Opt::Setting(value) => settings.insert(&value)?,
                Opt::CallStream(text) => {
                    let bytes: [u8; 16] = hex::decode(&text)
                        .and_then(|bytes| bytes.try_into().ok())
                        .ok_or("--stream expects exactly 32 hexadecimal digits")?;
                    let (t, n) = bytes.split_at(8);
                    options.stream = Some((
                        u64::from_be_bytes(t.try_into()?),
                        u64::from_be_bytes(n.try_into()?),
                    ));
                }
            }
        }
        if let Some(bytes) = settings.number(settings::PLACE_BYTES)? {
            options.n_place = bytes;
        }
        if let Some(ms) = settings.number(settings::PLACE_TIMEOUT)? {
            options.place_timeout = settings::duration(settings::PLACE_TIMEOUT, ms)?;
        }
        if let Some(ms) = settings.number(settings::CALL_TIMEOUT)? {
            options.timeout = settings::duration(settings::CALL_TIMEOUT, ms)?;
        }
        settings.finish()?;
        Ok(options)
    }
}

pub fn run(options: Options) -> Result<i32, Error> {
    run_with(options, crate::sdk_command::describe)
}

fn run_with(
    options: Options,
    describe: impl FnOnce(&Path, u64, Duration) -> Result<Vec<u8>, Error>,
) -> Result<i32, Error> {
    if options.list && !options.call.is_empty() {
        return Err("--list cannot select an entry".into());
    }
    let url = options.url.as_deref().map(Url::parse).transpose()?;
    let catalog = match &options.server {
        Some(server) => {
            if !server.is_file() {
                return Err(format!("{} is not a server executable", server.display()).into());
            }
            let description = match crate::launcher::objects::Records::read_module_description(
                server,
                options.n_place,
            ) {
                Some(description) => description,
                None => Describe::read(&describe(server, options.n_place, options.place_timeout)?)?,
            };
            Catalog::read(hirsel_sdk::manifest_json(&description)?.as_bytes())?
        }
        None => Catalog::fetch(url.as_ref().ok_or("call requires --url")?, options.timeout)?,
    };
    let (name, flags) = match options.call.split_first() {
        None => {
            print!("{}", listing(&catalog));
            return Ok(0);
        }
        Some((name, _)) if name == "--help" || name == "-h" => {
            print!("{}", listing(&catalog));
            return Ok(0);
        }
        Some(call) => call,
    };
    let entry = catalog.select(name)?;
    if flags.iter().any(|f| f == "--help" || f == "-h") {
        print!("{}", entry_help(entry));
        return Ok(0);
    }
    use catalog::Kind;
    if matches!(entry.kind, Kind::Room | Kind::Event) {
        return Err(format!("`{name}` is a {} entry (unsupported)", entry.kind.name()).into());
    }
    if options.follow && entry.kind != Kind::Query {
        return Err("--follow requires a query".into());
    }
    // Every line is typed before any connection is made, like the flags.
    let each = match &options.each {
        Some(path) => {
            if entry.kind == Kind::Query {
                return Err("--each is unavailable for a query".into());
            }
            if !flags.is_empty() {
                return Err("--each takes each call's flags from its file".into());
            }
            let stream = options.stream.ok_or("--each requires --stream")?;
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            Some((stream, each::lines(&entry.args, &text)?))
        }
        None => None,
    };
    let argument = match each {
        Some(_) => Vec::new(),
        None => arguments(&entry.args, flags)?,
    };
    let url = url
        .as_ref()
        .ok_or("call requires --url with a ws:// or wss:// Place address")?;
    let frame = Schema::read(hirsel_bundled::FRAME_SCHEMA)?;
    let request = session::EntryRequest {
        url,
        frame: &frame,
        launch: &catalog.launch,
        entry,
        timeout: options.timeout,
        credential: options.credential.as_deref(),
        cancel: None,
    };
    if entry.kind == Kind::Query {
        if options.stream.is_some() {
            return Err("--stream is unavailable for a query".into());
        }
        return query::run(
            request,
            &argument,
            options.follow,
            hirsel_guard::output::stdout().lock(),
        );
    }
    if let Some((stream, lines)) = each {
        return each::run(
            request,
            &entry.result,
            stream,
            &lines,
            hirsel_guard::output::stdout().lock(),
        );
    }
    let outcome = session::call(request, &argument, options.stream)?;
    let outcome = decode_outcome(&entry.result, outcome)?;
    println!("{outcome}");
    Ok(if outcome["tag"] == "Returned" { 0 } else { 1 })
}

fn credential(name: &str) -> Result<Vec<u8>, Error> {
    let text = std::env::var(name)
        .map_err(|_| format!("credential environment variable `{name}` is missing or invalid"))?;
    hex::decode(&text)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            format!("credential environment variable `{name}` must contain nonempty hex").into()
        })
}

fn wire_bytes(value: &Value) -> Result<Vec<u8>, Error> {
    value
        .as_str()
        .and_then(hex::decode)
        .ok_or_else(|| "Malformed: wire bytes".into())
}

fn decode_outcome(schema: &Schema, mut outcome: Value) -> Result<Value, Error> {
    if outcome["tag"] == "Returned" {
        outcome["value"] = decode(schema, &wire_bytes(&outcome["value"])?)?;
    }
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Types and help text

fn short(name: &str) -> &str {
    name.rsplit(['/', '.']).next().unwrap_or(name)
}

fn type_name(t: &Value, defs: &[Value]) -> String {
    let op = t[0].as_u64().unwrap_or(u64::MAX);
    let names = [
        "()", "bool", "char", "u8", "u16", "u32", "u64", "i8", "i16", "i32", "i64", "f32", "f64",
        "String",
    ];
    match op {
        0..=13 => names[op as usize].into(),
        20 => "Never".into(),
        14 if t[1] == json!([3]) => "Bytes".into(),
        14 => format!("List[{}]", type_name(&t[1], defs)),
        15 => format!(
            "Map[{}, {}]",
            type_name(&t[1], defs),
            type_name(&t[2], defs)
        ),
        16 => format!("Option[{}]", type_name(&t[1], defs)),
        17 => format!(
            "Result[{}, {}]",
            type_name(&t[1], defs),
            type_name(&t[2], defs)
        ),
        18 => format!(
            "({})",
            t[1].as_array()
                .map(|parts| parts.iter().map(|p| type_name(p, defs)).collect::<Vec<_>>())
                .unwrap_or_default()
                .join(", ")
        ),
        _ => {
            let index = t[1].as_u64().unwrap_or(u64::MAX) as usize;
            defs.get(index)
                .and_then(|d| d["name"].as_str())
                .map_or_else(|| "?".into(), |n| short(n).to_owned())
        }
    }
}

fn definition_text(d: &Value, defs: &[Value]) -> String {
    let body = &d["body"];
    let live = |item: &&Value| item["removed"] != true;
    match d["kind"].as_u64() {
        Some(0) => format!(
            "{{ {} }}",
            body.as_array()
                .into_iter()
                .flatten()
                .filter(live)
                .map(|f| format!(
                    "{}: {}",
                    f["name"].as_str().unwrap_or("?"),
                    type_name(&f["type"], defs)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Some(1) => body
            .as_array()
            .into_iter()
            .flatten()
            .filter(live)
            .map(|v| {
                let fields: Vec<String> = v["fields"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|f| type_name(f, defs))
                    .collect();
                let name = v["name"].as_str().unwrap_or("?");
                if fields.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}({})", fields.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join(" | "),
        _ => format!("via {}", type_name(body, defs)),
    }
}

/// The record whose fields become flags, or None when the argument is one `--arg`.
fn record_fields(schema: &Schema) -> Option<Vec<&Value>> {
    let def = resolve_ref(schema.root(), schema.definitions())?;
    (def["kind"] == 0).then(|| {
        def["body"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["removed"] != true)
            .collect()
    })
}

fn resolve_ref<'a>(t: &Value, defs: &'a [Value]) -> Option<&'a Value> {
    (t[0] == 19).then(|| defs.get(t[1].as_u64()? as usize))?
}

fn flag_lines(schema: &Schema) -> Vec<String> {
    let defs = schema.definitions();
    match record_fields(schema) {
        Some(fields) => fields
            .iter()
            .filter(|f| f["type"] != json!([0]))
            .map(|f| {
                format!(
                    "--{} {}",
                    f["name"].as_str().unwrap_or("?"),
                    type_name(&f["type"], defs)
                )
            })
            .collect(),
        None if *schema.root() == json!([0]) => Vec::new(),
        None => vec![format!("--arg {}", type_name(schema.root(), defs))],
    }
}

fn listing(catalog: &Catalog) -> String {
    let mut out = format!(
        "Entries (target {}, n_place {}):\n",
        catalog.launch.target, catalog.launch.n_place
    );
    for entry in &catalog.entries {
        let (result, _) = result_types(entry);
        let flags = flag_lines(&entry.args).join(" ");
        out.push_str(&format!(
            "  {} ({}) {}{}-> {}\n",
            entry.path(),
            entry.kind.name(),
            flags,
            if flags.is_empty() { "" } else { " " },
            result
        ));
    }
    out.push_str("\nUse -- MODULE/NAME --help for one entry's flags and types.\n");
    out
}

fn result_types(entry: &Entry) -> (String, Vec<&Schema>) {
    let name = |schema: &Schema| type_name(schema.root(), schema.definitions());
    let mut result = name(&entry.result);
    let mut schemas = vec![&entry.result];
    for slot in &entry.slots {
        result.push_str(&format!(
            ", {}: rows[{}, {}]",
            slot.name,
            name(&slot.key),
            name(&slot.value)
        ));
        schemas.extend([&slot.key, &slot.value]);
    }
    if let Some(room) = &entry.room {
        result.push_str(&format!(
            ", state: {}, message: {}",
            name(&room.state),
            name(&room.message)
        ));
        schemas.extend([&room.state, &room.message]);
    }
    if let Some(event) = &entry.event {
        result.push_str(&format!(", event: {}", name(&event.payload)));
        schemas.push(&event.payload);
    }
    (result, schemas)
}

fn entry_help(entry: &Entry) -> String {
    let mut out = format!("{} ({})\n", entry.path(), entry.kind.name());
    let flags = flag_lines(&entry.args);
    if flags.is_empty() {
        out.push_str("  (no flags)\n");
    }
    for flag in flags {
        out.push_str(&format!("  {flag}\n"));
    }
    let (result, result_schemas) = result_types(entry);
    out.push_str(&format!("returns {result}\n"));
    for schema in std::iter::once(&entry.args).chain(result_schemas) {
        for d in schema.definitions() {
            out.push_str(&format!(
                "  {} = {}\n",
                short(d["name"].as_str().unwrap_or("?")),
                definition_text(d, schema.definitions())
            ));
        }
    }
    out.push_str("Composite values are JSON; see docs/spec/sdk.md, \"Calling an entry from the terminal\".\n");
    out
}

// ---------------------------------------------------------------------------
// Flags to a typed argument

fn primitive(t: &Value, defs: &[Value]) -> bool {
    match resolve_ref(t, defs) {
        Some(d) if d["kind"] == 2 => primitive(&d["body"], defs),
        Some(_) => false,
        None => t[0].as_u64().is_some_and(|op| (1..=13).contains(&op)) || *t == json!([14, [3]]),
    }
}

/// One flag value: plain text for primitives, JSON for composite types.
fn flag_value(flag: &str, text: &str, t: &Value, defs: &[Value]) -> Result<Value, String> {
    let wanted = type_name(t, defs);
    let refuse = |why: String| format!("{flag} expects {wanted}: {why}");
    let t = match resolve_ref(t, defs) {
        Some(d) if d["kind"] == 2 => &d["body"],
        _ => t,
    };
    if !primitive(t, defs) {
        let value: Value =
            serde_json::from_str(text).map_err(|e| refuse(format!("not JSON ({e})")))?;
        return Ok(value);
    }
    let op = t[0].as_u64().unwrap_or_default();
    Ok(match op {
        1 => match text {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => return Err(refuse(format!("`{text}` is not true or false"))),
        },
        3..=10 => {
            let n: i128 = text
                .parse()
                .map_err(|_| refuse(format!("`{text}` is not a decimal integer")))?;
            let (min, max) = int_range(op);
            if n < min || n > max {
                return Err(refuse(format!("{text} is outside {min}..={max}")));
            }
            if n < 0 {
                Value::Number(Number::from(n as i64))
            } else {
                Value::Number(Number::from(n as u64))
            }
        }
        11 | 12 => match text {
            "NaN" | "inf" | "-inf" => Value::String(text.into()),
            _ => {
                let x: f64 = text
                    .parse()
                    .ok()
                    .filter(|x: &f64| x.is_finite())
                    .ok_or_else(|| {
                        refuse(format!(
                            "`{text}` is not a finite decimal, NaN, inf or -inf"
                        ))
                    })?;
                Value::Number(Number::from_f64(x).ok_or_else(|| refuse(text.into()))?)
            }
        },
        _ => Value::String(text.into()),
    })
}

fn int_range(op: u64) -> (i128, i128) {
    let (bits, signed) = match op {
        3 => (8, false),
        4 => (16, false),
        5 => (32, false),
        6 => (64, false),
        7 => (8, true),
        8 => (16, true),
        9 => (32, true),
        _ => (64, true),
    };
    if signed {
        (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1)
    } else {
        (0, (1i128 << bits) - 1)
    }
}

/// Type every flag against the entry's argument schema and encode the value.
pub fn arguments(schema: &Schema, flags: &[String]) -> Result<Vec<u8>, Error> {
    let defs = schema.definitions();
    let mut given: Vec<(&str, &str)> = Vec::new();
    let mut rest = flags.iter();
    while let Some(flag) = rest.next() {
        let name = flag
            .strip_prefix("--")
            .filter(|n| !n.is_empty())
            .ok_or_else(|| format!("unexpected argument `{flag}`; flags are --NAME VALUE"))?;
        let value = rest
            .next()
            .ok_or_else(|| format!("{flag} requires a value"))?;
        if given.iter().any(|(n, _)| *n == name) {
            return Err(format!("{flag} is given twice").into());
        }
        given.push((name, value));
    }
    let value = match record_fields(schema) {
        Some(fields) => {
            let mut object = Map::new();
            for field in &fields {
                let name = field["name"].as_str().unwrap_or_default();
                let t = &field["type"];
                let value = if *t == json!([0]) {
                    Value::Null
                } else {
                    let (_, text) = given
                        .iter()
                        .find(|(n, _)| *n == name)
                        .ok_or_else(|| format!("missing --{name} {}", type_name(t, defs)))?;
                    flag_value(&format!("--{name}"), text, t, defs)?
                };
                object.insert(name.into(), value);
            }
            if let Some((name, _)) = given
                .iter()
                .find(|(n, _)| !fields.iter().any(|f| f["name"] == *n))
            {
                return Err(format!("unknown flag --{name}; use --help").into());
            }
            Value::Object(object)
        }
        None if *schema.root() == json!([0]) => {
            if let Some((name, _)) = given.first() {
                return Err(format!("unknown flag --{name}; this entry takes no argument").into());
            }
            Value::Null
        }
        None => {
            if let Some((name, _)) = given.iter().find(|(n, _)| *n != "arg") {
                return Err(format!("unknown flag --{name}; this entry takes --arg").into());
            }
            let (_, text) = given
                .first()
                .ok_or_else(|| format!("missing --arg {}", type_name(schema.root(), defs)))?;
            flag_value("--arg", text, schema.root(), defs)?
        }
    };
    Ok(encode(schema, &value)?)
}

// ---------------------------------------------------------------------------
// The std.codec value form and its JSON mapping (docs/spec/sdk.md)

pub fn encode(schema: &Schema, value: &Value) -> Result<Vec<u8>, String> {
    if schema.is_key() {
        return Err("key schemas are not call arguments (unsupported)".into());
    }
    let mut out = Vec::new();
    write(schema.root(), schema.definitions(), value, &mut out, "")?;
    Ok(out)
}

fn count(n: usize, out: &mut Vec<u8>, at: &str) -> Result<(), String> {
    let n = u32::try_from(n).map_err(|_| format!("{at}: more than u32::MAX items"))?;
    out.extend_from_slice(&n.to_le_bytes());
    Ok(())
}

fn tagged<'a>(value: &'a Value, at: &str) -> Result<(&'a str, &'a Map<String, Value>), String> {
    let object = value
        .as_object()
        .ok_or_else(|| format!("{at}: expected {{\"tag\": ...}}"))?;
    let tag = object
        .get("tag")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{at}: expected a string \"tag\""))?;
    Ok((tag, object))
}

fn only_keys(object: &Map<String, Value>, keys: &[&str], at: &str) -> Result<(), String> {
    match object.keys().find(|k| !keys.contains(&k.as_str())) {
        Some(k) => Err(format!("{at}: unexpected key \"{k}\"")),
        None => Ok(()),
    }
}

fn write(
    t: &Value,
    defs: &[Value],
    value: &Value,
    out: &mut Vec<u8>,
    at: &str,
) -> Result<(), String> {
    let op = t[0].as_u64().ok_or("Malformed: schema")?;
    let wrong = || {
        format!(
            "{} expected {}, got {value}",
            if at.is_empty() { "value" } else { at },
            type_name(t, defs)
        )
    };
    match op {
        0 => value.is_null().then_some(()).ok_or_else(wrong)?,
        1 => out.push(value.as_bool().ok_or_else(wrong)? as u8),
        2 => {
            let text = value.as_str().ok_or_else(wrong)?;
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => out.extend_from_slice(&(c as u32).to_le_bytes()),
                _ => return Err(wrong()),
            }
        }
        3..=10 => {
            let (min, max) = int_range(op);
            let n: i128 = match value {
                Value::Number(n) if n.is_u64() => n.as_u64().unwrap() as i128,
                Value::Number(n) if n.is_i64() => n.as_i64().unwrap() as i128,
                _ => return Err(wrong()),
            };
            if n < min || n > max {
                return Err(format!(
                    "{}: {n} is outside {min}..={max}",
                    if at.is_empty() { "value" } else { at }
                ));
            }
            let width = [1, 2, 4, 8][((op - 3) % 4) as usize];
            out.extend_from_slice(&(n as u64).to_le_bytes()[..width]);
        }
        11 | 12 => {
            let x = match value {
                Value::String(s) if s == "NaN" => f64::NAN,
                Value::String(s) if s == "inf" => f64::INFINITY,
                Value::String(s) if s == "-inf" => f64::NEG_INFINITY,
                Value::Number(n) => n.as_f64().ok_or_else(wrong)?,
                _ => return Err(wrong()),
            };
            if op == 11 {
                let y = if x.is_nan() {
                    f32::from_bits(0x7fc0_0000)
                } else {
                    x as f32
                };
                if x.is_finite() && !y.is_finite() {
                    return Err(format!("{at}: {x} is outside f32"));
                }
                out.extend_from_slice(&y.to_le_bytes());
            } else {
                let y = if x.is_nan() {
                    f64::from_bits(0x7ff8_0000_0000_0000)
                } else {
                    x
                };
                out.extend_from_slice(&y.to_le_bytes());
            }
        }
        13 => {
            let text = value.as_str().ok_or_else(wrong)?;
            count(text.len(), out, at)?;
            out.extend_from_slice(text.as_bytes());
        }
        14 if t[1] == json!([3]) => {
            let bytes = value.as_str().and_then(hex::decode).ok_or_else(wrong)?;
            count(bytes.len(), out, at)?;
            out.extend_from_slice(&bytes);
        }
        14 => {
            let items = value.as_array().ok_or_else(wrong)?;
            count(items.len(), out, at)?;
            for (i, item) in items.iter().enumerate() {
                write(&t[1], defs, item, out, &format!("{at}[{i}]"))?;
            }
        }
        15 => {
            let pairs = value.as_array().ok_or_else(wrong)?;
            count(pairs.len(), out, at)?;
            let mut seen = std::collections::BTreeSet::new();
            for (i, pair) in pairs.iter().enumerate() {
                let at = format!("{at}[{i}]");
                let [k, v] = pair.as_array().map(Vec::as_slice).unwrap_or_default() else {
                    return Err(format!("{at}: expected a [key, value] pair"));
                };
                let mut key = Vec::new();
                write(&t[1], defs, k, &mut key, &format!("{at}[0]"))?;
                if !seen.insert(key.clone()) {
                    return Err(format!("{at}: duplicate map key"));
                }
                out.extend_from_slice(&key);
                write(&t[2], defs, v, out, &format!("{at}[1]"))?;
            }
        }
        16 | 17 => {
            let (tag, object) = tagged(value, at).map_err(|_| wrong())?;
            let names = if op == 16 {
                ["None", "Some"]
            } else {
                ["Ok", "Error"]
            };
            let index = names.iter().position(|n| *n == tag).ok_or_else(wrong)?;
            count(index, out, at)?;
            if op == 16 && index == 0 {
                only_keys(object, &["tag"], at)?;
            } else {
                only_keys(object, &["tag", "value"], at)?;
                let inner = object
                    .get("value")
                    .ok_or_else(|| format!("{at}: {tag} needs \"value\""))?;
                write(
                    &t[if op == 16 { 1 } else { index + 1 }],
                    defs,
                    inner,
                    out,
                    &format!("{at}.{tag}"),
                )?;
            }
        }
        18 => {
            let parts = t[1].as_array().ok_or("Malformed: schema")?;
            let items = value
                .as_array()
                .filter(|i| i.len() == parts.len())
                .ok_or_else(wrong)?;
            for (i, (part, item)) in parts.iter().zip(items).enumerate() {
                write(part, defs, item, out, &format!("{at}[{i}]"))?;
            }
        }
        19 => {
            let d = resolve_ref(t, defs).ok_or("Malformed: schema reference")?;
            match d["kind"].as_u64() {
                Some(2) => write(&d["body"], defs, value, out, at)?,
                Some(0) => {
                    let object = value.as_object().ok_or_else(wrong)?;
                    let fields: Vec<&Value> = d["body"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|f| f["removed"] != true)
                        .collect();
                    let names: Vec<&str> =
                        fields.iter().filter_map(|f| f["name"].as_str()).collect();
                    only_keys(object, &names, at)?;
                    for field in fields {
                        let name = field["name"].as_str().unwrap_or_default();
                        let inner = object
                            .get(name)
                            .ok_or_else(|| format!("{at}: missing field \"{name}\""))?;
                        write(&field["type"], defs, inner, out, &format!("{at}.{name}"))?;
                    }
                }
                _ => {
                    let (tag, object) = tagged(value, at).map_err(|_| wrong())?;
                    let variants = d["body"].as_array().ok_or("Malformed: schema")?;
                    let (index, variant) = variants
                        .iter()
                        .enumerate()
                        .find(|(_, v)| v["removed"] != true && v["name"] == tag)
                        .ok_or_else(wrong)?;
                    let fields = variant["fields"].as_array().ok_or("Malformed: schema")?;
                    count(index, out, at)?;
                    let at = format!("{at}.{tag}");
                    match fields.len() {
                        0 => only_keys(object, &["tag"], &at)?,
                        1 => {
                            only_keys(object, &["tag", "value"], &at)?;
                            let inner = object
                                .get("value")
                                .ok_or_else(|| format!("{at}: needs \"value\""))?;
                            write(&fields[0], defs, inner, out, &at)?;
                        }
                        n => {
                            only_keys(object, &["tag", "values"], &at)?;
                            let values = object
                                .get("values")
                                .and_then(Value::as_array)
                                .filter(|v| v.len() == n)
                                .ok_or_else(|| format!("{at}: needs \"values\" with {n} items"))?;
                            for (i, (f, v)) in fields.iter().zip(values).enumerate() {
                                write(f, defs, v, out, &format!("{at}[{i}]"))?;
                            }
                        }
                    }
                }
            }
        }
        20 => return Err(format!("{at}: Never has no values")),
        _ => return Err(format!("Malformed: schema opcode {op}")),
    }
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("Malformed: length")?;
        let out = self.bytes.get(self.at..end).ok_or("Malformed: truncated")?;
        self.at = end;
        Ok(out)
    }
    fn count(&mut self) -> Result<usize, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
    }
}

pub fn decode(schema: &Schema, bytes: &[u8]) -> Result<Value, String> {
    if schema.is_key() {
        return Err("key schemas are not call results (unsupported)".into());
    }
    let mut cursor = Cursor { bytes, at: 0 };
    let value = read(schema.root(), schema.definitions(), &mut cursor)?;
    if cursor.at != bytes.len() {
        return Err("Malformed: trailing bytes".into());
    }
    Ok(value)
}

fn read(t: &Value, defs: &[Value], r: &mut Cursor) -> Result<Value, String> {
    let op = t[0].as_u64().ok_or("Malformed: schema")?;
    Ok(match op {
        0 => Value::Null,
        1 => match r.take(1)?[0] {
            0 => Value::Bool(false),
            1 => Value::Bool(true),
            _ => return Err("Malformed: bool".into()),
        },
        2 => {
            let c = char::from_u32(r.count()? as u32).ok_or("Malformed: char")?;
            Value::String(c.into())
        }
        3..=10 => {
            let width = [1, 2, 4, 8][((op - 3) % 4) as usize];
            let mut raw = [0u8; 8];
            raw[..width].copy_from_slice(r.take(width)?);
            let n = u64::from_le_bytes(raw);
            if op >= 7 {
                let shift = 64 - 8 * width as u32;
                Value::Number(Number::from(((n << shift) as i64) >> shift))
            } else {
                Value::Number(Number::from(n))
            }
        }
        11 => {
            let bits = u32::from_le_bytes(r.take(4)?.try_into().unwrap());
            float(f32::from_bits(bits) as f64, bits == 0x7fc0_0000)?
        }
        12 => {
            let bits = u64::from_le_bytes(r.take(8)?.try_into().unwrap());
            float(f64::from_bits(bits), bits == 0x7ff8_0000_0000_0000)?
        }
        13 => {
            let n = r.count()?;
            Value::String(
                String::from_utf8(r.take(n)?.to_vec()).map_err(|_| "Malformed: invalid UTF-8")?,
            )
        }
        14 if t[1] == json!([3]) => {
            let n = r.count()?;
            Value::String(hex::encode(r.take(n)?))
        }
        14 => {
            let n = r.count()?;
            let mut items = Vec::new();
            for _ in 0..n {
                items.push(read(&t[1], defs, r)?);
            }
            Value::Array(items)
        }
        15 => {
            let n = r.count()?;
            let mut seen = std::collections::BTreeSet::new();
            let mut pairs = Vec::new();
            for _ in 0..n {
                let start = r.at;
                let k = read(&t[1], defs, r)?;
                if !seen.insert(r.bytes[start..r.at].to_vec()) {
                    return Err("Malformed: duplicate map key".into());
                }
                pairs.push(Value::Array(vec![k, read(&t[2], defs, r)?]));
            }
            Value::Array(pairs)
        }
        16 | 17 => {
            let tag = r.count()?;
            if tag > 1 {
                return Err("Malformed: tag".into());
            }
            if op == 16 && tag == 0 {
                json!({"tag": "None"})
            } else {
                let name = [["None", "Some"], ["Ok", "Error"]][(op - 16) as usize][tag];
                let inner = &t[if op == 16 { 1 } else { tag + 1 }];
                json!({"tag": name, "value": read(inner, defs, r)?})
            }
        }
        18 => {
            let parts = t[1].as_array().ok_or("Malformed: schema")?;
            Value::Array(
                parts
                    .iter()
                    .map(|p| read(p, defs, r))
                    .collect::<Result<_, _>>()?,
            )
        }
        19 => {
            let d = resolve_ref(t, defs).ok_or("Malformed: schema reference")?;
            match d["kind"].as_u64() {
                Some(2) => read(&d["body"], defs, r)?,
                Some(0) => {
                    let mut object = Map::new();
                    for field in d["body"].as_array().into_iter().flatten() {
                        if field["removed"] != true {
                            let name = field["name"].as_str().unwrap_or_default().to_owned();
                            object.insert(name, read(&field["type"], defs, r)?);
                        }
                    }
                    Value::Object(object)
                }
                _ => {
                    let tag = r.count()?;
                    let v = d["body"]
                        .get(tag)
                        .filter(|v| v["removed"] != true)
                        .ok_or("Malformed: variant")?;
                    let fields = v["fields"].as_array().ok_or("Malformed: schema")?;
                    let mut values = fields
                        .iter()
                        .map(|f| read(f, defs, r))
                        .collect::<Result<Vec<_>, _>>()?;
                    let name = v["name"].clone();
                    match values.len() {
                        0 => json!({"tag": name}),
                        1 => json!({"tag": name, "value": values.pop()}),
                        _ => json!({"tag": name, "values": values}),
                    }
                }
            }
        }
        20 => return Err("Malformed: Never".into()),
        _ => return Err(format!("Malformed: schema opcode {op}")),
    })
}

fn float(x: f64, canonical_nan: bool) -> Result<Value, String> {
    if x.is_nan() {
        return if canonical_nan {
            Ok(Value::String("NaN".into()))
        } else {
            Err("Malformed: noncanonical NaN".into())
        };
    }
    Ok(match Number::from_f64(x) {
        Some(n) => Value::Number(n),
        None => Value::String(if x > 0.0 { "inf" } else { "-inf" }.into()),
    })
}

#[cfg(test)]
mod tests;
