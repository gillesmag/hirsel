//! CI workload signers: a GitHub Actions job, which mints a token per intent, and a GitLab
//! job's fixed-audience token (registry.md §1, Claim profiles).

use super::super::{Failure, METADATA_LIMIT};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::io::Read;

/// What an ID token says about the job that holds it: the parts an `oidc` subject matches.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Workload {
    pub(crate) issuer: String,
    pub(crate) repo_id: String,
    pub(crate) workflow: String,
    pub(crate) environment: Option<String>,
}

impl Workload {
    /// Whether `subject` names this job: equal issuer, repository and workflow, and an
    /// environment that is null or equal to the token's.
    pub(crate) fn matches(&self, subject: &Value) -> bool {
        subject[0] == "oidc"
            && subject[1] == self.issuer.as_str()
            && subject[2] == self.repo_id.as_str()
            && subject[3] == self.workflow.as_str()
            && (subject[4].is_null()
                || self
                    .environment
                    .as_deref()
                    .is_some_and(|env| subject[4] == env))
    }

    /// The subject naming exactly this job and its environment.
    pub(crate) fn subject(&self) -> Value {
        json!([
            "oidc",
            self.issuer,
            self.repo_id,
            self.workflow,
            self.environment
        ])
    }
}

/// The claims of a compact JWS, read without verifying it: the client only reads its own
/// token to learn which grant it can sign as, and the registry verifies it.
pub(crate) fn claims(token: &str) -> Result<serde_json::Map<String, Value>, Failure> {
    let bad = || "the CI ID token is not a compact JWS with a JSON claims object";
    let parts: Vec<&str> = token.split('.').collect();
    if token.len() > METADATA_LIMIT
        || parts.len() != 3
        || !parts.iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    {
        return Err(bad().into());
    }
    let payload = URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| bad())?;
    match serde_json::from_slice(&payload) {
        Ok(Value::Object(claims)) => Ok(claims),
        _ => Err(bad().into()),
    }
}

fn claim<'a>(claims: &'a serde_json::Map<String, Value>, name: &str) -> Result<&'a str, Failure> {
    claims
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("the CI ID token has no {name} claim").into())
}

fn issuer(claims: &serde_json::Map<String, Value>) -> Result<String, Failure> {
    let iss = claim(claims, "iss")?;
    if !iss.starts_with("https://") {
        return Err(format!("the CI ID token's issuer {iss} is not an HTTPS URL").into());
    }
    Ok(iss.to_owned())
}

fn repo_id(claims: &serde_json::Map<String, Value>, name: &str) -> Result<String, Failure> {
    let id = claim(claims, name)?;
    if !id.bytes().all(|b| b.is_ascii_digit()) || id.starts_with('0') {
        return Err(format!("the CI ID token's {name} is not a positive decimal").into());
    }
    Ok(id.to_owned())
}

fn environment(claims: &serde_json::Map<String, Value>) -> Option<String> {
    claims
        .get("environment")
        .and_then(Value::as_str)
        .filter(|env| !env.is_empty())
        .map(str::to_owned)
}

/// The `github` profile: `repository_id`, and `workflow_ref` less `<repository>/` and its last
/// `@` suffix.
pub(crate) fn github(claims: &serde_json::Map<String, Value>) -> Result<Workload, Failure> {
    let repository = claim(claims, "repository")?;
    let workflow = claim(claims, "workflow_ref")?
        .strip_prefix(&format!("{repository}/"))
        .and_then(|path| path.rsplit_once('@'))
        .map(|(path, _)| path)
        .filter(|path| !path.is_empty() && !path.starts_with('/'))
        .ok_or("the GitHub ID token's workflow_ref is not <repository>/<path>@<ref>")?;
    Ok(Workload {
        issuer: issuer(claims)?,
        repo_id: repo_id(claims, "repository_id")?,
        workflow: workflow.to_owned(),
        environment: environment(claims),
    })
}

/// The `gitlab` profile: `project_id`, and `ci_config_ref_uri` less
/// `<issuer host>/<project_path>//` and its last `@` suffix. A merge-request pipeline's
/// `project_id` names the source project, so its token signs nothing.
pub(crate) fn gitlab(claims: &serde_json::Map<String, Value>) -> Result<Workload, Failure> {
    if claims.get("pipeline_source").and_then(Value::as_str) == Some("merge_request_event") {
        return Err(
            "HIRSEL_ID_TOKEN comes from a merge-request pipeline, whose project_id names the source project"
                .into(),
        );
    }
    let issuer = issuer(claims)?;
    let host = issuer["https://".len()..].trim_end_matches('/');
    let project = claim(claims, "project_path")?;
    let workflow = claim(claims, "ci_config_ref_uri")?
        .strip_prefix(&format!("{host}/{project}//"))
        .and_then(|path| path.rsplit_once('@'))
        .map(|(path, _)| path)
        .filter(|path| !path.is_empty() && !path.starts_with('/'))
        .ok_or("the GitLab ID token's ci_config_ref_uri does not name this project's CI file")?;
    Ok(Workload {
        issuer,
        repo_id: repo_id(claims, "project_id")?,
        workflow: workflow.to_owned(),
        environment: environment(claims),
    })
}

/// A GitHub Actions job's token request endpoint.
pub(crate) struct GitHub {
    url: String,
    bearer: String,
}

impl GitHub {
    pub(crate) fn from_env() -> Option<Self> {
        let url = std::env::var("ACTIONS_ID_TOKEN_REQUEST_URL").ok()?;
        let bearer = std::env::var("ACTIONS_ID_TOKEN_REQUEST_TOKEN").ok()?;
        Some(Self { url, bearer })
    }

    /// A token whose single audience is `audience`.
    pub(crate) fn token(&self, agent: &ureq::Agent, audience: &str) -> Result<String, Failure> {
        let failed = || "the GitHub Actions token request failed";
        let separator = if self.url.contains('?') { '&' } else { '?' };
        let url = format!("{}{separator}audience={}", self.url, percent(audience));
        let response = agent
            .get(&url)
            .header("authorization", format!("bearer {}", self.bearer))
            .config()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .call()
            .map_err(|_| failed())?;
        if response.status() != 200 {
            return Err(format!("{} (HTTP {})", failed(), response.status().as_u16()).into());
        }
        let mut body = Vec::new();
        response
            .into_body()
            .as_reader()
            .take(METADATA_LIMIT as u64 + 1)
            .read_to_end(&mut body)
            .map_err(|_| failed())?;
        let token = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|reply| reply["value"].as_str().map(str::to_owned))
            .ok_or_else(failed)?;
        claims(&token)?;
        Ok(token)
    }
}

/// RFC 3986 percent-encoding of everything but unreserved characters.
fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
