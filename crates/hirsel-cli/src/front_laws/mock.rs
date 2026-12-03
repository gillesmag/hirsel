//! Local loopback mock HTTP DNS providers for Cloudflare v4 and Route 53 laws.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

#[derive(Clone, Debug)]
pub(super) struct RecordedCall {
    pub method: String,
    pub target: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

#[derive(Clone, Debug)]
pub(super) struct MockRecord {
    pub id: String,
    pub record_type: String,
    pub name: String,
    pub content: String,
    pub ttl: u32,
    pub proxied: bool,
}

pub(super) struct MockCloudflareState {
    pub expected_token: String,
    pub expected_zone: String,
    pub records: Vec<MockRecord>,
    pub next_id: u64,
    pub calls: Vec<RecordedCall>,
    pub fail_next: Option<(u16, String)>,
}

pub(super) struct MockServer {
    pub base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let addr = self.base_url.trim_start_matches("http://");
        let _ = TcpStream::connect(addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedCall> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head.split("\r\n");
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_owned();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }
    while buf.len() - header_end < content_length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&buf[header_end..header_end + content_length]).into_owned();
    Some(RecordedCall {
        method,
        target,
        headers,
        body,
    })
}

fn write_http_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn query_param(target: &str, key: &str) -> Option<String> {
    let query = target.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(percent_decode(v));
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn start_mock_cloudflare(state: Arc<Mutex<MockCloudflareState>>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let Some(req) = read_http_request(&mut stream) else {
                continue;
            };
            let mut guard = state.lock().unwrap();
            guard.calls.push(req.clone());
            if let Some((status, body)) = guard.fail_next.take() {
                write_http_response(&mut stream, status, "application/json", &body);
                continue;
            }
            let expected_auth = format!("Bearer {}", guard.expected_token);
            if req.headers.get("authorization").map(String::as_str) != Some(expected_auth.as_str())
            {
                write_http_response(
                    &mut stream,
                    401,
                    "application/json",
                    r#"{"success":false,"errors":[{"code":9109,"message":"Invalid access token"}]}"#,
                );
                continue;
            }
            let prefix = format!("/zones/{}/dns_records", guard.expected_zone);
            let path = req
                .target
                .split_once('?')
                .map_or(req.target.as_str(), |(p, _)| p);
            if req.method == "GET" && path == prefix {
                let kind = query_param(&req.target, "type").unwrap_or_default();
                let name = query_param(&req.target, "name").unwrap_or_default();
                let matched: Vec<Value> = guard
                    .records
                    .iter()
                    .filter(|r| {
                        r.record_type.eq_ignore_ascii_case(&kind)
                            && r.name.eq_ignore_ascii_case(&name)
                    })
                    .map(|r| {
                        json!({
                            "id": r.id,
                            "type": r.record_type,
                            "name": r.name,
                            "content": r.content,
                            "ttl": r.ttl,
                            "proxied": r.proxied,
                        })
                    })
                    .collect();
                let body = json!({"success": true, "errors": [], "result": matched}).to_string();
                write_http_response(&mut stream, 200, "application/json", &body);
            } else if req.method == "POST" && path == prefix {
                let parsed: Value = serde_json::from_str(&req.body).unwrap();
                guard.next_id += 1;
                let id = format!("rec-{}", guard.next_id);
                let rec = MockRecord {
                    id: id.clone(),
                    record_type: parsed["type"].as_str().unwrap().to_owned(),
                    name: parsed["name"].as_str().unwrap().to_owned(),
                    content: parsed["content"].as_str().unwrap().to_owned(),
                    ttl: parsed["ttl"].as_u64().unwrap() as u32,
                    proxied: parsed["proxied"].as_bool().unwrap_or(false),
                };
                let resp = json!({
                    "success": true,
                    "errors": [],
                    "result": {
                        "id": rec.id,
                        "type": rec.record_type,
                        "name": rec.name,
                        "content": rec.content,
                        "ttl": rec.ttl,
                        "proxied": rec.proxied,
                    }
                })
                .to_string();
                guard.records.push(rec);
                write_http_response(&mut stream, 200, "application/json", &resp);
            } else if req.method == "PUT"
                && let Some(id) = path.strip_prefix(&format!("{prefix}/"))
            {
                let parsed: Value = serde_json::from_str(&req.body).unwrap();
                if let Some(rec) = guard.records.iter_mut().find(|r| r.id == id) {
                    rec.record_type = parsed["type"].as_str().unwrap().to_owned();
                    rec.name = parsed["name"].as_str().unwrap().to_owned();
                    rec.content = parsed["content"].as_str().unwrap().to_owned();
                    rec.ttl = parsed["ttl"].as_u64().unwrap() as u32;
                    rec.proxied = parsed["proxied"].as_bool().unwrap_or(false);
                    let resp = json!({
                        "success": true,
                        "errors": [],
                        "result": {
                            "id": rec.id,
                            "type": rec.record_type,
                            "name": rec.name,
                            "content": rec.content,
                            "ttl": rec.ttl,
                            "proxied": rec.proxied,
                        }
                    })
                    .to_string();
                    write_http_response(&mut stream, 200, "application/json", &resp);
                } else {
                    write_http_response(
                        &mut stream,
                        404,
                        "application/json",
                        r#"{"success":false,"errors":[{"code":81044,"message":"Record does not exist"}]}"#,
                    );
                }
            } else if req.method == "DELETE"
                && let Some(id) = path.strip_prefix(&format!("{prefix}/"))
            {
                guard.records.retain(|r| r.id != id);
                let resp = json!({"success": true, "errors": [], "result": {"id": id}}).to_string();
                write_http_response(&mut stream, 200, "application/json", &resp);
            } else {
                write_http_response(
                    &mut stream,
                    404,
                    "application/json",
                    r#"{"success":false,"errors":[{"code":7003,"message":"Could not route"}]}"#,
                );
            }
        }
    });
    MockServer {
        base_url: format!("http://{addr}"),
        stop,
        handle: Some(handle),
    }
}

