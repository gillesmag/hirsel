//! Cloudflare v4 and Route 53 DNS A/AAAA idempotent upsert providers.
use super::{Error, RecordKind, UpsertAction};
use hirsel_core_ids::hex;
use ring::hmac;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::net::IpAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const REPLY_MAX: u64 = 1024 * 1024;

fn http_agent(base_url: &str) -> Result<ureq::Agent, Error> {
    let uri: ureq::http::Uri = base_url
        .parse()
        .map_err(|e| format!("invalid DNS provider URL: {e}"))?;
    let mut builder = ureq::Agent::config_builder()
        .max_redirects(0)
        .proxy(None)
        .http_status_as_error(false)
        .timeout_global(Some(HTTP_TIMEOUT));
    if uri.scheme_str() == Some("https") {
        builder = builder
            .https_only(true)
            .tls_config(hirsel_http::native_tls()?);
    } else if uri.scheme_str() == Some("http") {
        let host = uri.host().unwrap_or_default();
        if !matches!(host, "127.0.0.1" | "::1" | "[::1]" | "localhost") {
            return Err("plain HTTP DNS endpoints are permitted on loopback only".into());
        }
    } else {
        return Err("DNS provider URL must use https".into());
    }
    Ok(builder.build().into())
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

#[derive(Deserialize)]
struct CloudflareEnvelope<T> {
    success: bool,
    #[serde(default)]
    errors: Vec<CloudflareApiError>,
    result: Option<T>,
}

#[derive(Deserialize)]
struct CloudflareApiError {
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct CloudflareRecord {
    id: String,
    #[serde(rename = "type")]
    record_type: String,
    name: String,
    content: String,
    ttl: Option<u32>,
    proxied: Option<bool>,
}

fn cloudflare_error(op: &str, status: u16, body: &[u8]) -> Error {
    let details = serde_json::from_slice::<CloudflareEnvelope<serde_json::Value>>(body)
        .ok()
        .filter(|env| !env.errors.is_empty())
        .map(|env| {
            let items: Vec<String> = env
                .errors
                .into_iter()
                .map(|e| {
                    if e.message.is_empty() {
                        format!("{}", e.code)
                    } else {
                        format!("{} ({})", e.code, e.message)
                    }
                })
                .collect();
            format!(": {}", items.join("; "))
        })
        .unwrap_or_default();
    format!("Cloudflare {op} refused with HTTP {status}{details}").into()
}

fn read_reply(reply: &mut ureq::http::Response<ureq::Body>) -> Result<(u16, Vec<u8>), Error> {
    let status = reply.status().as_u16();
    let bytes = reply
        .body_mut()
        .with_config()
        .limit(REPLY_MAX)
        .read_to_vec()?;
    Ok((status, bytes))
}

fn cloudflare_matches(record: &CloudflareRecord, ip: IpAddr, ttl: u32, proxied: bool) -> bool {
    let ip_matches = record
        .content
        .parse::<IpAddr>()
        .is_ok_and(|existing| existing == ip);
    let proxied_matches = record.proxied.unwrap_or(false) == proxied;
    let ttl_matches = proxied || record.ttl == Some(ttl);
    ip_matches && proxied_matches && ttl_matches
}

#[allow(clippy::too_many_arguments)]
pub(super) fn upsert_cloudflare(
    api_base: &str,
    zone_id: &str,
    token: &str,
    name: &str,
    kind: RecordKind,
    ip: IpAddr,
    ttl: u32,
    proxied: bool,
) -> Result<(UpsertAction, Option<String>), Error> {
    let base = api_base.trim_end_matches('/');
    let agent = http_agent(base)?;
    let auth = format!("Bearer {token}");
    let zone = percent_encode(zone_id);
    let list_url = format!(
        "{base}/zones/{zone}/dns_records?type={}&name={}&per_page=100",
        kind.as_str(),
        percent_encode(name)
    );
    let mut list_reply = agent
        .get(&list_url)
        .header("Authorization", &auth)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("Cloudflare GET dns_records failed: {e}"))?;
    let (status, bytes) = read_reply(&mut list_reply)?;
    if !(200..300).contains(&status) {
        return Err(cloudflare_error("GET dns_records", status, &bytes));
    }
    let env: CloudflareEnvelope<Vec<CloudflareRecord>> = serde_json::from_slice(&bytes)
        .map_err(|_| "Cloudflare GET dns_records returned invalid JSON")?;
    if !env.success {
        return Err(cloudflare_error("GET dns_records", status, &bytes));
    }
    let existing: Vec<CloudflareRecord> = env
        .result
        .unwrap_or_default()
        .into_iter()
        .filter(|rec| {
            rec.record_type.eq_ignore_ascii_case(kind.as_str())
                && rec.name.trim_end_matches('.').eq_ignore_ascii_case(name)
        })
        .collect();
    let payload = serde_json::json!({
        "type": kind.as_str(),
        "name": name,
        "content": ip.to_string(),
        "ttl": ttl,
        "proxied": proxied,
    })
    .to_string();

    if existing.is_empty() {
        let create_url = format!("{base}/zones/{zone}/dns_records");
        let mut reply = agent
            .post(&create_url)
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .send(payload.as_bytes())
            .map_err(|e| format!("Cloudflare POST dns_records failed: {e}"))?;
        let (status, bytes) = read_reply(&mut reply)?;
        if !(200..300).contains(&status) {
            return Err(cloudflare_error("POST dns_records", status, &bytes));
        }
        let created: CloudflareEnvelope<CloudflareRecord> = serde_json::from_slice(&bytes)
            .map_err(|_| "Cloudflare POST dns_records returned invalid JSON")?;
        if !created.success {
            return Err(cloudflare_error("POST dns_records", status, &bytes));
        }
        return Ok((UpsertAction::Created, created.result.map(|r| r.id)));
    }

    if existing.len() == 1 && cloudflare_matches(&existing[0], ip, ttl, proxied) {
        return Ok((UpsertAction::Unchanged, Some(existing[0].id.clone())));
    }

    let keep_idx = existing
        .iter()
        .position(|rec| cloudflare_matches(rec, ip, ttl, proxied))
        .unwrap_or(0);
    let kept_id = existing[keep_idx].id.clone();
    if !cloudflare_matches(&existing[keep_idx], ip, ttl, proxied) {
        let put_url = format!(
            "{base}/zones/{zone}/dns_records/{}",
            percent_encode(&kept_id)
        );
        let mut reply = agent
            .put(&put_url)
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .header("Content-Type", "application/json")
            .send(payload.as_bytes())
            .map_err(|e| format!("Cloudflare PUT dns_records failed: {e}"))?;
        let (status, bytes) = read_reply(&mut reply)?;
        if !(200..300).contains(&status) {
            return Err(cloudflare_error("PUT dns_records", status, &bytes));
        }
        let updated: CloudflareEnvelope<CloudflareRecord> = serde_json::from_slice(&bytes)
            .map_err(|_| "Cloudflare PUT dns_records returned invalid JSON")?;
        if !updated.success {
            return Err(cloudflare_error("PUT dns_records", status, &bytes));
        }
    }
    for (idx, extra) in existing.iter().enumerate() {
        if idx == keep_idx {
            continue;
        }
        let del_url = format!(
            "{base}/zones/{zone}/dns_records/{}",
            percent_encode(&extra.id)
        );
        let mut reply = agent
            .delete(&del_url)
            .header("Authorization", &auth)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| format!("Cloudflare DELETE dns_records failed: {e}"))?;
        let (status, bytes) = read_reply(&mut reply)?;
        if !(200..300).contains(&status) {
            return Err(cloudflare_error("DELETE dns_records", status, &bytes));
        }
        let deleted: CloudflareEnvelope<serde_json::Value> = serde_json::from_slice(&bytes)
            .map_err(|_| "Cloudflare DELETE dns_records returned invalid JSON")?;
        if !deleted.success {
            return Err(cloudflare_error("DELETE dns_records", status, &bytes));
        }
    }
    Ok((UpsertAction::Updated, Some(kept_id)))
}

