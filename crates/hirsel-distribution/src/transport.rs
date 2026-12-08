use crate::{ArchiveLimits, Code, Digest, Failure, Plan, Result, Tag, fsx, statements::Class};
use rustix::fs::{Mode, OFlags, open, openat};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};
use ureq::{Agent, http::Uri};

const TAGGED_ASSETS: &str = "https://github.com/hirsel-lang/hirsel/releases/download";
const ROLLING_ASSETS: &str = "https://dl.hirsel.ai/assets";

enum Assets {
    Published,
    Https(String),
    Directory {
        path: PathBuf,
        pinned: OnceLock<File>,
    },
}

/// Where release assets are downloaded from. Signed records always come from
/// the published catalog, whichever asset source is in use.
pub struct ReleaseSource {
    assets: Assets,
    agent: OnceLock<std::result::Result<Agent, hirsel_http::NoTrustRoots>>,
}

impl ReleaseSource {
    pub fn published() -> Self {
        Self::new(Assets::Published)
    }

    pub fn pinned_https(base: &str) -> Result<Self> {
        let uri: Uri = base.parse().map_err(|_| invalid_base())?;
        if uri.scheme_str() != Some("https")
            || uri.authority().is_none_or(|auth| {
                auth.host().is_empty()
                    || auth.as_str().contains(['@', '%'])
                    || (auth.as_str() != auth.host() && auth.port().is_none())
            })
            || uri.query().is_some()
            || base.contains('#')
            || !unambiguous_path(uri.path())
            || !uri.path().split('%').skip(1).all(|escape| {
                escape
                    .get(..2)
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                    .is_some_and(|byte| {
                        !byte.is_ascii_control()
                            && !matches!(byte, b'/' | b'\\' | b'.' | b'%' | b'?' | b'#')
                    })
            })
        {
            return Err(invalid_base());
        }
        Ok(Self::new(Assets::Https(base.trim_end_matches('/').into())))
    }

    pub fn pinned_directory(directory: &Path) -> Result<Self> {
        Ok(Self::new(Assets::Directory {
            path: directory.into(),
            pinned: OnceLock::from(open_pinned_directory(directory)?),
        }))
    }

    pub(crate) fn mirror(base: &OsStr, field: &'static str) -> Result<Self> {
        let parse = || {
            let base = base.to_str().ok_or_else(invalid_base)?;
            let Some(path) = base.strip_prefix("file://") else {
                return Self::pinned_https(base);
            };
            if !path.starts_with('/') || !unambiguous_path(path) || path.contains('%') {
                return Err(invalid_base());
            }
            // Offline, inspection and retained-generation paths need no mirror I/O.
            Ok(Self::new(Assets::Directory {
                path: PathBuf::from(path),
                pinned: OnceLock::new(),
            }))
        };
        parse().map_err(|error| Failure::input(field, format!("{field}: {}", error.detail)))
    }

    fn new(assets: Assets) -> Self {
        Self {
            assets,
            agent: Default::default(),
        }
    }

    #[cfg(test)]
    fn pinned_https_with_roots(base: &str, tls: ureq::tls::TlsConfig) -> Result<Self> {
        let source = Self::pinned_https(base)?;
        let agent = Agent::config_builder()
            .proxy(None)
            .tls_config(tls)
            .build()
            .new_agent();
        source.set_test_agent(agent);
        Ok(source)
    }

    #[cfg(test)]
    pub(crate) fn set_test_agent(&self, agent: Agent) {
        assert!(self.agent.set(Ok(agent)).is_ok());
    }

    /// Stream the release archive into `file` and check its compressed
    /// digest. Admission rechecks the descriptor before parsing.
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
            Assets::Directory { path, pinned } => {
                let directory = if let Some(directory) = pinned.get() {
                    directory
                } else {
                    let directory = open_pinned_directory(path)?;
                    pinned.get_or_init(|| directory)
                };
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
                            format!(
                                "local release mirror is missing {name} for {}",
                                tag.canonical()
                            ),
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
        let agent = self
            .agent
            .get_or_init(hirsel_http::release_agent)
            .as_ref()
            .map_err(|error| Failure::new(Code::InvalidInput, format!("{name}: {error}")))?;
        let mut request = agent.get(url).header("accept-encoding", "identity");
        if let Some(token) = bearer {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let mirror = matches!(self.assets, Assets::Https(_));
        let mut request = hirsel_http::release_request(request);
        if mirror {
            request = request.config().max_redirects(0).build();
        }
        let response = request
            .call()
            .map_err(|error| request_failure(name, error))?;
        match response.status().as_u16() {
            200 => {}
            status @ 300..=399 if mirror => {
                return Err(Failure::new(
                    Code::Unavailable,
                    format!("{name}: release mirror refused HTTP redirect {status}"),
                ));
            }
            404 => {
                return Err(Failure::new(
                    Code::ReleaseMissing,
                    if mirror {
                        format!("release mirror is missing {name} (HTTP 404)")
                    } else {
                        format!("{name} returned HTTP 404")
                    },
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

fn invalid_base() -> Failure {
    Failure::input(
        "asset-base",
        "expected an HTTPS URL or an absolute physical file URL without userinfo, query, fragment, traversal or ambiguous separators",
    )
}

fn unambiguous_path(path: &str) -> bool {
    !path.contains(['\\', '?', '#'])
        && !path.contains("//")
        && !path.bytes().any(|byte| byte.is_ascii_control())
        && !path.split('/').any(|part| matches!(part, "." | ".."))
}

fn open_pinned_directory(path: &Path) -> Result<File> {
    let mut parts = path.components();
    let invalid = || {
        Failure::input(
            "asset-base",
            "local release directory must be absolute and physical",
        )
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid());
    }
    let mut directory =
        open("/", fsx::DIR, Mode::empty()).map_err(fsx::fs("open local release directory"))?;
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(invalid());
        };
        directory = fsx::open_dir(&directory, name).map_err(|error| {
            Failure::filesystem(
                &format!(
                    "open physical release mirror directory {}",
                    crate::display_path(path)
                ),
                error.into(),
            )
        })?;
    }
    Ok(directory.into())
}

fn supported_host(target: &str) -> Result<()> {
    const HOST_ASSETS: &[&str] = &[
        "x86_64-unknown-linux-gnu",
        "aarch64-unknown-linux-gnu",
        "aarch64-apple-darwin",
    ];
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
        Error::Io(error) if hirsel_http::is_tls_io_error(&error) => {
            "TLS verification or handshake failed"
        }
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
