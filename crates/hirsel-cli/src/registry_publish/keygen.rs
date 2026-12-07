//! Create a registry owner key in the operator's key file.
use super::contract::{self, Outcome, Refusal};
use super::signer::{keys::mldsa65_subject, ssh::fingerprint};
use hirsel_cli_args::{RegistryKeygenOption, Request};
use hirsel_core_net::{key_wrap::SignAlg, sign_key};
use hirsel_envelope::ContractMode;
use serde_json::{Value, json};
use std::fs::{self, File, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

fn create(path: &Path) -> io::Result<Value> {
    let key = sign_key::generate_host(SignAlg::MlDsa65).map_err(|_| {
        io::Error::other("could not generate an ML-DSA-65 key from host randomness")
    })?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(0o600))?;
    file.write_all(key.private_key_pem().as_bytes())?;
    file.sync_all()?;
    Ok(mldsa65_subject(&key.public))
}

pub(crate) fn run(request: Request<RegistryKeygenOption>) -> i32 {
    let machine = request.options.contains(&RegistryKeygenOption::Json);
    let outcome = execute(request.positional);
    contract::render(
        "registry keygen",
        ContractMode::Execute,
        false,
        machine,
        outcome,
    )
}

fn execute(positional: Option<String>) -> contract::Result<Outcome> {
    let Some(path) = positional else {
        return Err(Refusal::usage("registry keygen requires PATH"));
    };
    let subject = match create(Path::new(&path)) {
        Ok(subject) => subject,
        Err(error) => {
            let message = format!("{path}: {error}");
            if error.kind() == io::ErrorKind::AlreadyExists {
                return Err(Refusal::usage(message));
            }
            return Err(Refusal::internal(message));
        }
    };
    let fingerprint = fingerprint(&subject);
    let result = json!({
        "path": path,
        "algorithm": subject[0],
        "fingerprint": fingerprint,
        "public_key": subject[1],
        "subject": subject,
    });
    let human = vec![
        format!("path: {path}"),
        "algorithm: ml-dsa-65".into(),
        format!("fingerprint: {fingerprint}"),
        format!("subject: {subject}"),
    ];
    Ok(Outcome::new(result, Vec::new(), human))
}
