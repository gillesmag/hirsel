use super::signer::{self, Intent, Signers};
use hirsel_cli_args::agent_contract::{Exit, Refusal, Result};
use hirsel_pkg::registry_verify::{Grant, Role};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod keys;
mod proof;

pub(super) use keys::Paths;

pub(super) struct Enrollment {
    pub(super) grants: Vec<Grant>,
    pub(super) wire: Value,
    pub(super) proof: Value,
    pub(super) visible: bool,
    pub(super) paths: Paths,
    pub(super) owner_subject: Value,
    pub(super) recovery_subject: Option<Value>,
    local_owner: Option<signer::keys::Key>,
}

impl Enrollment {
    pub(super) fn plan(
        signers: &Signers,
        http: &ureq::Agent,
        origin: &str,
        scope: &str,
        dry_run: bool,
        no_recovery: bool,
    ) -> Result<Self> {
        if scope.starts_with("k.hirsel.ai/") {
            return Err(Refusal::refused(
                "enrollment-refused",
                "enroll a self-certifying scope before publishing",
            ));
        }
        let paths = Paths::for_scope(scope)
            .ok_or_else(|| Refusal::usage("enrollment needs an absolute XDG_DATA_HOME or HOME"))?;
        let candidates = signers.enrollment_subjects();
        let channel = proof::Channel::find(http, scope, &candidates)?;
        let owner = paths.owner(dry_run)?;
        let owner_subject = owner.subject();
        let recovery_subject = if no_recovery {
            None
        } else {
            Some(paths.recovery(dry_run)?.subject())
        };
        let mut grants = vec![Grant {
            subject: owner_subject.clone(),
            role: Role::Owner,
        }];
        if let Some(subject) = &recovery_subject {
            grants.push(Grant {
                subject: subject.clone(),
                role: Role::Owner,
            });
        }
        if let Some(subject) = channel.publisher().or_else(|| candidates.first()) {
            grants.push(Grant {
                subject: subject.clone(),
                role: Role::Publisher {
                    packages: None,
                    advise: false,
                },
            });
        }
        grants.sort_by_cached_key(|grant| grant.subject.to_string());
        let wire = grant_wire(&grants);
        let value = json!(["hirsel-enroll-v1", origin, scope, wire]);
        let line = format!(
            "hirsel-enroll={}",
            keys::base32(&Sha256::digest(value.to_string()))
        );
        let (proof, visible) = channel.verify_line(http, &line)?;
        Ok(Self {
            grants,
            wire,
            proof,
            visible,
            paths,
            owner_subject,
            recovery_subject,
            local_owner: channel.publisher().is_none().then_some(owner),
        })
    }

    pub(super) fn pending(&self) -> Refusal {
        Refusal::new(
            Exit::Pending,
            "pending-proof",
            "publish needs the enrollment proof shown in the plan",
        )
        .field("proof", self.proof.clone())
        .field("store", json!(self.paths.owner))
    }

    pub(super) fn sign(
        &self,
        signers: &mut Signers,
        intent: &Intent<'_>,
        action: hirsel_pkg::registry_verify::Action<'_>,
        http: &ureq::Agent,
    ) -> Result<signer::Signed> {
        match &self.local_owner {
            Some(owner) => signer::sign_genesis_owner(owner, intent, &self.paths.owner)
                .map_err(Refusal::internal),
            None => signers
                .authorize(intent, &self.grants, action, Some(http))
                .map_err(super::signer_refusal),
        }
    }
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