fn utc_timestamp(unix_secs: u64) -> (String, String) {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    let date = format!("{year:04}{month:02}{day:02}");
    let amz_date = format!("{date}T{hour:02}{minute:02}{second:02}Z");
    (date, amz_date)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, data).as_ref().to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(data).into();
    hex::encode(&digest)
}

fn sigv4_headers(
    method: &str,
    host: &str,
    path: &str,
    canonical_query: &str,
    body: &[u8],
    access_key_id: &str,
    secret_key: &str,
) -> Result<(String, String, String), Error> {
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock precedes Unix epoch")?
        .as_secs();
    let (date, amz_date) = utc_timestamp(unix_secs);
    let payload_hash = sha256_hex(body);
    let canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{method}\n{path}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let scope = format!("{date}/us-east-1/route53/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let mut k_secret = Vec::with_capacity(4 + secret_key.len());
    k_secret.extend_from_slice(b"AWS4");
    k_secret.extend_from_slice(secret_key.as_bytes());
    let k_date = hmac_sha256(&k_secret, date.as_bytes());
    let k_region = hmac_sha256(&k_date, b"us-east-1");
    let k_service = hmac_sha256(&k_region, b"route53");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex::encode(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );
    Ok((amz_date, payload_hash, authorization))
}

fn xml_tag<'a>(src: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = src.find(&open)? + open.len();
    let rest = &src[start..];
    let end = rest.find(&close)?;
    Some((&rest[..end], &rest[end + close.len()..]))
}

struct Route53Rrset {
    ttl: Option<u32>,
    values: Vec<String>,
}

