use super::{Error, Reader, binding::wire_enum};

wire_enum! {
    HttpMethod(u32, "HTTP binding method") {
        0 => Get = "GET",
        1 => Post = "POST",
        2 => Put = "PUT",
        3 => Patch = "PATCH",
        4 => Delete = "DELETE",
    }
}

wire_enum! {
    HttpSource(u32, "HTTP binding source") {
        0 => Path = "path",
        1 => Query = "query",
        2 => Body = "body",
        3 => Form = "form",
    }
}

wire_enum! {
    HttpMode(u32, "HTTP binding mode") {
        0 => Read = "read",
        1 => Subscribe = "subscribe",
        2 => Stream = "stream",
        3 => Keyed = "keyed",
    }
}

pub struct HttpDefault {
    pub definition: u64,
    pub field: String,
    pub payload: Vec<u8>,
}

pub struct HttpField {
    pub name: String,
    pub source: HttpSource,
}

pub struct HttpBinding {
    pub op: String,
    pub method: HttpMethod,
    pub path: String,
    pub entry: Vec<u8>,
    pub fields: Vec<HttpField>,
    pub mode: HttpMode,
    pub ok_status: u16,
    pub error_status: u16,
    pub body_max: u64,
    pub arg_max: u64,
    pub deadline_ms: u64,
    pub steps: u64,
    pub defaults: Vec<HttpDefault>,
}

impl HttpBinding {
    pub(super) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let op = r.name()?;
        let method = HttpMethod::try_from(r.count()? as u32)?;
        let path = r.name()?;
        let entry = r.bytes()?;
        let mut fields = Vec::new();
        for _ in 0..r.count()? {
            fields.push(HttpField {
                name: r.name()?,
                source: HttpSource::try_from(r.count()? as u32)?,
            });
        }
        let mode = HttpMode::try_from(r.count()? as u32)?;
        let ok_status = r.half()?;
        let error_status = r.half()?;
        let body_max = r.word()?;
        let arg_max = r.word()?;
        let deadline_ms = r.word()?;
        let steps = r.word()?;
        let mut defaults = Vec::new();
        for _ in 0..r.count()? {
            defaults.push(HttpDefault {
                definition: r.word()?,
                field: r.name()?,
                payload: r.bytes()?,
            });
        }
        Ok(Self {
            op,
            method,
            path,
            entry,
            fields,
            mode,
            ok_status,
            error_status,
            body_max,
            arg_max,
            deadline_ms,
            steps,
            defaults,
        })
    }
}

pub(super) fn bind_error(r: &mut Reader<'_>) -> Result<String, Error> {
    let op = r.name()?;
    let check = match r.count()? {
        0 => "NoEntry".to_owned(),
        1 => "Mode".to_owned(),
        2 => "Op".to_owned(),
        3 => "DuplicateOp".to_owned(),
        4 => "Fields".to_owned(),
        5 => "Path".to_owned(),
        6 => format!("Shape({}, {})", r.byte()?, r.byte()?),
        7 => "Status".to_owned(),
        8 => format!("StreamStatus({:?})", r.name()?),
        9 => "Route".to_owned(),
        10 => "MetadataBytes".to_owned(),
        11 => "Reserved".to_owned(),
        _ => return Err("Malformed: HTTP binding check".into()),
    };
    Ok(format!("InvalidBinding({op:?}, {check})"))
}

