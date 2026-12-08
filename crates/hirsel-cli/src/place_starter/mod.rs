use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hirsel_cli_args::{DevTokenOption, Request};
use hirsel_core_syntax::{ParseMode, format_generated};
use hirsel_pkg::package_manifest::name::Version;
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const TOKEN_LIFETIME: u64 = 600;
const TOKEN_SUBJECT: &str = "local";
const WEB_INDEX: &str = "web/dist/index.html";
pub(crate) const SDK_OUTPUT: &str = "web/dist/sdk/main";
pub(super) const ISSUER_KEY: &str = ".dev-issuer.jwk";
pub(super) const GITIGNORE: &str =
    "program\n.hirsel-debug/\n.hirsel-dev/\nweb/dist/sdk/\n.dev-issuer.jwk\n";

pub(super) struct Starter {
    key: IssuerKey,
    auth: String,
    manifest: String,
    main: String,
    tests: String,
}

#[derive(Deserialize, Serialize)]
struct IssuerKey {
    kty: String,
    crv: String,
    x: String,
    d: String,
}

impl Starter {
    pub(super) fn new(name: &str, version: &Version) -> io::Result<Self> {
        let mut seed = [0; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_| io::Error::other("could not generate the local issuer key"))?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| io::Error::other("could not read the generated issuer key"))?;
        let public_key = URL_SAFE_NO_PAD.encode(pair.public_key().as_ref());
        let auth = include_str!("auth.hirsel").replace("LOCAL_PUBLIC_KEY", &public_key);
        // The checked-in starter declares the minimum base; a new project declares
        // the running toolchain's minimum (MIN-1).
        let minimum = hirsel_pkg::installed::running_version()?.new_package_minimum();
        let base = hirsel_core_ids::hirsel_version::Core::minimum_base();
        let manifest = include_str!("hirsel.hcfg")
            .replacen("name: \"local/app\",", &format!("name: \"{name}\","), 1)
            .replacen(
                "version: \"1.0.0\",",
                &format!("version: \"{version}\","),
                1,
            )
            .replacen(
                &format!("min_hirsel: \"{base}\""),
                &format!("min_hirsel: \"{minimum}\""),
                1,
            );
        let key = IssuerKey {
            kty: "OKP".into(),
            crv: "Ed25519".into(),
            x: public_key,
            d: URL_SAFE_NO_PAD.encode(seed),
        };
        Ok(Self {
            key,
            auth: format_generated("auth.hirsel", &auth, ParseMode::Source)?,
            manifest: format_generated("hirsel.hcfg", &manifest, ParseMode::Data)?,
            main: format_generated(
                "main.hirsel",
                include_str!("main.hirsel"),
                ParseMode::Source,
            )?,
            tests: format_generated(
                "tests.hirsel",
                include_str!("tests.hirsel"),
                ParseMode::Source,
            )?,
        })
    }

    pub(super) fn files(&self) -> Vec<(&'static str, &str)> {
        vec![
            ("hirsel.hcfg", self.manifest.as_str()),
            ("main.hirsel", self.main.as_str()),
            ("auth.hirsel", self.auth.as_str()),
            ("tests.hirsel", self.tests.as_str()),
            (WEB_INDEX, include_str!("web/index.html")),
            ("web/dist/session.js", include_str!("web/session.js")),
            ("web/dist/app.js", include_str!("web/app.js")),
        ]
    }

    pub(super) fn write_key(&self, directory: &Path) -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.join(ISSUER_KEY))?;
        serde_json::to_writer(&mut file, &self.key)?;
        file.write_all(b"\n")
    }
}

pub(crate) fn print_token(request: Request<DevTokenOption>) -> io::Result<()> {
    let mut lifetime = TOKEN_LIFETIME;
    let mut subject = TOKEN_SUBJECT;
    for option in &request.options {
        match option {
            DevTokenOption::TokenLifetime(seconds) => {
                lifetime = seconds
                    .parse::<u64>()
                    .ok()
                    .filter(|seconds| (1..=3600).contains(seconds))
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "--lifetime must be a whole number from 1 to 3600 seconds",
                        )
                    })?;
            }
            DevTokenOption::TokenSubject(id) => {
                if !(1..=64).contains(&id.len()) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "--subject must be between 1 and 64 UTF-8 bytes",
                    ));
                }
                subject = id;
            }
        }
    }
    let directory = Path::new(request.positional.as_deref().unwrap_or("."));
    writeln!(
        hirsel_guard::output::stdout().lock(),
        "{}",
        mint_token(directory, subject, lifetime)?
    )
}

pub(crate) fn is_local(directory: &Path) -> bool {
    directory
        .join(ISSUER_KEY)
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
        && directory.join(WEB_INDEX).is_file()
}

pub(crate) fn announce_sign_in(directory: &Path, origin: &str, arguments: &[String]) {
    if !arguments
        .windows(2)
        .any(|pair| pair[0] == "--origin" && pair[1] == origin)
    {
        return;
    }
    match dev_token(directory) {
        Ok(Some(token)) => println!("Sign in {origin}/#dev-token={token}"),
        Ok(None) => {}
        Err(error) => eprintln!("hirsel dev: could not mint a local sign-in: {error}"),
    }
}

fn dev_token(directory: &Path) -> io::Result<Option<String>> {
    match fs::symlink_metadata(directory.join(ISSUER_KEY)) {
        Ok(meta) if meta.is_file() => {
            mint_token(directory, TOKEN_SUBJECT, TOKEN_LIFETIME).map(Some)
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn mint_token(directory: &Path, subject: &str, lifetime: u64) -> io::Result<String> {
    let path = directory.join(ISSUER_KEY);
    let key_file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    let metadata = key_file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local dev issuer file",
        ));
    }
    // SAFETY: geteuid reads process credentials and takes no pointer arguments.
    let uid = unsafe { libc::geteuid() };
    if metadata.uid() != uid || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} must be owned by the effective user with no group or other permissions. Set owner-only permissions with chmod 600.",
                path.display(),
            ),
        ));
    }
    let invalid_key = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a valid Ed25519 private JWK", path.display()),
        )
    };
    let key: IssuerKey = serde_json::from_reader(key_file).map_err(|_| invalid_key())?;
    if key.kty != "OKP" || key.crv != "Ed25519" {
        return Err(invalid_key());
    }
    let seed = URL_SAFE_NO_PAD.decode(key.d).map_err(|_| invalid_key())?;
    let public_key = URL_SAFE_NO_PAD.decode(key.x).map_err(|_| invalid_key())?;
    let pair =
        Ed25519KeyPair::from_seed_and_public_key(&seed, &public_key).map_err(|_| invalid_key())?;
    let expiry = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs()
        + lifetime;
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","kid":"local"}"#);
    let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({
        "iss": "https://place.local.invalid",
        "aud": "place-starter",
        "sub": subject,
        "exp": expiry,
    }))?);
    let message = format!("{header}.{claims}");
    let signature = URL_SAFE_NO_PAD.encode(pair.sign(message.as_bytes()).as_ref());
    Ok(format!("{message}.{signature}"))
}
