use super::contract::{Refusal, Result};
use super::signer::{Intent, Signers};
use hirsel_envelope::RefusalCode;
use hirsel_pkg_registry::registry_route::Route;
use hirsel_pkg_registry::registry_verify::{Grant, Hash, Role, grant_set};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod keys;
pub(super) mod proof;

pub(super) use keys::{NewKeys, Paths, recovery_key};

/// The private, no-replace resume record. It contains public subjects only and
/// is installed after the generated keys, before any submission of the intent.
#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Prepared {
    pub(super) scope: String,
    origin: String,
    trust: Hash,
    wire: Value,
    pub(super) owner: Option<Value>,
    pub(super) recovery: Option<Value>,
}

impl Prepared {
    pub(super) fn new(scope: String, route: &Route, grants: &[Grant], keys: &NewKeys) -> Self {
        Self {
            scope,
            origin: route.origin().to_string(),
            trust: route.trust_digest(),
            wire: grant_wire(grants),
            owner: keys.owner.as_ref().map(|key| key.subject()),
            recovery: keys.recovery.as_ref().map(|key| key.subject()),
        }
    }

    pub(super) fn verify(&self, scope: &str, route: &Route) -> Result<Vec<Grant>> {
        if self.scope != scope
            || self.origin != route.origin().to_string()
            || self.trust != route.trust_digest()
        {
            return Err(Refusal::trust(
                "the scope or registry route differs from the prepared enrollment",
            ));
        }
        grant_set(&self.wire)
            .filter(|grants| {
                self.owner.iter().chain(&self.recovery).all(|subject| {
                    subject[0] == "ml-dsa-65"
                        && grants
                            .iter()
                            .any(|g| g.role == Role::Owner && g.subject == *subject)
                }) && (self.owner.is_none() || self.owner != self.recovery)
                    && (!self.scope.starts_with("k.hirsel.ai/")
                        || self.scope == self_certified(&self.wire))
            })
            .ok_or_else(|| Refusal::usage("invalid prepared enrollment grants"))
    }

    pub(super) fn intent(&self) -> Intent<'_> {
        Intent {
            origin: &self.origin,
            action: "enroll",
            scope: &self.scope,
            generation: 0,
            root: None,
            body: self.wire.clone(),
        }
    }

    pub(super) fn line(&self) -> String {
        let value = json!(["hirsel-enroll-v1", self.origin, self.scope, self.wire]);
        format!(
            "hirsel-enroll={}",
            keys::base32(&Sha256::digest(value.to_string()))
        )
    }

    pub(super) fn load_signers(&self, paths: &Paths, signers: &mut Signers) -> Result<()> {
        if let Some(subject) = &self.owner {
            signers.prepared_key(&paths.owner, keys::read_owner(&paths.owner)?, subject)?;
        }
        if let Some(subject) = &self.recovery {
            signers.prepared_key(&paths.recovery, recovery_key(&paths.recovery)?, subject)?;
        }
        Ok(())
    }

    pub(super) fn grants_report(&self, grants: &[Grant], paths: Option<&Paths>) -> Vec<Value> {
        grants
            .iter()
            .map(|grant| {
                let mut row = super::receipt::grant(grant);
                if let Some(paths) = paths {
                    if self.owner.as_ref() == Some(&grant.subject) {
                        row["store"] = json!(paths.owner.display().to_string());
                    }
                    if self.recovery.as_ref() == Some(&grant.subject) {
                        row["recovery"] = json!(paths.recovery.display().to_string());
                    }
                }
                row
            })
            .collect()
    }
}

pub(super) fn self_certified(wire: &Value) -> String {
    let canonical = wire.to_string();
    let digest =
        hirsel_core_ids::ContentHash::of_parts("hirsel.key-scope.v1", [canonical.as_bytes()]);
    format!("k.hirsel.ai/{}", &keys::base32(&digest.0)[..26])
}

pub(super) fn next(scope: &str) -> String {
    if scope.starts_with("k.hirsel.ai/") {
        format!("hirsel registry enroll --resume {scope}")
    } else {
        format!("hirsel registry enroll {scope} --generate-owner --yes")
    }
}

pub(super) fn publisher() -> Role {
    Role::Publisher {
        packages: None,
        advise: false,
    }
}

pub(super) fn canonicalize(grants: &mut [Grant]) -> Result<()> {
    grants.sort_by_cached_key(|grant| grant.subject.to_string());
    if grants
        .windows(2)
        .any(|pair| pair[0].subject == pair[1].subject)
    {
        return Err(Refusal::usage(
            "an enrollment grants each subject once; remove duplicate or conflicting grants",
        ));
    }
    if grants
        .iter()
        .any(|grant| grant.role == Role::Owner && grant.subject[0] == "oidc")
    {
        return Err(Refusal::refused(
            RefusalCode::RegistryOwnerMustBeKey,
            "a CI workflow cannot be an owner",
        ));
    }
    Ok(())
}

pub(super) fn grant_wire(grants: &[Grant]) -> Value {
    Value::Array(
        grants
            .iter()
            .map(|grant| match &grant.role {
                Role::Owner => json!(["owner", grant.subject]),
                Role::Publisher { packages, advise } => json!([
                    "publisher",
                    grant.subject,
                    packages,
                    if *advise {
                        &["advise", "publish"][..]
                    } else {
                        &["publish"][..]
                    },
                ]),
            })
            .collect(),
    )
}