fn parse_route53_rrset(xml: &str, fqdn: &str, kind: RecordKind) -> Option<Route53Rrset> {
    let mut rest = xml;
    while let Some((block, tail)) = xml_tag(rest, "ResourceRecordSet") {
        rest = tail;
        let Some((name, _)) = xml_tag(block, "Name") else {
            continue;
        };
        let Some((rtype, _)) = xml_tag(block, "Type") else {
            continue;
        };
        let normalized = name.replace("\\052", "*");
        if !normalized.eq_ignore_ascii_case(fqdn) || !rtype.eq_ignore_ascii_case(kind.as_str()) {
            continue;
        }
        let ttl = xml_tag(block, "TTL").and_then(|(v, _)| v.trim().parse::<u32>().ok());
        let mut values = Vec::new();
        let mut vrest = block;
        while let Some((val, vtail)) = xml_tag(vrest, "Value") {
            values.push(val.trim().to_owned());
            vrest = vtail;
        }
        return Some(Route53Rrset { ttl, values });
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn upsert_route53(
    api_base: &str,
    hosted_zone: &str,
    access_key_id: &str,
    secret_key: &str,
    name: &str,
    kind: RecordKind,
    ip: IpAddr,
    ttl: u32,
) -> Result<(UpsertAction, Option<String>), Error> {
    let base = api_base.trim_end_matches('/');
    let uri: ureq::http::Uri = base
        .parse()
        .map_err(|e| format!("invalid Route 53 endpoint URL: {e}"))?;
    let host = uri
        .authority()
        .map(|a| a.as_str())
        .ok_or("Route 53 endpoint URL missing host")?;
    let agent = http_agent(base)?;
    let zone = hosted_zone
        .trim_start_matches('/')
        .strip_prefix("hostedzone/")
        .unwrap_or(hosted_zone.trim_start_matches('/'));
    let fqdn = format!("{name}.");
    let list_path = format!("/2013-04-01/hostedzone/{}/rrset", percent_encode(zone));
    let query = format!(
        "maxitems=1&name={}&type={}",
        percent_encode(&fqdn),
        kind.as_str()
    );
    let (amz_date, payload_hash, auth) = sigv4_headers(
        "GET",
        host,
        &list_path,
        &query,
        b"",
        access_key_id,
        secret_key,
    )?;
    let list_url = format!("{base}{list_path}?{query}");
    let mut list_reply = agent
        .get(&list_url)
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth)
        .call()
        .map_err(|e| format!("Route 53 ListResourceRecordSets failed: {e}"))?;
    let (status, bytes) = read_reply(&mut list_reply)?;
    if !(200..300).contains(&status) {
        return Err(format!("Route 53 ListResourceRecordSets refused with HTTP {status}").into());
    }
    let xml = std::str::from_utf8(&bytes)
        .map_err(|_| "Route 53 ListResourceRecordSets returned non-UTF-8 body")?;
    let existing = parse_route53_rrset(xml, &fqdn, kind);
    if let Some(ref rrset) = existing
        && rrset.ttl == Some(ttl)
        && rrset.values.len() == 1
        && rrset.values[0]
            .parse::<IpAddr>()
            .is_ok_and(|found| found == ip)
    {
        return Ok((UpsertAction::Unchanged, None));
    }

    let change_path = format!("/2013-04-01/hostedzone/{}/rrset/", percent_encode(zone));
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><ChangeResourceRecordSetsRequest xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><ChangeBatch><Changes><Change><Action>UPSERT</Action><ResourceRecordSet><Name>{fqdn}</Name><Type>{}</Type><TTL>{ttl}</TTL><ResourceRecords><ResourceRecord><Value>{ip}</Value></ResourceRecord></ResourceRecords></ResourceRecordSet></Change></Changes></ChangeBatch></ChangeResourceRecordSetsRequest>"#,
        kind.as_str()
    );
    let (amz_date, payload_hash, auth) = sigv4_headers(
        "POST",
        host,
        &change_path,
        "",
        body.as_bytes(),
        access_key_id,
        secret_key,
    )?;
    let change_url = format!("{base}{change_path}");
    let mut change_reply = agent
        .post(&change_url)
        .header("Content-Type", "application/xml")
        .header("x-amz-date", &amz_date)
        .header("x-amz-content-sha256", &payload_hash)
        .header("Authorization", &auth)
        .send(body.as_bytes())
        .map_err(|e| format!("Route 53 ChangeResourceRecordSets failed: {e}"))?;
    let (status, bytes) = read_reply(&mut change_reply)?;
    if !(200..300).contains(&status) {
        return Err(format!("Route 53 ChangeResourceRecordSets refused with HTTP {status}").into());
    }
    let change_id = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| xml_tag(text, "Id").map(|(id, _)| id.trim().to_owned()));
    let action = if existing.is_some() {
        UpsertAction::Updated
    } else {
        UpsertAction::Created
    };
    Ok((action, change_id))
}
