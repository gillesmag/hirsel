//! Frame Pipe ABI and the canonical Place binding fingerprint.
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const ABI_VERSION: u32 = 3;

pub const EXPORTS_V2: &[&str] = &[
    "hirsel_embed_v3_start",
    "hirsel_embed_v3_stop",
    "hirsel_embed_v3_dial",
    "hirsel_embed_v3_hangup",
    "hirsel_embed_v3_send",
    "hirsel_embed_v3_recv",
    "hirsel_embed_v3_wait",
    "hirsel_embed_v3_manifest",
];

pub const HEADER_V2: &str = r#"#ifndef HIRSEL_EMBED_H
#define HIRSEL_EMBED_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define HIRSEL_EMBED_ABI 3
typedef struct { uint64_t generation; } hirsel_runtime;
typedef struct { uint64_t generation, session; } hirsel_session;
typedef struct { const uint8_t *ptr; size_t len; } hirsel_bytes;
typedef struct { uint8_t *ptr; size_t cap, len; } hirsel_buffer;

typedef enum {
    HIRSEL_OK = 0, HIRSEL_ABI_MISMATCH = 1, HIRSEL_REFUSED = 2, HIRSEL_STOPPED = 3,
    HIRSEL_ALREADY_RUNNING = 4, HIRSEL_AGAIN = 5, HIRSEL_TOO_SMALL = 6,
    HIRSEL_TOO_LARGE = 7, HIRSEL_ENDED = 8, HIRSEL_TIMEOUT = 9,
    HIRSEL_FULL = 10, HIRSEL_HOST_MEMORY = 11
} hirsel_status;

typedef enum {
    HIRSEL_END_STOPPED = 0, HIRSEL_END_PLACE_FAILED = 2, HIRSEL_END_RUN_STOP = 3,
    HIRSEL_END_HANGUP = 4, HIRSEL_END_REFUSED = 5, HIRSEL_END_PEER = 6,
    HIRSEL_END_PROTOCOL = 7
} hirsel_end_code;

#define HIRSEL_READY_RECV 1u
#define HIRSEL_READY_SEND 2u
#define HIRSEL_READY_END 4u
#define HIRSEL_READY_OPEN 8u
#define HIRSEL_DIAL_TOKEN_MAX 4089u

typedef struct {
    uint32_t size, abi;
    hirsel_bytes manifest_fp, digest;
    uint64_t n_place, client_bytes;
    uint32_t start_timeout_ms;
    hirsel_bytes grants, dir_bases, store_dir, exec_helper;
} hirsel_embed_config;

hirsel_status hirsel_embed_v3_start(const hirsel_embed_config *, hirsel_runtime *, hirsel_buffer *reason);
hirsel_status hirsel_embed_v3_stop(hirsel_runtime, hirsel_buffer *end);
/* token is the session's bearer token, empty for none, at most HIRSEL_DIAL_TOKEN_MAX
 * bytes (TOO_LARGE above it). The Place's binding reads it as Authorization: Bearer. */
hirsel_status hirsel_embed_v3_dial(hirsel_runtime, hirsel_bytes token, uint64_t *max_frame,
                                   hirsel_session *out);
/* Release each dialed handle with hangup, including after ENDED. Its capacity is
 * reusable when all connection releases settle. stop releases every handle. */
hirsel_status hirsel_embed_v3_hangup(hirsel_session);
hirsel_status hirsel_embed_v3_send(hirsel_session, hirsel_bytes frame);
/* ENDED leaves the record readable until hangup or stop. */
hirsel_status hirsel_embed_v3_recv(hirsel_session, hirsel_buffer *frame);
hirsel_status hirsel_embed_v3_wait(hirsel_session, uint32_t interests, uint64_t after_seq,
                                   uint32_t timeout_ms, uint64_t *seq, uint32_t *ready);
hirsel_bytes hirsel_embed_v3_manifest(void);

#ifdef __cplusplus
}
#endif
#endif
"#;

/// Compute the canonical EMB-5 binding projection of a schema manifest JSON document:
/// strips top-level `launch` and each entry's `revision`, keeps `version`, `tables`,
/// and `entries`, and serializes compact JSON with lexicographically sorted keys and a
/// trailing `\n`.
pub fn binding_projection(manifest_json: &[u8]) -> Result<Vec<u8>, String> {
    let text =
        std::str::from_utf8(manifest_json).map_err(|_| "manifest is not UTF-8".to_owned())?;
    let mut root = parse_json(text)?;
    project_value(&mut root)?;
    let mut out = Vec::with_capacity(manifest_json.len());
    write_canonical(&root, &mut out);
    out.push(b'\n');
    Ok(out)
}

/// SHA-256 of [`binding_projection`] (EMB-5 `manifest_fp`).
pub fn manifest_fingerprint(manifest_json: &[u8]) -> Result<[u8; 32], String> {
    let projected = binding_projection(manifest_json)?;
    Ok(Sha256::digest(&projected).into())
}

