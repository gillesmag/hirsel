use hirsel_cli_output::{ExitClass, Failure, RefusalCode, RetryPolicy};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::net::IpAddr;
use std::time::Duration;
use ureq::http::Uri;

const DEFAULT_ORIGIN: &str = "https://pkg.hirsel.ai";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) struct RegistryOrigin(String);

impl RegistryOrigin {
    pub(crate) fn parse(origin: Option<&str>) -> Result<Self, Failure> {
        let raw = origin.unwrap_or(DEFAULT_ORIGIN);
        if let Ok(origin) = hirsel_pkg::origin::Origin::parse(raw) {
            return Ok(Self(origin.to_string()));
        }
        if let Ok(uri) = raw.parse::<Uri>()
            && uri.scheme_str() == Some("http")
            && uri.path() == "/"
            && uri.query().is_none()
            && !raw.contains(['@', '#', '\\'])
            && let Some(host) = uri.host()
            && host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
            && let Some(authority) = uri.authority()
            && authority.port_u16().is_some_and(|port| port != 0)
        {
            return Ok(Self(format!("http://{authority}")));
        }
        Err(Failure::input(
            "registry_origin",
            "expected an HTTPS registry origin or a loopback HTTP origin with a port",
        ))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn authority(&self) -> &str {
        self.0
            .split_once("://")
            .map_or(&self.0, |(_, authority)| authority)
    }

    pub(crate) fn post<T: DeserializeOwned>(
        &self,
        tool: &str,
        arguments: &Value,
    ) -> Result<Reply<T>, Failure> {
        let https = self.0.starts_with("https:");
        let agent = if https {
            hirsel_http::package_agent(0, Some(0)).map_err(network)?
        } else {
            ureq::Agent::config_builder()
                .proxy(None)
                .build()
                .new_agent()
        };
        let request = agent
            .post(format!("{}/v1/discovery/{tool}", self.0))
            .header("Accept", "application/json")
            .header("Content-Type", "application/json");
        let request = if https {
            hirsel_http::pinned_package_request(request, None)
        } else {
            request
                .config()
                .max_redirects(0)
                .http_status_as_error(false)
                .build()
        };
        let mut reply = request
            .config()
            .timeout_global(Some(REQUEST_TIMEOUT))
            .build()
            .send(arguments.to_string().as_bytes())
            .map_err(network)?;

        let status = reply.status().as_u16();
        let release_head = reply
            .headers()
            .get("hirsel-release-head")
            .and_then(|header| header.to_str().ok())
            .map(str::to_owned);
        let bytes = reply
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_vec()
            .map_err(network)?;
        match status {
            200 => {
                let body = serde_json::from_slice(&bytes).map_err(network)?;
                Ok(Reply { body, release_head })
            }
            404 => Err(Failure::negative(
                RefusalCode::MissingFile,
                "registry target was not found",
            )),
            400 | 422 => {
                let message = serde_json::from_slice::<String>(&bytes)
                    .unwrap_or_else(|_| format!("registry rejected the request (HTTP {status})"));
                Err(Failure::input("registry", message))
            }
            _ => Err(network(format!("registry returned HTTP {status}"))),
        }
    }
}

pub(crate) struct Reply<T> {
    pub body: T,
    pub release_head: Option<String>,
}

pub(crate) fn network(error: impl std::fmt::Display) -> Failure {
    Failure::new(
        RefusalCode::Network,
        ExitClass::Blocked,
        format!("registry discovery unavailable: {error}"),
        RetryPolicy::Read,
        Some("registry".into()),
    )
}
