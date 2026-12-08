use super::super::contract::{self, Refusal, Result};
use super::super::signer::ssh;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use hirsel_envelope::RefusalCode;
use serde_json::{Value, json};
use std::io::Read;
use std::time::Duration;

#[derive(Clone, Copy)]
enum Forge {
    GitHub,
    GitLab,
    Forgejo,
}

impl Forge {
    fn named(host: &str) -> Option<(Self, String)> {
        let (kind, base) = match host {
            "github.com" => (Self::GitHub, "https://api.github.com".into()),
            "gitlab.com" => (Self::GitLab, "https://gitlab.com".into()),
            "codeberg.org" | "gitea.com" => (Self::Forgejo, format!("https://{host}")),
            _ => return None,
        };
        Some((kind, base))
    }

    fn declared(declaration: &str, host: &str) -> Result<(Self, String)> {
        let kind = match declaration {
            "github" => Self::GitHub,
            "gitlab" => Self::GitLab,
            "forgejo" => Self::Forgejo,
            _ => {
                return Err(Refusal::refused(
                    RefusalCode::RegistryEnrollmentRefused,
                    "unknown forge declaration",
                ));
            }
        };
        Ok((kind, format!("https://{host}")))
    }

    fn org_url(self, base: &str, tenant: &str) -> String {
        match self {
            Self::GitHub => format!("{base}/orgs/{tenant}"),
            Self::GitLab => format!("{base}/api/v4/groups/{tenant}"),
            Self::Forgejo => format!("{base}/api/v1/orgs/{tenant}"),
        }
    }

    fn user_url(self, base: &str, tenant: &str) -> String {
        match self {
            Self::GitHub => format!("{base}/users/{tenant}"),
            Self::GitLab => format!("{base}/api/v4/users?username={tenant}"),
            Self::Forgejo => format!("{base}/api/v1/users/{tenant}"),
        }
    }

    fn signing_url(self, base: &str, tenant: &str, id: u64) -> Option<String> {
        match self {
            Self::GitHub => Some(format!("{base}/users/{tenant}/ssh_signing_keys")),
            Self::GitLab => Some(format!("{base}/api/v4/users/{id}/keys")),
            Self::Forgejo => None,
        }
    }
}

pub(in crate::registry_publish) enum Channel {
    ForgeKey {
        signer: Value,
        list: &'static str,
    },
    ForgeProfile {
        channel: &'static str,
        url: String,
        field: &'static str,
        text: String,
    },
    Domain {
        host: String,
        dns: [Vec<String>; 2],
    },
}

impl Channel {
    pub(in crate::registry_publish) fn find(
        http: &ureq::Agent,
        scope: &str,
        subjects: &[Value],
    ) -> Result<Self> {
        let (host, tenant) = scope
            .split_once('/')
            .map_or((scope, None), |(host, tenant)| (host, Some(tenant)));
        if let Some(tenant) = tenant
            && let Some((kind, base)) = Forge::named(host)
        {
            return forge(http, kind, &base, host, tenant, subjects);
        }
        let url = format!("https://{host}/.well-known/hirsel-enroll");
        let a = txt(http, "https://cloudflare-dns.com/dns-query", host)?;
        let b = txt(http, "https://dns.google/resolve", host)?;
        if let Some(tenant) = tenant {
            let declaration = |rows: &[String]| {
                rows.iter()
                    .find_map(|row| row.strip_prefix("hirsel-forge=").map(str::to_owned))
            };
            let first = declaration(&a);
            if first != declaration(&b) {
                return Err(Refusal::refused(
                    RefusalCode::RegistryEnrollmentRefused,
                    "DNS resolvers disagree on the forge declaration",
                ));
            }
            if let Some(kind) = first {
                let (kind, base) = Forge::declared(&kind, host)?;
                return forge(http, kind, &base, host, tenant, subjects);
            }
            let document = get(http, &url, "text/plain", 4096)?;
            if let Some(kind) = document
                .as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .and_then(|text| {
                    text.lines()
                        .find_map(|line| line.strip_prefix("hirsel-forge="))
                })
            {
                let (kind, base) = Forge::declared(kind, host)?;
                return forge(http, kind, &base, host, tenant, subjects);
            }
        }
        Ok(Self::Domain {
            host: host.into(),
            dns: [a, b],
        })
    }

    pub(in crate::registry_publish) fn signer(&self) -> Option<&Value> {
        match self {
            Self::ForgeKey { signer, .. } => Some(signer),
            _ => None,
        }
    }

