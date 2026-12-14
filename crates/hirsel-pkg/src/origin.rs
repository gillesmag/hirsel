use std::fmt;
use ureq::http::Uri;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Origin(String);

impl Origin {
    pub fn parse(text: &str) -> Result<Self, String> {
        let invalid = || format!("{text:?} is not an HTTPS registry origin");
        let uri = text.parse::<Uri>().map_err(|_| invalid())?;
        let authority = uri.authority().ok_or_else(invalid)?;
        let host = authority.host().to_ascii_lowercase();
        let valid_host = if let Some(literal) = host.strip_prefix('[') {
            literal
                .strip_suffix(']')
                .is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok())
        } else {
            !host.is_empty()
                && host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
        };
        let port = authority.port_u16();
        if uri.scheme_str() != Some("https")
            || uri.path() != "/"
            || uri.query().is_some()
            || text.contains(['@', '#', '\\'])
            || !valid_host
            || port == Some(0)
            || (authority.as_str().len() != host.len() && port.is_none())
        {
            return Err(invalid());
        }
        let authority = match port {
            None | Some(443) => host,
            Some(port) => format!("{host}:{port}"),
        };
        Ok(Self(format!("https://{authority}")))
    }

    pub fn authority(&self) -> &str {
        &self.0["https://".len()..]
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[test]
fn a_single_label_origin_is_canonical_only_without_the_default_port() {
    let canonical = |text: &str| Origin::parse(text).is_ok_and(|origin| origin.to_string() == text);
    assert!(canonical("https://registry:8443"));
    assert!(!canonical("https://registry:443"));
}
