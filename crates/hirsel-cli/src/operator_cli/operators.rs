//! Local operator key inventory and revocation.
use super::{
    context::Target,
    finite::{ContractMode, Effect, Envelope, Failure},
};
use crate::operator::{Answer, Ask};
use hirsel_cli_args::{OperatorKeysOption, Request};
use hirsel_core_ids::hex;
use ring::digest::{SHA256, digest};

pub(crate) fn fingerprint(key: &[u8]) -> String {
    hex::encode(digest(&SHA256, key).as_ref())
}

pub(crate) fn run(req: Request<OperatorKeysOption>, revoke: bool) -> Result<(), Failure> {
    let mut context = None;
    let mut json = false;
    for option in &req.options {
        match option {
            OperatorKeysOption::Context(name) => context = Some(name.as_str()),
            OperatorKeysOption::Json => json = true,
        }
    }
    let command = if revoke {
        "host operators revoke"
    } else {
        "host operators"
    };
    let wanted = req.positional.as_deref();
    if revoke && !wanted.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Failure::input(
            "fingerprint",
            "expected a full SHA-256 operator fingerprint",
        ));
    }
    let target = Target::resolve(context)?;
    target.state()?;
    let authority = target.authority()?;
    let keys = match target.exchange(authority, &Ask::OperatorKeys)? {
        Answer::OperatorKeys(keys) => keys,
        Answer::Error(c, detail) => return Err(Failure::authority(c, detail)),
        _ => return Err(Failure::damaged("expected operator key inventory")),
    };
    if keys.iter().any(|key| key.len() != 32) {
        return Err(Failure::damaged("invalid enrolled key length"));
    }
    if let Some(wanted) = wanted {
        let key = keys
            .iter()
            .find(|key| wanted.eq_ignore_ascii_case(&fingerprint(key)))
            .ok_or_else(|| Failure::input("fingerprint", "operator key is not enrolled"))?;
        match target.exchange(authority, &Ask::SetOperatorKey(key.clone(), false))? {
            Answer::OperatorKey(confirmed, false) if confirmed == *key => (),
            Answer::Error(c, detail) => return Err(Failure::authority(c, detail)),
            _ => {
                return Err(Failure::damaged(
                    "expected revocation acknowledgment for the selected key",
                ));
            }
        }
        if json {
            let mut env = Envelope::read(command);
            env.contract = ContractMode::Execute;
            env.set_result(serde_json::json!({"revoked": fingerprint(key)}));
            env.set_outcome("Revoked", Effect::Committed);
            env.render(true);
        } else {
            println!("Revoked {}", fingerprint(key));
        }
    } else {
        let fingerprints: Vec<_> = keys.iter().map(|key| fingerprint(key)).collect();
        if json {
            let mut env = Envelope::read(command);
            env.set_result(serde_json::json!({"keys": fingerprints}));
            env.render(true);
        } else {
            for fingerprint in fingerprints {
                println!("{fingerprint}");
            }
        }
    }
    Ok(())
}
