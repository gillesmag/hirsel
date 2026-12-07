use super::contract::{Refusal, Result};
use super::signer::{self, Intent, Signers};
use hirsel_envelope::{ExitClass, RefusalCode};
use hirsel_pkg_registry::registry_verify::{Grant, Role};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

mod keys;
mod proof;

pub(super) use keys::{Paths, recovery_key};

pub(super) struct Enrollment {
    pub(super) grants: Vec<Grant>,
    pub(super) wire: Value,
    pub(super) proof: Value,
    pub(super) visible: bool,
    pub(super) paths: Paths,
    pub(super) owner_subject: Value,
    pub(super) recovery_subject: Option<Value>,
    local_owner: Option<signer::keys::Key>,
    pending_line: Option<(String, String)>,
    proof_signer: Option<Value>,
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
        Self::plan_with_grants(signers, http, origin, scope, dry_run, no_recovery, &[])
    }

    pub(super) fn plan_with_grants(
        signers: &Signers,
        http: &ureq::Agent,
        origin: &str,
        scope: &str,
        dry_run: bool,
        no_recovery: bool,
        additional: &[Grant],
    ) -> Result<Self> {
        if scope.starts_with("k.hirsel.ai/") {
            return Err(Refusal::refused(
                RefusalCode::RegistryEnrollmentRefused,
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
        merge_grants(&mut grants, additional)?;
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
            proof_signer: channel.publisher().cloned(),
            pending_line: (!visible).then(|| (scope.to_owned(), line)),
        })
    }

    pub(super) fn self_certifying(
        signers: &Signers,
        dry_run: bool,
        no_recovery: bool,
        additional: &[Grant],
    ) -> Result<(String, Self)> {
        let owner_seed = keys::seed()?;
        let owner = signer::keys::Key::mldsa65(owner_seed);
        let owner_subject = owner.subject();
        let recovery_seed = (!no_recovery).then(keys::seed).transpose()?;
        let recovery_subject = recovery_seed.map(|seed| signer::keys::Key::mldsa65(seed).subject());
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
        if let Some(subject) = signers.enrollment_subjects().into_iter().next() {
            grants.push(Grant {
                subject,
                role: Role::Publisher {
                    packages: None,
                    advise: false,
                },
            });
        }
        merge_grants(&mut grants, additional)?;
        let wire = grant_wire(&grants);
        let canonical = serde_json::to_vec(&wire).map_err(Refusal::internal)?;
        let digest =
            hirsel_core_ids::ContentHash::of_parts("hirsel.key-scope.v1", [canonical.as_slice()]);
        let scope = format!("k.hirsel.ai/{}", &keys::base32(&digest.0)[..26]);
        let paths = Paths::for_scope(&scope)
            .ok_or_else(|| Refusal::usage("enrollment needs an absolute XDG_DATA_HOME or HOME"))?;
        if !dry_run {
            keys::write_seed(&paths.owner, &keys::owner_pem(&owner_seed))?;
            if let Some(seed) = recovery_seed {
                keys::write_seed(&paths.recovery, &keys::recovery_code(&seed))?;
            }
        }
        Ok((
            scope,
            Self {
                grants,
                wire,
                proof: json!({"channel": "self-certified"}),
                visible: true,
                paths,
                owner_subject,
                recovery_subject,
                local_owner: Some(owner),
                pending_line: None,
                proof_signer: None,
            },
        ))
    }

    pub(super) fn refresh_proof(&mut self, http: &ureq::Agent) -> Result<()> {
        if let Some((scope, line)) = &self.pending_line {
            let channel = proof::Channel::find(http, scope, &[])?;
            (self.proof, self.visible) = channel.verify_line(http, line)?;
        }
        Ok(())
    }

    pub(super) fn pending(&self) -> Refusal {
        Refusal::new(
            ExitClass::Pending,
            RefusalCode::RegistryPendingProof,
            "the scope needs the enrollment proof shown in the plan",
        )
        .field("proof", self.proof.clone())
        .field("store", json!(self.paths.owner.display().to_string()))
    }

    pub(super) fn sign(
        &self,
        signers: &mut Signers,
        intent: &Intent<'_>,
        action: hirsel_pkg_registry::registry_verify::Action<'_>,
        http: &ureq::Agent,
    ) -> Result<signer::Signed> {
        match &self.local_owner {
            Some(owner) => signer::sign_genesis_owner(owner, intent, &self.paths.owner)
                .map_err(Refusal::internal),
            None => signers
                .authorize(
                    intent,
                    self.grants
                        .iter()
                        .find(|grant| self.proof_signer.as_ref() == Some(&grant.subject))
                        .map_or(&[], std::slice::from_ref),
                    action,
                    Some(http),
                )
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

fn merge_grants(grants: &mut Vec<Grant>, additional: &[Grant]) -> Result<()> {
    let mut supplied = std::collections::BTreeSet::new();
    for grant in additional {
        let key = grant.subject.to_string();
        if !supplied.insert(key) {
            return Err(Refusal::usage("an enrollment grants each subject once"));
        }
        grants.retain(|held| held.subject != grant.subject);
        grants.push(grant.clone());
    }
    grants.sort_by_cached_key(|grant| grant.subject.to_string());
    Ok(())
}
