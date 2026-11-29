use hirsel_core_ids::hex;
use std::time::Duration;

pub fn wait_duration(text: &str) -> Result<Duration, String> {
    let (digits, scale) = [("ms", 1u64), ("s", 1000), ("m", 60_000), ("h", 3_600_000)]
        .into_iter()
        .find_map(|(suffix, scale)| text.strip_suffix(suffix).map(|v| (v, scale)))
        .ok_or("--wait requires a duration in ms, s, m or h")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid --wait duration".into());
    }
    let ms = digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .ok_or("wait duration too large")?;
    Ok(Duration::from_millis(ms))
}

pub fn operation_id(value: Option<&str>) -> Result<(u128, [u8; 16]), String> {
    let invalid = || "expected host/CATALOG/REQUEST with two 32-digit hexadecimal IDs".to_owned();
    let mut fields = value.ok_or_else(invalid)?.split('/');
    if fields.next() != Some("host") {
        return Err(invalid());
    }
    let catalog = catalog_id(fields.next().unwrap_or_default()).ok_or_else(invalid)?;
    let request = fields
        .next()
        .and_then(hex::decode)
        .and_then(|d| d.try_into().ok())
        .ok_or_else(invalid)?;
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok((catalog, request))
}

pub fn catalog_id(text: &str) -> Option<u128> {
    Some(u128::from_be_bytes(hex::decode(text)?.try_into().ok()?))
}

pub fn store_request_id(op: &str) -> Result<&str, String> {
    op.strip_prefix("store/")
        .filter(|s| {
            s.len() == 32
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(|| "expected store/ATTEMPT with a 32-digit hexadecimal attempt".into())
}
