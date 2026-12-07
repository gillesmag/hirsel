//! Local trust and longest-match routing for scoped packages.

use crate::origin::Origin;
use crate::package_manifest::name::{registry_scope, scoped};
use crate::registry_verify::notes::{Log, Trust, Witnesses};
use crate::registry_verify::{Hash, decode_base64};
use hirsel_config_schema::launch::{self as settings, Assignments, Number};
use hirsel_config_schema::user_v1::{self, Prefix, Quorum};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct Route {
    origin: Origin,
    release: Trust,
    status: Trust,
    legal: Hash,
    digest: Hash,
    /// The pinned witness operators' names; none for a preview route (quorum 0).
    witnesses: Option<[String; 2]>,
}

impl Route {
    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn trust(&self, log: Log) -> &Trust {
        match log {
            Log::Release => &self.release,
            Log::Status => &self.status,
        }
    }

    pub fn legal_key(&self) -> Hash {
        self.legal
    }

    pub fn trust_digest(&self) -> Hash {
        self.digest
    }

    pub fn preview(&self) -> bool {
        self.witnesses.is_none()
    }

    pub fn witnesses(&self) -> &[String] {
        self.witnesses.as_ref().map_or(&[], |pair| pair.as_slice())
    }
}

struct Pin {
    prefix: String,
    url: String,
    release_key: String,
    status_key: String,
    legal_key: String,
    quorum: Quorum,
}

/// The built-in route's pins: a copy of `deploy/config/registry.json` in `hirsel-lang/registry`.
const PUBLIC: &str = include_str!("public_registry.json");

