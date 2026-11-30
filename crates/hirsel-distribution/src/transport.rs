use crate::release::{Catalog, Pointer, checksum};
use crate::{ArchiveLimits, Channel, Code, Digest, Failure, Plan, Result, Tag, statements::Class};
use rustix::fs::{Mode, OFlags, open, openat};
use sha2::{Digest as _, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};
use tempfile::NamedTempFile;
use ureq::{Agent, config::RedirectAuthHeaders, http::Uri};

const CATALOG: &str = "https://hirsel.ai/releases/v1/channels.json";
const TAGGED_ASSETS: &str = "https://github.com/hirsel-lang/hirsel/releases/download";
const ROLLING_ASSETS: &str = "https://dl.hirsel.ai/assets";
const CATALOG_LIMIT: u64 = 16 * 1024;
const SUMS_LIMIT: u64 = 1024 * 1024;

enum Assets {
    Published,
    Https(String),
    Directory(File),
}

/// Release discovery and download authority. Production discovery always uses
/// the published catalog. Alternative asset sources require an exact pin.
pub struct ReleaseSource {
    assets: Assets,
    agent: std::sync::OnceLock<Agent>,
    catalog: Option<&'static str>,
    #[cfg(test)]
    loopback_http: bool,
}

impl ReleaseSource {
    pub fn published() -> Self {
        Self::new(Assets::Published, Some(CATALOG))
    }

    pub fn pinned_https(base: &str) -> Result<Self> {
        let uri: Uri = base.parse().map_err(|_| invalid_base())?;
        if uri.scheme_str() != Some("https")
            || uri
                .authority()
                .is_none_or(|auth| auth.as_str().contains('@'))
            || uri.query().is_some()
            || base.contains('#')
        {
            return Err(invalid_base());
        }
        Ok(Self::new(
            Assets::Https(base.trim_end_matches('/').into()),
            None,
        ))
    }

    pub fn pinned_directory(directory: &Path) -> Result<Self> {
        if !directory.is_absolute() || directory.canonicalize().as_deref().ok() != Some(directory) {
            return Err(Failure::input(
                "asset-base",
                "local release directory must be absolute and physical",
            ));
        }
        let fd = open(
            directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| Failure::filesystem("open local release directory", error.into()))?;
        Ok(Self::new(Assets::Directory(fd.into()), None))
    }

    fn new(assets: Assets, catalog: Option<&'static str>) -> Self {
        Self {
            assets,
            catalog,
            agent: Default::default(),
            #[cfg(test)]
            loopback_http: false,
        }
    }

    pub fn resolve(&self, channel: &Channel, target: &str) -> Result<Plan> {
        supported_host(target)?;
        let mut catalog = None;
        let (selected, sums_digest) = channel
            .resolve(
                |tag| Ok((tag.clone(), None)),
                |name| {
                    if !matches!(name, "stable" | "latest") {
                        return Err(rolling_requires_signature());
                    }
                    if catalog.is_none() {
                        let url = self.catalog.ok_or_else(|| {
                            Failure::input(
                                "version",
                                "an alternative asset base requires an exact version",
                            )
                        })?;
                        let (body, length) = self.get(url, "release channels")?;
                        let bytes = metadata(body, length, CATALOG_LIMIT, "release channels")?;
                        catalog = Some(Catalog::decode(&bytes)?);
                    }
                    Ok(catalog
                        .as_mut()
                        .unwrap()
                        .take(name)
                        .map(|Pointer { tag, sums_sha256 }| (tag, Some(sums_sha256))))
                },
            )?
            .ok_or_else(|| Failure::new(Code::ReleaseMissing, "the release channel is empty"))?;
        if matches!(self.assets, Assets::Published) && Class::of_tag(&selected).is_rolling() {
            return Err(rolling_requires_signature());
        }
        let asset = selected.asset(target);
        let (body, length) = self.asset(&selected, "SHA256SUMS")?;
        let sums = metadata(body, length, SUMS_LIMIT, "SHA256SUMS")?;
        if sums_digest.is_some_and(|digest| digest != Digest::of(&sums)) {
            return Err(Failure::integrity(format!(
                "SHA256SUMS checksum changed for {}",
                selected.canonical()
            )));
        }
        let sha256 = checksum(&sums, &asset, &selected, target)?;
        Ok(Plan {
            selected,
            target: target.into(),
            sha256,
            asset,
            sums,
        })
    }

