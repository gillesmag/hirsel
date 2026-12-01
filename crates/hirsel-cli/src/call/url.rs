//! The `ws://` address of a Place and the receive bound its tools share.

use super::Error;
use hirsel_client::live::Address;

pub(crate) const MESSAGE_LIMIT_MIB: usize = 64;
pub(crate) const MESSAGE_LIMIT: usize = MESSAGE_LIMIT_MIB << 20;

pub(super) struct Url {
    host: String,
    port: u16,
    path: String,
}
impl Url {
    pub(super) fn manifest(&self) -> String {
        let (path, _) = self.path.split_once('?').unwrap_or((&self.path, ""));
        format!(
            "http://{}:{}{}/manifest.json",
            self.host,
            self.port,
            path.trim_end_matches('/')
        )
    }

    pub(super) fn address(&self) -> Address {
        Address {
            host: self.host.clone(),
            port: self.port,
            path: self.path.clone(),
        }
    }

    pub(super) fn parse(text: &str) -> Result<Self, Error> {
        if text
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
            || text.contains('#')
        {
            return Err("invalid Place URL".into());
        }
        if text.starts_with("wss://") {
            return Err(
                "wss:// is not supported by hirsel call yet; use ws:// (unsupported)".into(),
            );
        }
        let rest = text
            .strip_prefix("ws://")
            .ok_or_else(|| format!("--url expects ws://HOST:PORT/PATH, got `{text}`"))?;
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || authority.starts_with('[') => (
                host,
                port.parse()
                    .map_err(|_| format!("--url has a bad port `{port}`"))?,
            ),
            _ => (authority, 80),
        };
        if host.is_empty() {
            return Err(format!("--url has no host: `{text}`").into());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            path: if path.is_empty() {
                "/".into()
            } else {
                path.into()
            },
        })
    }
}