#[derive(Deserialize)]
struct RegistryDeploy {
    trust: TrustSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrustSpec {
    origin: String,
    release_key: String,
    status_key: String,
    legal_key: String,
    witness: WitnessPolicy,
}

#[derive(Deserialize)]
enum WitnessPolicy {
    Preview,
    Witnessed(WitnessPair),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WitnessPair {
    first: WitnessEndpoint,
    second: WitnessEndpoint,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WitnessEndpoint {
    key: String,
    url: String,
}

impl Pin {
    fn public(raw: &str) -> Result<Self, String> {
        let RegistryDeploy { trust } = serde_json::from_str(raw)
            .map_err(|error| format!("invalid built-in registry deployment: {error}"))?;
        let quorum = match trust.witness {
            WitnessPolicy::Preview => Quorum::Preview,
            WitnessPolicy::Witnessed(WitnessPair { first, second }) => {
                let https = |url: &str| {
                    url.starts_with("https://")
                        && !url.contains(['@', '#', '?'])
                        && url
                            .parse::<ureq::http::Uri>()
                            .ok()
                            .is_some_and(|uri| uri.host().is_some_and(|host| !host.is_empty()))
                };
                if !https(&first.url) || !https(&second.url) || first.url == second.url {
                    return Err("invalid or duplicate built-in witness URL".into());
                }
                Quorum::Witnessed {
                    first: first.key,
                    second: second.key,
                }
            }
        };
        Ok(Self {
            prefix: String::new(),
            url: trust.origin,
            release_key: trust.release_key,
            status_key: trust.status_key,
            legal_key: trust.legal_key,
            quorum,
        })
    }

    fn trust(&self, origin: Origin, freshness: u64) -> Result<Route, String> {
        let operator = |key: &str| {
            key.split_once('+')
                .map_or("", |(name, _)| name.split('/').next().unwrap_or(""))
                .to_ascii_lowercase()
        };
        let operators = match &self.quorum {
            Quorum::Preview => None,
            Quorum::Witnessed { first, second } => {
                let mut keys = [first.as_str(), second.as_str()];
                keys.sort_unstable();
                Some(keys.map(|key| (operator(key), key)))
            }
        };
        let trust = |log, key| {
            let witnesses = match &operators {
                None => Witnesses::Preview,
                Some([(a, a_key), (b, b_key)]) => Witnesses::Pinned([(a, a_key), (b, b_key)]),
            };
            Trust::new(origin.authority(), log, key, witnesses, freshness)
                .map_err(|error| error.to_string())
        };
        let release = trust(Log::Release, &self.release_key)?;
        let status = trust(Log::Status, &self.status_key)?;
        let legal = decode_base64(&self.legal_key)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("legal-key must be a base64 Ed25519 public key")?;
        let mut digest = Sha256::new();
        digest.update(b"hirsel.registry-trust.v1");
        let keys = operators.iter().flatten().map(|(_, key)| *key);
        for field in [self.release_key.as_str(), &self.status_key, &self.legal_key]
            .into_iter()
            .chain(keys)
        {
            digest.update((field.len() as u64).to_be_bytes());
            digest.update(field);
        }
        digest.update([if operators.is_some() { 2 } else { 0 }]);
        let digest = digest.finalize().into();
        Ok(Route {
            origin,
            release: release.in_namespace(digest),
            status: status.in_namespace(digest),
            legal,
            digest,
            witnesses: operators.map(|pair| pair.map(|(name, _)| name)),
        })
    }
}

pub struct Routes {
    entries: BTreeMap<String, Arc<Route>>,
    pub(crate) policy: ClientPolicy,
}

#[derive(Clone, Copy, Debug)]
pub struct ClientPolicy {
    pub age: u64,
    pub freshness: u64,
    pub workers: usize,
    pub silence: std::time::Duration,
}

impl ClientPolicy {
    fn resolve(
        cli: &mut Assignments,
        file: Option<&user_v1::RegistryClient>,
    ) -> Result<Self, String> {
        let mut number = |field: Number, file| {
            let value = settings::merge(field.key, cli.number(field)?, file)?;
            field.check(value.or(field.default).unwrap())
        };
        let workers = number(settings::FETCH_WORKERS, file.and_then(|s| s.fetch_workers))?;
        let frame = crate::package_content::frame_reader_bytes();
        let memory = hirsel_guard::limit().unwrap_or(hirsel_guard::DEFAULT_LIMIT);
        if workers > memory / frame {
            return Err(format!(
                "host.registry.fetch_workers: {workers} frame buffers of {frame} bytes exceed the inherited {memory} bytes"
            ));
        }
        Ok(Self {
            age: number(settings::MIN_AGE, file.and_then(|s| s.min_age_s))?,
            freshness: number(
                settings::WITNESS_FRESH,
                file.and_then(|s| s.witness_fresh_s),
            )?,
            workers: workers as usize,
            silence: std::time::Duration::from_secs(number(
                settings::WORKER_SILENCE,
                file.and_then(|s| s.worker_silence),
            )?),
        })
    }
}

impl Routes {
    pub fn load() -> Result<Self, String> {
        Self::load_with(Assignments::default())
    }

    pub(crate) fn load_with(cli: Assignments) -> Result<Self, String> {
        Self::from_config(hirsel_config_schema::user_config::load()?, cli)
    }

    pub fn policy(&self) -> ClientPolicy {
        self.policy
    }

    pub fn from_config(
        config: Option<user_v1::Config>,
        mut cli: Assignments,
    ) -> Result<Self, String> {
        let file = config
            .as_ref()
            .and_then(|c| c.host.as_ref())
            .and_then(|h| h.registry.as_ref());
        let policy = ClientPolicy::resolve(&mut cli, file)?;
        cli.finish()?;
        let rows = config.map(|c| c.routes).unwrap_or_default();
        let mut pins = Vec::with_capacity(rows.len() + 1);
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
            pins.push(Pin {
                prefix,
                url: row.url,
                release_key: row.release_key,
                status_key: row.status_key,
                legal_key: row.legal_key,
                quorum: row.quorum,
            });
        }
        // A user `Global` row replaces the built-in one; longer prefixes win either way.
        if !pins.iter().any(|pin| pin.prefix.is_empty()) {
            pins.push(Pin::public(PUBLIC)?);
        }
        let mut routes = BTreeMap::new();
        let mut origins = BTreeMap::<Origin, Arc<Route>>::new();
        for pin in pins {
            if routes.contains_key(&pin.prefix) {
                return Err(format!("duplicate registry prefix {:?}", pin.prefix));
            }
            let route = pin
                .trust(Origin::parse(&pin.url)?, policy.freshness)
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
            routes.insert(pin.prefix, route);
        }
        Ok(Self {
            entries: routes,
            policy,
        })
    }

    /// Origins the user has pinned, including the built-in route when it applies.
    pub(crate) fn origins(&self) -> std::collections::BTreeSet<Origin> {
        self.entries
            .values()
            .map(|route| route.origin().clone())
            .collect()
    }

    pub fn for_name(&self, name: &str) -> Result<&Route, String> {
        if !scoped(name) {
            return Err(format!("{name:?} is not a canonical scoped package name"));
        }
        let (scope, _) = name.rsplit_once('/').unwrap();
        Ok(self.match_scope(scope))
    }

    pub fn for_scope(&self, scope: &str) -> Result<&Route, String> {
        if !registry_scope(scope) {
            return Err(format!("{scope:?} is not a canonical registry scope"));
        }
        Ok(self.match_scope(scope))
    }

    /// The longest matching prefix; the `Global` row (user or built-in) always matches.
    fn match_scope(&self, scope: &str) -> &Route {
        let host = scope.split('/').next().unwrap();
        self.entries
            .get(scope)
            .or_else(|| self.entries.get(host))
            .unwrap_or(&self.entries[""])
    }

    pub fn for_pin(&self, name: &str, origin: &Origin) -> Result<&Route, String> {
        let selected = self.for_name(name)?;
        if selected.origin() != origin {
            return Err(format!(
                "{name}: registry source is pinned to {origin}, but its route selects {}; change the source explicitly",
                selected.origin()
            ));
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn public_with(witness: Value) -> Result<Route, String> {
        let mut deploy: Value = serde_json::from_str(PUBLIC).unwrap();
        deploy["trust"]["witness"] = witness;
        let text = serde_json::to_string_pretty(&deploy).unwrap() + "\n";
        let pin = Pin::public(&text)?;
        pin.trust(Origin::parse(&pin.url)?, 86_400)
    }

    fn witness(operator: &str, key: u8, url: &str) -> Value {
        let name = format!("{operator}/witness");
        let mut raw = [key; 33];
        raw[0] = 4;
        let id = Sha256::new()
            .chain_update(&name)
            .chain_update(b"\n")
            .chain_update(raw)
            .finalize();
        let short = u32::from_be_bytes(id[..4].try_into().unwrap());
        use base64::Engine;
        let encoded = base64::prelude::BASE64_STANDARD.encode(raw);
        json!({"key": format!("{name}+{short:08x}+{encoded}"), "url": url})
    }

    #[test]
    fn deployed_witness_policy_is_closed_and_order_independent() {
        let first = witness("first.example", 4, "https://first.example/witness");
        let second = witness("second.example", 5, "https://second.example/witness");
        let pair = |a: &Value, b: &Value| json!({"Witnessed": {"first": a, "second": b}});
        let forward = public_with(pair(&first, &second)).unwrap();
        let reverse = public_with(pair(&second, &first)).unwrap();
        assert_eq!(forward.witnesses(), ["first.example", "second.example"]);
        assert_eq!(forward.trust_digest(), reverse.trust_digest());
        assert_ne!(
            forward.trust_digest(),
            public_with(json!("Preview")).unwrap().trust_digest()
        );

        for invalid in [
            json!("Unknown"),
            json!({"Preview": [first]}),
            json!({"Witnessed": {"first": first}}),
            json!({"Witnessed": {"first": first, "second": second, "third": first}}),
            pair(&first, &first),
            pair(
                &first,
                &witness("FIRST.example", 6, "https://third.example"),
            ),
            pair(
                &first,
                &witness("third.example", 4, "https://third.example"),
            ),
        ] {
            assert!(public_with(invalid.clone()).is_err(), "{invalid}");
        }
        assert!(Pin::public(r#"["https://pkg.hirsel.ai","legal","release","status","preview",[],[],[],"8111",[],[],[]]"#).is_err());
    }
}
