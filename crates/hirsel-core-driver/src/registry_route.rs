//! Local trust and longest-match routing for scoped packages.

use crate::package_manifest::name::{registry_scope, scoped};
use crate::registry_verify::notes::{Log, Trust, Witnesses};
use crate::registry_verify::{Hash, decode_base64};
use hirsel_config_schema::user_v1::{self, Prefix, Quorum};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use ureq::http::Uri;

#[cfg(test)]
pub(crate) mod laws;

/// An HTTPS origin, with the same authority spelling used in checkpoint origins.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Origin(String);

impl Origin {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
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

    fn authority(&self) -> &str {
        &self.0["https://".len()..]
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone)]
pub(crate) struct Route {
    origin: Origin,
    release: Trust,
    status: Trust,
    legal: Hash,
    digest: Hash,
    preview: bool,
}

impl Route {
    pub(crate) fn origin(&self) -> &Origin {
        &self.origin
    }

    pub(crate) fn trust(&self, log: Log) -> &Trust {
        match log {
            Log::Release => &self.release,
            Log::Status => &self.status,
        }
    }

    pub(crate) fn legal_key(&self) -> Hash {
        self.legal
    }

    pub(crate) fn trust_digest(&self) -> Hash {
        self.digest
    }

    pub(crate) fn preview(&self) -> bool {
        self.preview
    }
}

struct Pin {
    prefix: String,
    url: String,
    release_key: String,
    status_key: String,
    legal_key: String,
    witness_keys: Vec<String>,
    quorum: u8,
}

const PUBLIC_ORIGIN: &str = "https://pkg.hirsel.ai";

impl Pin {
    fn trust(&mut self, origin: Origin) -> Result<Route, String> {
        self.witness_keys.sort_unstable();
        let operator = |key: &str| {
            key.split_once('+')
                .map_or("", |(name, _)| name.split('/').next().unwrap_or(""))
                .to_ascii_lowercase()
        };
        let operators = match (self.quorum, self.witness_keys.as_slice()) {
            (0, []) => None,
            (2, [a, b]) => Some([(operator(a), a), (operator(b), b)]),
            _ => {
                return Err(
                    "expected quorum 2 with two witnesses, or preview quorum 0 with none".into(),
                );
            }
        };
        let trust = |log, key| {
            let witnesses = match &operators {
                None => Witnesses::Preview,
                Some([(a, a_key), (b, b_key)]) => Witnesses::Pinned([(a, a_key), (b, b_key)]),
            };
            Trust::new(origin.authority(), log, key, witnesses).map_err(|error| error.to_string())
        };
        let release = trust(Log::Release, &self.release_key)?;
        let status = trust(Log::Status, &self.status_key)?;
        let legal = decode_base64(&self.legal_key)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("legal-key must be a base64 Ed25519 public key")?;
        let mut digest = Sha256::new();
        digest.update(b"hirsel.registry-trust.v1");
        for field in [&self.release_key, &self.status_key, &self.legal_key]
            .into_iter()
            .chain(&self.witness_keys)
        {
            digest.update((field.len() as u64).to_be_bytes());
            digest.update(field);
        }
        digest.update([self.quorum]);
        let digest = digest.finalize().into();
        Ok(Route {
            origin,
            release: release.in_namespace(digest),
            status: status.in_namespace(digest),
            legal,
            digest,
            preview: self.quorum == 0,
        })
    }
}

#[derive(Default)]
pub(crate) struct Routes(BTreeMap<String, Arc<Route>>);

impl Routes {
    pub(crate) fn load() -> Result<Self, String> {
        Self::from_rows(
            hirsel_pkg::user_config::load()?
                .map(|config| config.routes)
                .unwrap_or_default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn parse(input: &str) -> Result<Self, String> {
        Self::from_rows(hirsel_pkg::user_config::decode(input.as_bytes())?.routes)
    }

    fn from_rows(rows: Vec<user_v1::Route>) -> Result<Self, String> {
        let mut routes = BTreeMap::new();
        let mut origins = BTreeMap::<Origin, Arc<Route>>::new();
        for row in rows {
            let prefix = match row.prefix {
                Prefix::Global => String::new(),
                Prefix::HostPrefix(host) if !host.contains('/') && scoped(&format!("{host}/x")) => {
                    host
                }
                Prefix::Tenant { host, tenant }
                    if !host.contains('/')
                        && !tenant.contains('/')
                        && scoped(&format!("{host}/{tenant}/x")) =>
                {
                    format!("{host}/{tenant}")
                }
                other => return Err(format!("invalid registry prefix {other:?}")),
            };
            let (quorum, witness_keys) = match row.quorum {
                Quorum::Preview => (0, vec![]),
                Quorum::Witnessed { first, second } => (2, vec![first, second]),
            };
            let mut pin = Pin {
                prefix: prefix.clone(),
                url: row.url,
                release_key: row.release_key,
                status_key: row.status_key,
                legal_key: row.legal_key,
                witness_keys,
                quorum,
            };
            if routes.contains_key(&prefix) {
                return Err(format!("duplicate registry prefix {:?}", pin.prefix));
            }
            let route = pin
                .trust(Origin::parse(&pin.url)?)
                .map_err(|reason| format!("registry route {:?}: {reason}", pin.prefix))?;
            let route = match origins.entry(route.origin.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => {
                    if entry.get().digest != route.digest {
                        return Err(format!("contradictory registry trust for {}", route.origin));
                    }
                    entry.get().clone()
                }
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(Arc::new(route)).clone()
                }
            };
            routes.insert(prefix, route);
        }
        Ok(Self(routes))
    }

    pub(crate) fn for_name(&self, name: &str) -> Result<&Route, String> {
        if !scoped(name) {
            return Err(format!("{name:?} is not a canonical scoped package name"));
        }
        let (scope, _) = name.rsplit_once('/').unwrap();
        self.match_scope(scope).ok_or_else(|| no_route(name))
    }

    pub(crate) fn for_scope(&self, scope: &str) -> Result<&Route, String> {
        if !registry_scope(scope) {
            return Err(format!("{scope:?} is not a canonical registry scope"));
        }
        self.match_scope(scope).ok_or_else(|| no_route(scope))
    }

    fn match_scope(&self, scope: &str) -> Option<&Route> {
        let host = scope.split('/').next().unwrap();
        self.0
            .get(scope)
            .or_else(|| self.0.get(host))
            .or_else(|| self.0.get(""))
            .map(AsRef::as_ref)
    }

    pub(crate) fn for_pin(&self, name: &str, origin: &Origin) -> Result<&Route, String> {
        let selected = self.for_name(name)?;
        if selected.origin() != origin {
            return Err(format!(
                "{name}: registry source is pinned to {origin}, but the user route selects {}; change the source explicitly",
                selected.origin()
            ));
        }
        Ok(selected)
    }
}

fn no_route(name: &str) -> String {
    format!(
        "no registry route for {name}: {PUBLIC_ORIGIN} has no built-in trust pins; configure routes in hirsel/config.hcfg"
    )
}