    pub(in crate::registry_publish) fn verify_line(
        &self,
        http: &ureq::Agent,
        line: &str,
    ) -> Result<(Value, bool)> {
        match self {
            Self::ForgeKey { list, .. } => Ok((json!({"channel":"forge-keys","list":list}), true)),
            Self::ForgeProfile {
                channel,
                url,
                field,
                text,
            } => {
                let mut proof = json!({"channel":channel, "line":line,"url":url,"field":field});
                if *channel == "forge-org"
                    && let Some(path) = url.strip_prefix("https://api.github.com/")
                {
                    proof["command"] = json!(format!(
                        r#"gh api -X PATCH {path} -f description="$(gh api {path} -q .description; printf '\n%s' '{line}')""#
                    ));
                }
                Ok((proof, text.lines().any(|found| found == line)))
            }
            Self::Domain { host, dns: [a, b] } => {
                let url = format!("https://{host}/.well-known/hirsel-enroll");
                let mut proof = json!({
                    "line":line, "dns":{"name":format!("_hirsel.{host}."),"type":"TXT"},
                    "https":{"url":url},
                });
                let includes = |rows: &[String]| rows.iter().any(|found| found == line);
                if includes(a) != includes(b) {
                    return Err(Refusal::refused(
                        RefusalCode::RegistryEnrollmentRefused,
                        "DNS resolvers disagree on the enrollment line",
                    ));
                }
                if includes(a) {
                    proof["channel"] = "dns".into();
                    return Ok((proof, true));
                }
                let document = get(http, &url, "text/plain", 4096)?;
                let visible = document
                    .as_deref()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .is_some_and(|text| text.lines().any(|found| found == line));
                proof["channel"] = if visible { "https" } else { "dns-or-https" }.into();
                Ok((proof, visible))
            }
        }
    }
}

fn forge(
    http: &ureq::Agent,
    kind: Forge,
    base: &str,
    host: &str,
    tenant: &str,
    subjects: &[Value],
) -> Result<Channel> {
    let org = kind.org_url(base, tenant);
    if let Some(account) = get_json(http, &org, 65536)? {
        if account["id"].as_u64().is_none_or(|id| id == 0) {
            return Err(unavailable(&org));
        }
        return Ok(Channel::ForgeProfile {
            channel: "forge-org",
            url: org,
            field: "description",
            text: account["description"].as_str().unwrap_or_default().into(),
        });
    }
    let url = kind.user_url(base, tenant);
    let account = get_json(http, &url, 65536)?.unwrap_or(Value::Null);
    let account = match kind {
        Forge::GitLab => {
            let mut matching = account.as_array().into_iter().flatten().filter(|row| {
                row["username"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(tenant))
            });
            let one = matching.next().unwrap_or(&Value::Null);
            if matching.next().is_some() {
                return Err(Refusal::refused(
                    RefusalCode::RegistryEnrollmentRefused,
                    "the forge returned multiple matching accounts",
                ));
            }
            one
        }
        _ => &account,
    };
    let id = account["id"]
        .as_u64()
        .filter(|id| *id != 0)
        .ok_or_else(|| {
            Refusal::refused(
                RefusalCode::RegistryEnrollmentRefused,
                "the scope has no eligible forge account for enrollment proof",
            )
        })?;
    if !subjects.is_empty() {
        if let Some(url) = kind.signing_url(base, tenant, id)
            && let Some(rows) = get_json(http, &url, 16384)?
        {
            let keys = rows
                .as_array()
                .ok_or_else(|| unavailable(&url))?
                .iter()
                .filter(|row| {
                    !matches!(kind, Forge::GitLab)
                        || matches!(
                            row["usage_type"].as_str(),
                            Some("signing" | "auth_and_signing")
                        )
                })
                .filter_map(|row| row["key"].as_str());
            if let Some(signer) = matching_key(subjects, keys) {
                return Ok(Channel::ForgeKey {
                    signer,
                    list: "signing",
                });
            }
        }
        let url = format!("https://{host}/{tenant}.keys");
        if let Some(bytes) = get(http, &url, "text/plain", 16384)? {
            let lines = std::str::from_utf8(&bytes).map_err(|_| unavailable(&url))?;
            if let Some(signer) = matching_key(subjects, lines.lines()) {
                return Ok(Channel::ForgeKey {
                    signer,
                    list: "login",
                });
            }
        }
    }
    let field = if matches!(kind, Forge::Forgejo) {
        "description"
    } else {
        "bio"
    };
    Ok(Channel::ForgeProfile {
        channel: "forge-bio",
        url,
        field,
        text: account[field].as_str().unwrap_or_default().into(),
    })
}

