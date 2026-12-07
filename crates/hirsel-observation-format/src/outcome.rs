//! Binary typed outcome channel written by the runtime on `HIRSEL_OUTCOME_FD`
//! and read by `hirsel-test-runner` (D5 S3). Eliminates stderr scraping for
//! structured runtime failures, run stops, startup refusals, and main errors.

pub const OUTCOME_FD_ENV: &str = "HIRSEL_OUTCOME_FD";
pub const OUTCOME_MAGIC: [u8; 4] = *b"HOUT";
pub const OUTCOME_VERSION: u8 = 1;
pub const MAX_OUTCOME_BYTES: usize = 64 * 1024;

const TAG_CAUSE_CHAIN: u8 = 1;
const TAG_RUN_STOP: u8 = 2;
const TAG_NOT_STARTED: u8 = 3;
const TAG_MAIN_ERROR: u8 = 4;

const FLAG_SITE: u8 = 1 << 0;
const FLAG_MESSAGE: u8 = 1 << 1;
const FLAG_DETAIL: u8 = 1 << 2;
const FLAG_CAPACITY: u8 = 1 << 3;
const FLAG_ROOT_LIMIT: u8 = 1 << 4;

/// Closed FAIL-2 cause names indexed by `hirsel_rt_kernel::cause::*` kind tag (`0..=8`).
pub const CAUSE_NAMES: [&str; 9] = [
    "Overflow",
    "Bounds",
    "Division",
    "Unwrap",
    "Fail",
    "Cancelled",
    "Capacity",
    "OutOfTime",
    "Stack",
];

pub fn cause_name(kind: u8) -> Option<&'static str> {
    CAUSE_NAMES.get(usize::from(kind)).copied()
}

pub fn cause_kind(name: &str) -> Option<u8> {
    CAUSE_NAMES
        .iter()
        .position(|&candidate| candidate == name)
        .map(|index| index as u8)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CauseRecord {
    pub kind: u8,
    pub site: Option<String>,
    pub message: Option<String>,
    pub detail: Option<String>,
    pub requested: Option<u64>,
    pub available: Option<u64>,
    pub root_limit: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutcomeRecord {
    CauseChain(Vec<CauseRecord>),
    RunStop { name: String },
    NotStarted { message: String },
    MainError { message: String },
}

/// Async-signal-safe, zero-allocation encoding of `OutcomeRecord::RunStop` into `buf`.
/// Returns the number of bytes written (0 if `buf` is too small for the header).
pub fn encode_stop_into(name: &[u8], buf: &mut [u8]) -> usize {
    const HEADER: usize = 4 + 1 + 1 + 4;
    if buf.len() < HEADER {
        return 0;
    }
    let max_name = buf.len() - HEADER;
    let take = name.len().min(max_name);
    buf[0..4].copy_from_slice(&OUTCOME_MAGIC);
    buf[4] = OUTCOME_VERSION;
    buf[5] = TAG_RUN_STOP;
    buf[6..10].copy_from_slice(&(take as u32).to_le_bytes());
    buf[10..10 + take].copy_from_slice(&name[..take]);
    HEADER + take
}

fn push_str(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&bytes[..len as usize]);
}

pub fn encode(record: &OutcomeRecord) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&OUTCOME_MAGIC);
    out.push(OUTCOME_VERSION);
    match record {
        OutcomeRecord::CauseChain(causes) => {
            out.push(TAG_CAUSE_CHAIN);
            let count = u16::try_from(causes.len()).unwrap_or(u16::MAX);
            out.extend_from_slice(&count.to_le_bytes());
            for cause in causes.iter().take(usize::from(count)) {
                out.push(cause.kind);
                let mut flags = 0u8;
                if cause.site.is_some() {
                    flags |= FLAG_SITE;
                }
                if cause.message.is_some() {
                    flags |= FLAG_MESSAGE;
                }
                if cause.detail.is_some() {
                    flags |= FLAG_DETAIL;
                }
                if cause.requested.is_some() && cause.available.is_some() {
                    flags |= FLAG_CAPACITY;
                }
                if cause.root_limit.is_some() {
                    flags |= FLAG_ROOT_LIMIT;
                }
                out.push(flags);
                if let Some(site) = &cause.site {
                    push_str(&mut out, site);
                }
                if let Some(message) = &cause.message {
                    push_str(&mut out, message);
                }
                if let Some(detail) = &cause.detail {
                    push_str(&mut out, detail);
                }
                if let (Some(requested), Some(available)) = (cause.requested, cause.available) {
                    out.extend_from_slice(&requested.to_le_bytes());
                    out.extend_from_slice(&available.to_le_bytes());
                }
                if let Some(root_limit) = cause.root_limit {
                    out.extend_from_slice(&root_limit.to_le_bytes());
                }
            }
        }
        OutcomeRecord::RunStop { name } => {
            out.push(TAG_RUN_STOP);
            push_str(&mut out, name);
        }
        OutcomeRecord::NotStarted { message } => {
            out.push(TAG_NOT_STARTED);
            push_str(&mut out, message);
        }
        OutcomeRecord::MainError { message } => {
            out.push(TAG_MAIN_ERROR);
            push_str(&mut out, message);
        }
    }
    out
}

