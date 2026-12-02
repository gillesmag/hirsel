//! Create a registry owner key in the operator's key file.
use super::signer::{keys::mldsa65_subject, ssh::fingerprint};
use hirsel_cli_args::{RegistryKeygenOption, Request};
use hirsel_core_net::{key_wrap::SignAlg, sign_key};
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

fn refuse(code: &str, message: &str, machine: bool) {
    if machine {
        println!("{}", json!({"ok": false, "code": code, "message": message}));
    } else {
        eprintln!("registry keygen: {message}");
    }
}

pub(crate) fn usage(message: &str, machine: bool) -> i32 {
    refuse("usage", message, machine);
    2
}

pub(crate) fn run(request: Request<RegistryKeygenOption>) -> i32 {
    let machine = request.options.contains(&RegistryKeygenOption::Json);
    let Some(path) = request.positional else {
        return usage("registry keygen requires PATH", machine);
    };
    let subject = match create(Path::new(&path)) {
        Ok(subject) => subject,
        Err(error) => {
            let message = format!("{path}: {error}");
            if error.kind() == io::ErrorKind::AlreadyExists {
                return usage(&message, machine);
            }
            refuse("internal", &message, machine);
            return 1;
        }
    };
    let fingerprint = fingerprint(&subject);
    if machine {
        println!(
            "{}",
            json!({
                "path": path, "algorithm": subject[0], "fingerprint": fingerprint,
                "public_key": subject[1], "subject": subject,
            })
        );
    } else {
        println!(
            "path: {path}\nalgorithm: ml-dsa-65\nfingerprint: {fingerprint}\nsubject: {subject}"
        );
    }
    0
}