fn matching_key<'a>(subjects: &[Value], lines: impl Iterator<Item = &'a str>) -> Option<Value> {
    let keys: Vec<_> = lines
        .filter_map(|line| {
            let mut words = line.split_ascii_whitespace();
            let kind = words.next()?;
            if !matches!(kind, ssh::ED25519 | ssh::SK_ED25519) {
                return None;
            }
            let blob = BASE64.decode(words.next()?).ok()?;
            let subject = ssh::blob_subject(&blob)?;
            let consistent = (kind == ssh::ED25519 && subject[0] == "ed25519")
                || (kind == ssh::SK_ED25519 && subject[0] == "sk-ed25519");
            consistent.then_some(subject)
        })
        .collect();
    subjects
        .iter()
        .find(|subject| keys.contains(subject))
        .cloned()
}

fn txt(http: &ureq::Agent, resolver: &str, host: &str) -> Result<Vec<String>> {
    let name = format!("_hirsel.{host}");
    let url = format!("{resolver}?name={name}&type=TXT");
    let bytes =
        get(http, &url, "application/dns-json", 65536)?.ok_or_else(|| unavailable(resolver))?;
    let response: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable(resolver))?;
    let owner_is_query = |row: &Value| {
        row["name"]
            .as_str()
            .is_some_and(|asked| asked.trim_end_matches('.') == name)
    };
    if !matches!(response["Status"].as_u64(), Some(0 | 3))
        || response["TC"].as_bool() != Some(false)
        || !response["Question"].as_array().is_some_and(|rows| {
            rows.len() == 1 && rows[0]["type"] == 16 && owner_is_query(&rows[0])
        })
    {
        return Err(unavailable(resolver));
    }
    Ok(response["Answer"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["type"] == 16 && owner_is_query(row))
        .filter_map(|row| row["data"].as_str())
        .flat_map(|data| serde_json::Deserializer::from_str(data).into_iter::<String>())
        .filter_map(std::result::Result::ok)
        .collect())
}

fn get_json(http: &ureq::Agent, url: &str, cap: u64) -> Result<Option<Value>> {
    get(http, url, "application/json", cap)?
        .map(|body| serde_json::from_slice(&body).map_err(|_| unavailable(url)))
        .transpose()
}

fn unavailable(url: &str) -> Refusal {
    Refusal::retry(
        RefusalCode::RegistryForgeUnavailable,
        format!("could not check enrollment proof at {url}"),
        5,
    )
}

fn get(http: &ureq::Agent, url: &str, accept: &str, cap: u64) -> Result<Option<Vec<u8>>> {
    #[cfg(any(test, feature = "publication-fixtures"))]
    let test_url = std::env::var("HIRSEL_TEST_GENESIS_PEER")
        .ok()
        .and_then(|authority| {
            let (_, path) = url.strip_prefix("https://")?.split_once('/')?;
            Some(format!("https://{authority}/{path}"))
        });
    #[cfg(any(test, feature = "publication-fixtures"))]
    let url = test_url.as_deref().unwrap_or(url);
    let response = http
        .get(url)
        .header("accept", accept)
        .header("user-agent", "hirsel")
        .config()
        .timeout_global(Some(Duration::from_secs(5)))
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .call()
        .map_err(|_| unavailable(url))?;
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok());
    let rate_limited = retry.is_some()
        || response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|v| v == "0");
    match response.status().as_u16() {
        200 => {}
        404 => return Ok(None),
        code if code == 429 || code == 403 && rate_limited => {
            return Err(Refusal::retry(
                RefusalCode::RegistryRateLimited,
                format!("enrollment lookup is rate-limited at {url}"),
                contract::retry_after(retry),
            ));
        }
        _ => return Err(unavailable(url)),
    }
    let mut body = Vec::new();
    response
        .into_body()
        .as_reader()
        .take(cap + 1)
        .read_to_end(&mut body)
        .map_err(|_| unavailable(url))?;
    if body.len() as u64 > cap {
        return Err(Refusal::refused(
            RefusalCode::RegistryEnrollmentRefused,
            format!("proof response exceeds {cap} bytes at {url}"),
        ));
    }
    Ok(Some(body))
}