struct Cursor<'a> {
    bytes: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.bytes.len() < n {
            return None;
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        let raw: [u8; 2] = self.take(2)?.try_into().ok()?;
        Some(u16::from_le_bytes(raw))
    }

    fn u32(&mut self) -> Option<u32> {
        let raw: [u8; 4] = self.take(4)?.try_into().ok()?;
        Some(u32::from_le_bytes(raw))
    }

    fn u64(&mut self) -> Option<u64> {
        let raw: [u8; 8] = self.take(8)?.try_into().ok()?;
        Some(u64::from_le_bytes(raw))
    }

    fn string(&mut self) -> Option<String> {
        let len = usize::try_from(self.u32()?).ok()?;
        let raw = self.take(len)?;
        std::str::from_utf8(raw).ok().map(str::to_owned)
    }
}

pub fn decode(bytes: &[u8]) -> Option<OutcomeRecord> {
    if bytes.len() > MAX_OUTCOME_BYTES {
        return None;
    }
    let mut cursor = Cursor { bytes };
    if cursor.take(4)? != OUTCOME_MAGIC {
        return None;
    }
    if cursor.u8()? != OUTCOME_VERSION {
        return None;
    }
    let tag = cursor.u8()?;
    let record = match tag {
        TAG_CAUSE_CHAIN => {
            let count = usize::from(cursor.u16()?);
            let mut causes = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                let kind = cursor.u8()?;
                if cause_name(kind).is_none() {
                    return None;
                }
                let flags = cursor.u8()?;
                let site = if flags & FLAG_SITE != 0 {
                    Some(cursor.string()?)
                } else {
                    None
                };
                let message = if flags & FLAG_MESSAGE != 0 {
                    Some(cursor.string()?)
                } else {
                    None
                };
                let detail = if flags & FLAG_DETAIL != 0 {
                    Some(cursor.string()?)
                } else {
                    None
                };
                let (requested, available) = if flags & FLAG_CAPACITY != 0 {
                    (Some(cursor.u64()?), Some(cursor.u64()?))
                } else {
                    (None, None)
                };
                let root_limit = if flags & FLAG_ROOT_LIMIT != 0 {
                    Some(cursor.u64()?)
                } else {
                    None
                };
                causes.push(CauseRecord {
                    kind,
                    site,
                    message,
                    detail,
                    requested,
                    available,
                    root_limit,
                });
            }
            OutcomeRecord::CauseChain(causes)
        }
        TAG_RUN_STOP => OutcomeRecord::RunStop {
            name: cursor.string()?,
        },
        TAG_NOT_STARTED => OutcomeRecord::NotStarted {
            message: cursor.string()?,
        },
        TAG_MAIN_ERROR => OutcomeRecord::MainError {
            message: cursor.string()?,
        },
        _ => return None,
    };
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_every_outcome_variant() {
        let cases = [
            OutcomeRecord::CauseChain(vec![
                CauseRecord {
                    kind: 4,
                    site: Some("main.hirsel:12:5".into()),
                    message: Some("assert".into()),
                    detail: Some("left = 1, right = 2".into()),
                    requested: None,
                    available: None,
                    root_limit: None,
                },
                CauseRecord {
                    kind: 6,
                    site: Some("alloc.hirsel:9:3".into()),
                    message: None,
                    detail: None,
                    requested: Some(4096),
                    available: Some(1024),
                    root_limit: Some(65536),
                },
            ]),
            OutcomeRecord::RunStop {
                name: "Stack".into(),
            },
            OutcomeRecord::NotStarted {
                message: "not started: missing grant".into(),
            },
            OutcomeRecord::MainError {
                message: "boom".into(),
            },
        ];
        for case in cases {
            let encoded = encode(&case);
            assert_eq!(decode(&encoded), Some(case));
        }
    }

    #[test]
    fn signal_safe_stop_matches_decode() {
        let mut buf = [0u8; 64];
        let n = encode_stop_into(b"Deadlock", &mut buf);
        assert_eq!(
            decode(&buf[..n]),
            Some(OutcomeRecord::RunStop {
                name: "Deadlock".into()
            })
        );
    }

    #[test]
    fn rejects_bad_magic_version_and_truncation() {
        assert_eq!(decode(b""), None);
        assert_eq!(decode(b"BAD!1234"), None);
        let mut valid = encode(&OutcomeRecord::MainError {
            message: "hello".into(),
        });
        assert_eq!(decode(&valid[..valid.len() - 1]), None);
        valid[4] = 99;
        assert_eq!(decode(&valid), None);
    }
}