pub(super) struct MockRoute53State {
    pub expected_zone: String,
    pub expected_access_key: String,
    pub records: BTreeMap<(String, String), (u32, String)>,
    pub calls: Vec<RecordedCall>,
    pub fail_next: Option<u16>,
}

pub(super) fn start_mock_route53(state: Arc<Mutex<MockRoute53State>>) -> MockServer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let Some(req) = read_http_request(&mut stream) else {
                continue;
            };
            let mut guard = state.lock().unwrap();
            guard.calls.push(req.clone());
            if let Some(status) = guard.fail_next.take() {
                write_http_response(&mut stream, status, "application/xml", "<Error/>");
                continue;
            }
            let auth = req
                .headers
                .get("authorization")
                .cloned()
                .unwrap_or_default();
            if !auth.starts_with(&format!(
                "AWS4-HMAC-SHA256 Credential={}/",
                guard.expected_access_key
            )) || !req.headers.contains_key("x-amz-date")
                || !req.headers.contains_key("x-amz-content-sha256")
            {
                write_http_response(
                    &mut stream,
                    403,
                    "application/xml",
                    "<Error><Code>InvalidSignature</Code></Error>",
                );
                continue;
            }
            let rrset_path = format!("/2013-04-01/hostedzone/{}/rrset", guard.expected_zone);
            let path = req
                .target
                .split_once('?')
                .map_or(req.target.as_str(), |(p, _)| p);
            if req.method == "GET" && path == rrset_path {
                let name = query_param(&req.target, "name").unwrap_or_default();
                let kind = query_param(&req.target, "type").unwrap_or_default();
                let body = if let Some((ttl, value)) =
                    guard.records.get(&(name.clone(), kind.clone()))
                {
                    let wire_name = name.replace('*', "\\052");
                    format!(
                        r#"<ListResourceRecordSetsResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ResourceRecordSets><ResourceRecordSet><Name>{wire_name}</Name><Type>{kind}</Type><TTL>{ttl}</TTL><ResourceRecords><ResourceRecord><Value>{value}</Value></ResourceRecord></ResourceRecords></ResourceRecordSet></ResourceRecordSets></ListResourceRecordSetsResponse>"#
                    )
                } else {
                    r#"<ListResourceRecordSetsResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ResourceRecordSets/></ListResourceRecordSetsResponse>"#.to_owned()
                };
                write_http_response(&mut stream, 200, "application/xml", &body);
            } else if req.method == "POST" && path == format!("{rrset_path}/") {
                let extract = |tag: &str| -> String {
                    let open = format!("<{tag}>");
                    let close = format!("</{tag}>");
                    let start = req.body.find(&open).unwrap() + open.len();
                    let rest = &req.body[start..];
                    let end = rest.find(&close).unwrap();
                    rest[..end].to_owned()
                };
                let name = extract("Name");
                let kind = extract("Type");
                let ttl: u32 = extract("TTL").parse().unwrap();
                let value = extract("Value");
                guard.records.insert((name, kind), (ttl, value));
                let body = r#"<ChangeResourceRecordSetsResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ChangeInfo><Id>/change/C12345</Id><Status>PENDING</Status></ChangeInfo></ChangeResourceRecordSetsResponse>"#;
                write_http_response(&mut stream, 200, "application/xml", body);
            } else {
                write_http_response(&mut stream, 404, "application/xml", "<Error/>");
            }
        }
    });
    MockServer {
        base_url: format!("http://{addr}"),
        stop,
        handle: Some(handle),
    }
}