fn project_value(root: &mut JsonValue) -> Result<(), String> {
    let JsonValue::Object(obj) = root else {
        return Err("manifest root must be a JSON object".into());
    };
    match obj.get("version") {
        Some(JsonValue::Number(n)) if n == "2" => {}
        _ => return Err("manifest version must be 2".into()),
    }
    obj.remove("launch");
    let Some(JsonValue::Array(entries)) = obj.get_mut("entries") else {
        return Err("manifest missing entries array".into());
    };
    for (i, entry) in entries.iter_mut().enumerate() {
        let JsonValue::Object(e) = entry else {
            return Err(format!("manifest entry {i} must be an object"));
        };
        e.remove("revision");
    }
    if !obj.contains_key("tables") {
        return Err("manifest missing tables".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Minimal strict RFC 8259 JSON parser and canonical serializer (zero deps)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 128;

fn parse_json(text: &str) -> Result<JsonValue, String> {
    let mut p = Parser {
        src: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let value = p.parse_value()?;
    p.skip_ws();
    if p.pos != p.src.len() {
        return Err(format!("trailing JSON bytes at offset {}", p.pos));
    }
    Ok(value)
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.src.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        let b = self
            .peek()
            .ok_or_else(|| "unexpected EOF in JSON".to_owned())?;
        match b {
            b'n' => {
                self.expect_bytes(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_bytes(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_bytes(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => Ok(JsonValue::String(self.parse_string()?)),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => Ok(JsonValue::Number(self.parse_number()?)),
            _ => Err(format!("unexpected byte 0x{b:02x} at offset {}", self.pos)),
        }
    }

    fn expect_bytes(&mut self, expected: &[u8]) -> Result<(), String> {
        if self.src.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Ok(())
        } else {
            Err(format!("expected token at offset {}", self.pos))
        }
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("JSON nesting too deep".into());
        }
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(format!("expected ',' or ']' at offset {}", self.pos)),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("JSON nesting too deep".into());
        }
        self.pos += 1; // '{'
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected object key string at offset {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at offset {}", self.pos));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(JsonValue::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at offset {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1; // '"'
        let mut out = String::new();
        while let Some(&b) = self.src.get(self.pos) {
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(format!("unescaped control char at offset {}", self.pos));
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self
                    .src
                    .get(self.pos)
                    .ok_or_else(|| "truncated escape".to_owned())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.src.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err("unpaired high surrogate in JSON".into());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err("invalid low surrogate in JSON".into());
                            }
                            let cp = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            let ch = char::from_u32(cp)
                                .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err("unpaired low surrogate in JSON".into());
                        } else {
                            let ch = char::from_u32(u32::from(code))
                                .ok_or_else(|| "invalid unicode scalar".to_owned())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(format!("invalid escape '\\{}'", esc as char)),
                }
            } else {
                let start = self.pos;
                while let Some(&c) = self.src.get(self.pos) {
                    if c == b'"' || c == b'\\' || c < 0x20 {
                        break;
                    }
                    self.pos += 1;
                }
                let chunk = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| "invalid UTF-8 in JSON string".to_owned())?;
                out.push_str(chunk);
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let slice = self
            .src
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| "truncated \\u escape".to_owned())?;
        self.pos += 4;
        let s = std::str::from_utf8(slice).map_err(|_| "invalid \\u escape".to_owned())?;
        u16::from_str_radix(s, 16).map_err(|_| "invalid \\u hex digits".to_owned())
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid JSON number at offset {}", self.pos)),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid JSON fraction at offset {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid JSON exponent at offset {}", self.pos));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Ok(std::str::from_utf8(&self.src[start..self.pos])
            .unwrap()
            .to_owned())
    }
}

fn write_canonical(value: &JsonValue, out: &mut Vec<u8>) {
    match value {
        JsonValue::Null => out.extend_from_slice(b"null"),
        JsonValue::Bool(true) => out.extend_from_slice(b"true"),
        JsonValue::Bool(false) => out.extend_from_slice(b"false"),
        JsonValue::Number(n) => out.extend_from_slice(n.as_bytes()),
        JsonValue::String(s) => write_json_string(s, out),
        JsonValue::Array(items) => {
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        JsonValue::Object(map) => {
            out.push(b'{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write_json_string(k, out);
                out.push(b':');
                write_canonical(v, out);
            }
            out.push(b'}');
        }
    }
}

fn write_json_string(s: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for ch in s.chars() {
        match ch {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\x08' => out.extend_from_slice(b"\\b"),
            '\x0c' => out.extend_from_slice(b"\\f"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                let hex = format!("\\u{code:04x}");
                out.extend_from_slice(hex.as_bytes());
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binding_projection_strips_launch_and_revision_and_sorts_keys() {
        let a = br#"{"version":2,"launch":{"digest":[1,2],"target":"x86_64-unknown-linux-gnu","n_place":"16777216","revision":[3]},"tables":[{"name":"items","id":1,"owner":0,"kind":"table"}],"entries":[{"name":"inc","module":["main"],"kind":"transact","recovery":"recovered","identity":[10,11],"revision":[9,8],"args_fp":"100","result_fp":"200","args":{"root":[0],"definitions":[],"key":false},"result":{"root":[0],"definitions":[],"key":false},"slots":[]}]}"#;
        let b = br#"{"entries":[{"slots":[],"result":{"key":false,"definitions":[],"root":[0]},"args":{"definitions":[],"key":false,"root":[0]},"result_fp":"200","args_fp":"100","revision":[77,78],"identity":[10,11],"kind":"transact","recovery":"recovered","module":["main"],"name":"inc"}],"tables":[{"kind":"table","owner":0,"id":1,"name":"items"}],"launch":{"digest":[99],"target":"aarch64-apple-ios","n_place":"999","revision":[5]},"version":2}"#;
        assert_eq!(
            binding_projection(a).unwrap(),
            binding_projection(b).unwrap()
        );
        assert_eq!(
            manifest_fingerprint(a).unwrap(),
            manifest_fingerprint(b).unwrap()
        );
        let projected = String::from_utf8(binding_projection(a).unwrap()).unwrap();
        assert!(projected.ends_with('\n'));
        assert!(!projected.contains("\"launch\""));
        assert!(!projected.contains("\"revision\""));
    }

    #[test]
    fn header_lists_every_v3_export() {
        for sym in EXPORTS_V2 {
            assert!(HEADER_V2.contains(sym), "header missing {sym}");
        }
        assert_eq!(EXPORTS_V2.len(), 8);
    }
}