pub(super) fn generate(
    description: &super::BindingIr<'_>,
    files: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), Error> {
    use super::EntryBinding;
    use serde_json::json;
    use std::fmt::Write;

    if description.bindings.is_empty() {
        return Ok(());
    }
    let entries = description
        .entries
        .iter()
        .enumerate()
        .map(|(i, entry)| (entry.placement_key(), (i, entry)))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut js = String::from(include_str!("sdk_http.js"));
    js.push_str("\nimport * as codec from './codec.js';\n");
    if description
        .bindings
        .iter()
        .any(|binding| binding.mode == HttpMode::Subscribe)
    {
        js.push_str("import {queryCodec} from './entries.js';\n");
    }
    js.push_str("import {want} from './entries.js';\n/** @type {Record<string, BoundHttpBinding>} */\nconst bindings = {\n");
    let mut types = String::from(
        "import type * as codec from './codec.js';\n         import type {DecodedRow} from './entries.js';\n         import type {Change, Client, Clock, EventGap, HttpReply, HttpRequest, Occurrence, Outcome, Subscription, SubscriptionEnd} from '../client/live.js';\n         export type HttpFailure = {tag: 'Rejected' | 'ConnectDenied' | 'Unavailable' | 'HttpStatus'} | {tag: 'Refused' | 'Fault'; code: string};\n         /** applicationError identifies the returned error body. committed records authoritative delivery. */\n         export type HttpResult<T> = HttpReply & {value?: T; error?: HttpFailure};\n         export type HttpRow<S, K, V> = {slot: S; table: string; key: K} & ({present: true; value: V} | {present: false});\n         export interface HttpBatch<V, R> {version: bigint; groups: Array<{kind: 'complete'; sub: number; value: V; rows: R[]}>; outcomes: unknown[]}\n         export interface HttpOptions {url: string; fetch?: typeof fetch; credential?: string; clock?: Clock}\n         export type HttpSubscriptionEnd = {tag: 'Ended'; reason: SubscriptionEnd} | {tag: 'Refused'; status: number; body: string} | {tag: 'Aborted' | 'ConnectDenied'};\n         export interface HttpSubscription<V, Slots extends object, Keys extends Record<keyof Slots, unknown>> extends Subscription<V, Slots, Keys> {readonly done: Promise<HttpSubscriptionEnd>}\n         export interface HttpSubscribeOptions<V, Slots extends object, Keys extends Record<keyof Slots, unknown>> {\n           signal?: AbortSignal;\n           onChange?: (sub: HttpSubscription<V, Slots, Keys>, change: Change<V, Slots>) => void;\n           onEnd?: (reason: SubscriptionEnd) => void;\n         }\n         export const httpBindings: {\n",
    );
    let mut calls = Vec::new();
    let mut direct = Vec::new();
    for binding in description.bindings {
        let &(index, entry) = entries
            .get(&binding.entry)
            .ok_or("Malformed: HTTP binding references an unknown entry")?;
        let event = match &entry.binding {
            EntryBinding::Room { .. } => {
                return Err("Malformed: an HTTP binding names a room entry".into());
            }
            EntryBinding::Event { .. } if binding.mode != HttpMode::Subscribe => {
                return Err("Malformed: event entries require HTTP Subscribe".into());
            }
            EntryBinding::Event { payload, .. } => Some(payload),
            _ => None,
        };
        let is_query = matches!(entry.binding, EntryBinding::Query(_));
        let args = &entry.args;
        let result = entry.result();
        let projections: Vec<_> = entry
            .slots()
            .iter()
            .map(|slot| {
                json!({
                    "slot": slot.name,
                    "key": [slot.key_json.root, slot.key_json.definitions],
                    "value": [slot.row.root, slot.row.definitions],
                })
            })
            .collect();
        let mut params = json!({
            "op": binding.op,
            "path": binding.path,
            "mode": binding.mode,
            "method": binding.method,
            "fields": binding.fields.iter().map(|f| json!([f.name, f.source])).collect::<Vec<_>>(),
            "args": [json!(args.root), json!(args.definitions)],
            "result": [json!(result.root), json!(result.definitions)],
            "query": is_query,
            "projections": projections,
            "okStatus": binding.ok_status,
            "errorStatus": binding.error_status,
        });
        if let Some(payload) = event {
            params["event"] = json!([payload.root, payload.definitions]);
        }
        let name = json!(binding.op);
        writeln!(
            types,
            "  {name}: {{request(args: codec.Args{index}): HttpRequest}};"
        )?;
        if binding.mode == HttpMode::Subscribe {
            let mut names = Vec::new();
            let mut keys = Vec::new();
            let mut rows = Vec::new();
            let mut slot_types = Vec::new();
            let mut key_types = Vec::new();
            for (slot_index, slot) in entry.slots().iter().enumerate() {
                let slot_name = json!(slot.name);
                let key = format!("codec.Key{index}_{slot_index}");
                let row = format!("codec.RowValue{index}_{slot_index}");
                slot_types.push(format!(
                    "{slot_name}: DecodedRow<{slot_name}, {key}, {row}>"
                ));
                key_types.push(format!("{slot_name}: {key}"));
                names.push(&slot.name);
                keys.push(key);
                rows.push(row);
            }
            let value = format!("codec.Value{index}");
            let names = json!(names);
            let keys = keys.join(",");
            let rows = rows.join(",");
            let event_codec = if event.is_some() {
                format!(",payload:codec.Payload{index}")
            } else {
                String::new()
            };
            writeln!(
                js,
                "  [{name}]: makeHttpBinding({{...{params},want:want[{index}],value:{value},keys:[{keys}],rows:[{rows}],codec:queryCodec({value},{names},[{keys}],[{rows}],0){event_codec}}}),"
            )?;
            let generics = format!(
                "{value}, {{ {} }}, {{ {} }}",
                slot_types.join("; "),
                key_types.join("; ")
            );
            let handlers = if event.is_some() {
                format!(
                    "HttpSubscribeOptions<{generics}> & {{onEvent?: (sub: HttpSubscription<{generics}>, event: Occurrence<codec.Payload{index}>) => void; onGap?: (sub: HttpSubscription<{generics}>, gap: EventGap) => void}}"
                )
            } else {
                format!("HttpSubscribeOptions<{generics}>")
            };
            calls.push(format!(
                "  {name}: (args: codec.Args{index}, options?: {handlers}) => HttpSubscription<{generics}>;\n"
            ));
            continue;
        }
        writeln!(
            js,
            "  [{name}]: makeHttpBinding({{...{params},want:want[{index}]}}),"
        )?;
        let output = match binding.mode {
            HttpMode::Stream => format!(
                "HttpResult<codec.Result{index}> | Exclude<Outcome<never>, {{tag: 'Returned'}}>"
            ),
            _ if is_query => {
                let rows = entry.slots().iter().enumerate().map(|(slot_index, slot)| {
                    format!("HttpRow<{}, codec.Key{index}_{slot_index}, codec.RowValue{index}_{slot_index}>", json!(slot.name))
                }).collect::<Vec<_>>();
                let row = if rows.is_empty() {
                    "never".to_owned()
                } else {
                    rows.join(" | ")
                };
                format!("HttpResult<HttpBatch<codec.Value{index}, {row}>>")
            }
            _ => format!("HttpResult<codec.Result{index}>"),
        };
        let signature = format!("  {name}: (args: codec.Args{index}) => Promise<{output}>;\n");
        if binding.mode != HttpMode::Stream {
            direct.push(signature.clone());
        }
        calls.push(signature);
    }
    js.push_str(
        "};\nexport const httpBindings = Object.freeze(bindings);\n\
         /** @param {HttpClient} client @param {HttpOptions} options */\n\
         export function bindHttp(client, options) {\n\
           const bookmark = httpBookmark();\n\
           return Object.fromEntries(Object.entries(bindings).map(([name, binding]) => [name, (/** @type {unknown} */ args, /** @type {SseOptions | undefined} */ subscription) => binding.call(client, options, bookmark, args, subscription)]));\n\
         }\n\
         /** @param {HttpOptions} options */\n\
         export function bindDirectHttp(options) {\n\
           const bookmark = httpBookmark();\n\
           return Object.fromEntries(Object.entries(bindings).filter(([, binding]) => binding.direct).map(([name, binding]) => [name, (/** @type {unknown} */ args) => binding.call(undefined, options, bookmark, args)]));\n\
         }\n",
    );
    types.push_str(
        "};\nexport function bindHttp(client: Pick<Client, 'callHttp' | 'httpSubscribe'>, options: HttpOptions): {\n",
    );
    for call in calls {
        types.push_str(&call);
    }
    types.push_str("};\nexport function bindDirectHttp(options: HttpOptions): {\n");
    for call in direct {
        types.push_str(&call);
    }
    types.push_str("};\n");
    files.insert("http.js".into(), js);
    files.insert("http.d.ts".into(), types);
    Ok(())
}
