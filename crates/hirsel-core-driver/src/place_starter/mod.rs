use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use std::{
    fs::OpenOptions,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

pub(super) const ISSUER_KEY: &str = ".dev-issuer.jwk";
pub(super) const GITIGNORE: &str =
    "program\n.hirsel-core/\n.hirsel-debug/\n.hirsel-dev/\n.bindings/\nweb/sdk/\n.dev-issuer.jwk\n";

pub(super) struct Starter {
    key: serde_json::Value,
    auth: String,
}

impl Starter {
    pub(super) fn new() -> io::Result<Self> {
        let mut seed = [0; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_| io::Error::other("could not generate the local issuer key"))?;
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| io::Error::other("could not read the generated issuer key"))?;
        let encode = |bytes: &[u8]| {
            crate::call::base64(bytes)
                .trim_end_matches('=')
                .replace('+', "-")
                .replace('/', "_")
        };
        let public_key = encode(pair.public_key().as_ref());
        let auth = include_str!("auth.hirsel").replace("LOCAL_PUBLIC_KEY", &public_key);
        let key = serde_json::json!({
            "kty": "OKP", "crv": "Ed25519", "x": public_key, "d": encode(&seed),
        });
        Ok(Self { key, auth })
    }

    pub(super) fn files(&self) -> Vec<(&'static str, &str)> {
        vec![
            ("hirsel.hcfg", include_str!("hirsel.hcfg")),
            ("main.hirsel", include_str!("main.hirsel")),
            ("auth.hirsel", self.auth.as_str()),
            ("blobs.hirsel", include_str!("blobs.hirsel")),
            ("tests.hirsel", include_str!("tests.hirsel")),
            ("group.hcfg", include_str!("group.hcfg")),
            ("package.json", include_str!("package.json")),
            ("tsconfig.json", include_str!("tsconfig.json")),
            ("login.mjs", include_str!("login.mjs")),
            ("web/index.html", include_str!("web/index.html")),
            ("web/session.js", include_str!("web/session.js")),
            ("web/app.js", include_str!("web/app.js")),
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