    /// Stream one asset into the caller's private scratch directory. The
    /// returned file is positioned at EOF and has passed the compressed digest
    /// check. Admission rechecks the descriptor before parsing.
    pub fn download(
        &self,
        plan: &Plan,
        private: &Path,
        limits: ArchiveLimits,
    ) -> Result<NamedTempFile> {
        let scratch = private
            .symlink_metadata()
            .map_err(|error| Failure::filesystem("inspect download directory", error))?;
        use std::os::unix::fs::MetadataExt;
        if !scratch.is_dir()
            || scratch.mode() & 0o077 != 0
            || scratch.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(Failure::new(
                Code::UnownedPrefix,
                "download directory must be private and owned",
            ));
        }
        let mut file = NamedTempFile::new_in(private)
            .map_err(|error| Failure::filesystem("create archive download", error))?;
        self.download_to(plan, limits, &mut file)?;
        Ok(file)
    }

    pub(crate) fn download_to(
        &self,
        plan: &Plan,
        limits: ArchiveLimits,
        file: &mut impl std::io::Write,
    ) -> Result<()> {
        supported_host(&plan.target)?;
        let asset = plan.selected.asset(&plan.target);
        let (body, length) = self.asset(&plan.selected, &asset)?;
        let digest = stream(body, length, limits.compressed, &asset, file)?;
        if digest != plan.sha256 {
            return Err(Failure::integrity(format!("{asset} checksum mismatch")));
        }
        Ok(())
    }

    pub(crate) fn asset(&self, tag: &Tag, name: &str) -> Result<(Box<dyn Read>, Option<u64>)> {
        let base = match &self.assets {
            Assets::Published if Class::of_tag(tag).is_rolling() => ROLLING_ASSETS,
            Assets::Published => TAGGED_ASSETS,
            Assets::Https(base) => base,
            Assets::Directory(directory) => {
                let fd = openat(
                    directory,
                    name,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(|error| {
                    if error == rustix::io::Errno::NOENT {
                        Failure::new(
                            Code::ReleaseMissing,
                            format!("{} is missing {name}", tag.canonical()),
                        )
                    } else {
                        Failure::filesystem("open local release asset", error.into())
                    }
                })?;
                let file = File::from(fd);
                let meta = file
                    .metadata()
                    .map_err(|error| Failure::filesystem("inspect local release asset", error))?;
                if !meta.is_file() {
                    return Err(Failure::integrity(format!("{name} must be a regular file")));
                }
                return Ok((Box::new(file), Some(meta.len())));
            }
        };
        self.get(
            &format!("{base}/{}/{}", segment(&tag.canonical()), segment(name)),
            name,
        )
    }

    pub(crate) fn get(&self, url: &str, name: &str) -> Result<(Box<dyn Read>, Option<u64>)> {
        self.request(url, name, None)
    }

    /// A bearer credential is sent to `url` only and never to a redirect.
    pub(crate) fn request(
        &self,
        url: &str,
        name: &str,
        bearer: Option<&str>,
    ) -> Result<(Box<dyn Read>, Option<u64>)> {
        let agent = self.agent.get_or_init(|| {
            Agent::config_builder()
                .tls_config(hirsel_http::native_tls())
                .build()
                .new_agent()
        });
        let https_only = true;
        #[cfg(test)]
        let https_only = https_only && !self.loopback_http;
        let mut request = agent.get(url).header("accept-encoding", "identity");
        if let Some(token) = bearer {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = request
            .config()
            .https_only(https_only)
            .max_redirects(5)
            .redirect_auth_headers(RedirectAuthHeaders::Never)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .http_status_as_error(false)
            .build()
            .call()
            .map_err(|error| request_failure(name, error))?;
        match response.status().as_u16() {
            200 => {}
            404 => {
                return Err(Failure::new(
                    Code::ReleaseMissing,
                    format!("{name} returned HTTP 404"),
                ));
            }
            status => {
                return Err(Failure::new(
                    Code::Unavailable,
                    format!("{name} returned HTTP {status}"),
                ));
            }
        }
        if response
            .headers()
            .get("content-encoding")
            .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(Failure::integrity(format!(
                "{name} used an unexpected content encoding"
            )));
        }
        let length = response.body().content_length();
        Ok((Box::new(response.into_body().into_reader()), length))
    }
}

fn rolling_requires_signature() -> Failure {
    Failure::input(
        "version",
        "rolling releases require the signed release catalog",
    )
}

fn invalid_base() -> Failure {
    Failure::input(
        "asset-base",
        "release asset base must be HTTPS without userinfo, query or fragment",
    )
}

fn supported_host(target: &str) -> Result<()> {
    const HOST_ASSETS: &[&str] = &["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"];
    if HOST_ASSETS.contains(&target) {
        Ok(())
    } else {
        Err(Failure::new(
            Code::UnsupportedHost,
            format!("Hirsel does not publish a toolchain for {target}"),
        ))
    }
}

fn segment(value: &str) -> String {
    // SemVer and the fixed asset grammar contain only unreserved bytes and '+'.
    value.replace('+', "%2B")
}

fn request_failure(name: &str, error: ureq::Error) -> Failure {
    use ureq::Error;
    let reason = match error {
        Error::RequireHttpsOnly(_) => "refused a redirect outside HTTPS",
        Error::TooManyRedirects => "exceeded five redirects",
        Error::RedirectFailed => "could not follow redirect",
        Error::Rustls(_) | Error::Tls(_) => "TLS verification or handshake failed",
        Error::Timeout(_) => "request timed out",
        Error::HostNotFound => "could not resolve release host",
        _ => "release request failed",
    };
    Failure::new(Code::Unavailable, format!("{name}: {reason}"))
}

pub(crate) fn metadata(
    body: Box<dyn Read>,
    length: Option<u64>,
    limit: u64,
    name: &str,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream(body, length, limit, name, &mut bytes)?;
    Ok(bytes)
}

pub(crate) fn stream(
    mut body: impl Read,
    length: Option<u64>,
    limit: u64,
    name: &str,
    mut output: impl Write,
) -> Result<Digest> {
    let over_limit = || Failure::integrity(format!("{name} exceeds {limit} bytes"));
    if length.is_some_and(|length| length > limit) {
        return Err(over_limit());
    }
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = body.read(&mut buffer).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData => {
                Failure::integrity(format!("{name} has a truncated or invalid body"))
            }
            io::ErrorKind::Interrupted => {
                Failure::new(Code::Interrupted, format!("{name} transfer interrupted"))
            }
            _ => Failure::new(Code::Unavailable, format!("{name} transfer failed")),
        })?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > limit {
            return Err(over_limit());
        }
        hash.update(&buffer[..n]);
        output
            .write_all(&buffer[..n])
            .map_err(|error| Failure::filesystem("write archive download", error))?;
    }
    if length.is_some_and(|length| count != length) {
        return Err(Failure::integrity(format!("{name} has a truncated body")));
    }
    Ok(Digest::finish(hash))
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
