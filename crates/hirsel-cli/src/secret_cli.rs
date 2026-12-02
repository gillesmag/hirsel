use crate::sealed_store::{self, Vault};
use hirsel_cli_args::{Request, SecretOption as Opt};
use hirsel_core_ids::hex;
use hirsel_core_net::host_envelope::{self, Key, PrivateBytes};
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;

type Error = Box<dyn std::error::Error>;

fn input(limit: usize, password: bool) -> Result<PrivateBytes, Error> {
    let stdin = io::stdin();
    let mut bytes = PrivateBytes::new(Vec::with_capacity(limit + 1));
    if stdin.is_terminal() {
        if !password {
            return Err("supply the binary input on standard input".into());
        }
        bytes = crate::host::secret_prompt::read(limit)?;
    } else {
        stdin
            .lock()
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)?;
    }
    if bytes.is_empty() || bytes.len() > limit {
        return Err("sealed input is empty or too large".into());
    }
    Ok(bytes)
}
fn key(text: &str) -> Result<Key, Error> {
    hex::decode(text)
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| "expected a 32-byte public key in hex".into())
}
pub(crate) fn run(request: Request<Opt>) -> Result<(), Error> {
    let mut state = None;
    let mut context = None;
    let mut recipient = None;
    let mut recovery = None;
    let mut encrypted = false;
    let mut generation = None;
    for opt in request.options {
        match opt {
            Opt::HostState(path) => state = Some(PathBuf::from(path)),
            Opt::Context(name) => context = Some(name),
            Opt::Recipient(value) => recipient = Some(key(&value)?),
            Opt::RecoveryRecipient(value) => recovery = Some(key(&value)?),
            Opt::SecretGeneration(value) => generation = Some(value.parse()?),
            Opt::Encrypted => encrypted = true,
        }
    }
    let command = request.command.name;
    let name = || request.positional.as_deref().ok_or("sealed name required");
    let recipient = || recipient.ok_or("--recipient HEX is required");
    if command == "secret recovery-public" {
        let private = input(32, false)?;
        let key =
            host_envelope::public(&private).map_err(|_| "expected a raw 32-byte recovery key")?;
        println!("{}", hex::encode(&key));
        return Ok(());
    }
    if command == "secret encrypt" {
        if sealed_store::edge_number(name()?).is_some() {
            return Err("use secret edge-key to derive an edge generation".into());
        }
        let blob = sealed_store::encrypt(
            name()?,
            generation.ok_or("--generation N is required")?,
            &recipient()?,
            &input(sealed_store::MAX_VALUE, true)?,
        )?;
        io::stdout().lock().write_all(&blob)?;
        return Ok(());
    }
    let state = match (state, context) {
        (Some(_), Some(_)) => return Err("choose --state or --context".into()),
        (Some(state), None) if command == "secret init" => crate::launcher::private_dir(state)?,
        (Some(state), None) => state,
        (None, context) => crate::operator_cli::secret_state(context.as_deref())?,
    };
    crate::operator::check_state(&state)?;
    let vault = Vault::at(&state);
    match command {
        "secret init" => {
            vault.init(recovery.ok_or("--recovery-recipient HEX is required")?)?;
            println!("{}", vault.status()?);
        }
        "secret status" => println!("{}", vault.status()?),
        "secret recover" => {
            vault.recover(&input(32, false)?)?;
            println!("{}", vault.status()?);
        }
        "secret edge-key" => io::stdout()
            .lock()
            .write_all(&vault.edge_export(name()?.parse()?, &recipient()?)?)?,
        "secret set" | "secret rotate" => {
            let rotate = command == "secret rotate";
            let name = name()?;
            let ciphertext = if encrypted {
                input((sealed_store::MAX_VALUE + 2048) * 2, false)?.to_vec()
            } else {
                if sealed_store::edge_number(name).is_some() {
                    return Err("install an edge-key envelope with --encrypted".into());
                }
                sealed_store::encrypt(
                    name,
                    vault.next(name, rotate)?,
                    &vault.recipient()?,
                    &input(sealed_store::MAX_VALUE, true)?,
                )?
            };
            let generation = vault.install(name, &ciphertext, rotate)?;
            println!("{name} generation {generation}");
        }
        _ => return Err("unknown secret command".into()),
    }
    Ok(())
}
