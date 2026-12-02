//! The WebSocket address of a Place and the receive bound its tools share.

use super::Error;
use hirsel_client::live::Address;

pub(crate) const MESSAGE_LIMIT_MIB: usize = 64;
pub(crate) const MESSAGE_LIMIT: usize = MESSAGE_LIMIT_MIB << 20;

pub(super) struct Url {
    secure: bool,
    host: String,
    port: u16,
    path: String,
}
impl Url {
    pub(super) fn manifest(&self) -> String {
        let (path, _) = self.path.split_once('?').unwrap_or((&self.path, ""));
        let scheme = if self.secure { "https" } else { "http" };
        format!(
            "{scheme}://{}:{}{}/manifest.json",
            self.host,
            self.port,
            path.trim_end_matches('/')
        )
    }

    pub(super) fn secure(&self) -> bool {
        self.secure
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
        let (rest, secure, default_port) = if let Some(rest) = text.strip_prefix("wss://") {
            (rest, true, 443)
        } else if let Some(rest) = text.strip_prefix("ws://") {
            (rest, false, 80)
        } else {
            return Err(format!("--url expects a ws:// or wss:// Place URL, got `{text}`").into());
        };
        let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        if authority.contains('@') {
            return Err("the Place URL cannot contain user information".into());
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !authority.ends_with(']') => (
                host,
                port.parse()
                    .map_err(|_| format!("--url has a bad port `{port}`"))?,
            ),
            _ => (authority, default_port),
        };
        if host.is_empty() {
            return Err(format!("--url has no host: `{text}`").into());
        }
        Ok(Self {
            secure,
            host: host.to_owned(),
            port,
            path: if path.starts_with('/') {
                path.into()
            } else {
                format!("/{path}")
            },
        })
    }
}
