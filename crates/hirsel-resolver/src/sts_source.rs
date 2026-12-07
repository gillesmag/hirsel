/// `sts:<role-arn> [at:<name>:<port>] [roots:<pem-path>] file:<token-path>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StsSource {
    pub role_arn: String,
    /// The endpoint's DNS name, which the TLS certificate must match.
    pub host: String,
    pub port: u16,
    /// A PEM file of trusted roots; `None` trusts the host's roots.
    pub roots: Option<String>,
    /// The web identity token file, read at each fetch.
    pub token_path: String,
}

impl StsSource {
    pub const HOST: &str = "sts.amazonaws.com";
    pub const PORT: u16 = 443;

    /// Whether this endpoint needs the launcher's DNS resolver.
    pub fn needs_resolver(&self) -> bool {
        self.host.parse::<std::net::IpAddr>().is_err()
    }

    /// The one spelling of this source, so a grant record is canonical.
    pub fn text(&self) -> String {
        let mut text = format!("sts:{}", self.role_arn);
        if (self.host.as_str(), self.port) != (Self::HOST, Self::PORT) {
            text += &format!(" at:{}:{}", self.host, self.port);
        }
        if let Some(roots) = &self.roots {
            text += &format!(" roots:{roots}");
        }
        text + " file:" + &self.token_path
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (role_arn, mut rest) = text.strip_prefix("sts:")?.split_once(' ')?;
        if !role_arn.starts_with("arn:") || !role_arn.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let mut source = Self {
            role_arn: role_arn.to_owned(),
            host: Self::HOST.to_owned(),
            port: Self::PORT,
            roots: None,
            token_path: String::new(),
        };
        if let Some(at) = rest.strip_prefix("at:") {
            let (endpoint, after) = at.split_once(' ')?;
            let (host, port) = endpoint.rsplit_once(':')?;
            let valid_label = |label: &str| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            };
            if host.len() > 253 || !host.split('.').all(valid_label) {
                return None;
            }
            source.host = host.to_ascii_lowercase();
            source.port = port.parse().ok().filter(|&p| p != 0)?;
            rest = after;
        }
        if let Some(roots) = rest.strip_prefix("roots:") {
            let (roots, after) = roots.split_once(' ')?;
            if roots.is_empty() {
                return None;
            }
            source.roots = Some(roots.to_owned());
            rest = after;
        }
        source.token_path = rest
            .strip_prefix("file:")
            .filter(|p| !p.is_empty())?
            .to_owned();
        (source.text() == text).then_some(source)
    }
}

impl std::fmt::Display for StsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}
