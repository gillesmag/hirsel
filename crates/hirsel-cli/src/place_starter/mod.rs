use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hirsel_cli_args::{DevTokenOption, Request};
use hirsel_pkg::package_manifest::name::Version;
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const ISSUER_KEY: &str = ".dev-issuer.jwk";
pub(super) const GITIGNORE: &str =
    "program\n.hirsel-debug/\n.hirsel-dev/\nweb/dist/sdk/\n.dev-issuer.jwk\n";

pub(super) struct Starter {
    key: IssuerKey,
    auth: String,
    manifest: String,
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
            auth,
            manifest,
        })
    }

    pub(super) fn files(&self) -> Vec<(&'static str, &str)> {
        vec![
            ("hirsel.hcfg", self.manifest.as_str()),
            ("main.hirsel", include_str!("main.hirsel")),
            ("auth.hirsel", self.auth.as_str()),
            ("tests.hirsel", include_str!("tests.hirsel")),
            ("web/dist/index.html", include_str!("web/index.html")),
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
    let lifetime = match request.options.first() {
        Some(DevTokenOption::TokenLifetime(seconds)) => seconds
            .parse::<u64>()
            .ok()
            .filter(|seconds| (1..=3600).contains(seconds))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "--lifetime must be a whole number from 1 to 3600 seconds",
                )
            })?,
        None => 600,
    };
    let path = Path::new(request.positional.as_deref().unwrap_or(".")).join(ISSUER_KEY);
    let bytes = fs::read(&path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    let invalid_key = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a valid Ed25519 private JWK", path.display()),
        )
    };
    let key: IssuerKey = serde_json::from_slice(&bytes).map_err(|_| invalid_key())?;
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
        "sub": "local",
        "exp": expiry,
    }))?);
    let message = format!("{header}.{claims}");
    let signature = URL_SAFE_NO_PAD.encode(pair.sign(message.as_bytes()).as_ref());
    writeln!(io::stdout().lock(), "{message}.{signature}")
}
