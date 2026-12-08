//! Forge repository identity and CI workflow installation.

use super::super::contract::{self, Refusal, Result};
use super::super::{
    signer::{self, Signers},
    signer_refusal,
};
use super::{AdminOptions, Receipt, rebind};
use hirsel_envelope::RefusalCode;
use hirsel_pkg::package_manifest::name::scoped;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_sources::PackageSources;
use hirsel_pkg_registry::registry_fetch::now;
use hirsel_pkg_registry::registry_verify::{Grant, Role, valid_subject};
use serde_json::{Value, json};
use sha2::Digest;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

// Network templates aligned with hirsel-lang/setup-hirsel 802b468f.
const CHECKOUT_REV: &str = "de0fac2e4500dabe0009e67214ff5f5447ce83dd";
const SETUP_HIRSEL_REV: &str = "802b468f8889bed97e8bfe5f6ef16ccf0145aa1c";
const DEFAULT_HIRSEL_VERSION: &str = "v0.4.4-pre";
const GITHUB: &str = include_str!("github-publish.yml");
const GITLAB: &str = include_str!("gitlab-publish.yml");
const FORGEJO: &str = include_str!("forgejo-publish.yml");

fn yaml_env(environment: &str) -> String {
    if environment == "release" {
        "release".into()
    } else {
        format!("{environment:?}")
    }
}

fn verified_shell_publish(version: &str, indent: &str) -> String {
    let lines = [
        "set -eu".to_owned(),
        "installer_dir=$(mktemp -d)".to_owned(),
        "trap 'rm -rf \"$installer_dir\"' EXIT".to_owned(),
        format!("release=\"https://github.com/hirsel-lang/hirsel/releases/download/{version}\""),
        "for file in install.sh SHA256SUMS; do".to_owned(),
        "  curl -q --proto '=https' --proto-redir '=https' --max-redirs 5 -fsSL \\".to_owned(),
        "    -o \"$installer_dir/$file\" \"$release/$file\"".to_owned(),
        "done".to_owned(),
        "(".to_owned(),
        "  cd \"$installer_dir\"".to_owned(),
        "  grep -E '^[0-9a-f]{64}  install\\.sh$' SHA256SUMS | sha256sum --check --strict"
            .to_owned(),
        ")".to_owned(),
        "HIRSEL_INSTALL_DIR=\"$installer_dir/hirsel\" sh \"$installer_dir/install.sh\" --no-modify-path"
            .to_owned(),
        "export PATH=\"$installer_dir/hirsel/bin:$PATH\"".to_owned(),
        "hirsel publish --json".to_owned(),
    ];
    lines
        .iter()
        .map(|line| format!("{indent}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_workflow(raw: &str, environment: &str, origin: &str) -> String {
    raw.replace("__CHECKOUT_REV__", CHECKOUT_REV)
        .replace("__SETUP_HIRSEL_REV__", SETUP_HIRSEL_REV)
        .replace("__HIRSEL_VERSION__", DEFAULT_HIRSEL_VERSION)
        .replace("__ENVIRONMENT__", &yaml_env(environment))
        .replace("__ORIGIN__", origin)
        .replace(
            "__SHELL_PUBLISH__",
            &verified_shell_publish("$HIRSEL_VERSION", "      "),
        )
}

#[derive(Clone, Copy)]
enum Forge {
    GitHub,
    GitLab,
    Forgejo,
    SourceHut,
}

struct Repository {
    directory: PathBuf,
    forge: Forge,
    host: String,
    path: String,
}

impl Repository {
    fn current(kind: Option<&str>) -> Result<Self> {
        let origin = git(&["config", "--get", "remote.origin.url"])?;
        let (host, path) = parse_remote(&origin).ok_or_else(|| {
            Refusal::usage("origin must name a forge repository over SSH or HTTPS")
        })?;
        let forge = match (kind.unwrap_or("auto"), host.as_str()) {
            ("auto", "github.com") | ("github", _) => Forge::GitHub,
            ("auto", "gitlab.com") | ("gitlab", _) => Forge::GitLab,
            ("auto", "codeberg.org" | "gitea.com") | ("forgejo", _) => Forge::Forgejo,
            ("auto", "git.sr.ht") | ("sourcehut", _) => Forge::SourceHut,
            _ => {
                return Err(Refusal::usage(
                    "select --forge github, gitlab, forgejo or sourcehut",
                ));
            }
        };
        let directory = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
        Ok(Self {
            directory,
            forge,
            host,
            path,
        })
    }

    fn repo_id(&self, http: &ureq::Agent) -> Result<Option<String>> {
        let url = match self.forge {
            Forge::GitHub if self.host == "github.com" => {
                format!("https://api.github.com/repos/{}", self.path)
            }
            Forge::GitHub => format!("https://{}/api/v3/repos/{}", self.host, self.path),
            Forge::GitLab => format!(
                "https://{}/api/v4/projects/{}",
                self.host,
                self.path.replace('/', "%2F")
            ),
            Forge::Forgejo => format!("https://{}/api/v1/repos/{}", self.host, self.path),
            Forge::SourceHut => return Ok(None),
        };
        let unavailable = || {
            Refusal::retry(
                RefusalCode::RegistryForgeUnavailable,
                "could not read the public repository record",
                1,
            )
        };
        let response = http
            .get(&url)
            .header("user-agent", "hirsel")
            .config()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .call()
            .map_err(|_| unavailable())?;
        let status = response.status().as_u16();
        let retry = contract::retry_after(
            response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok()),
        );
        match status {
            200 => {}
            403 if response.headers().contains_key("retry-after") => {
                return Err(Refusal::retry(
                    RefusalCode::RegistryRateLimited,
                    "the forge limited repository lookups",
                    retry,
                ));
            }
            429 => {
                return Err(Refusal::retry(
                    RefusalCode::RegistryRateLimited,
                    "the forge limited repository lookups",
                    retry,
                ));
            }
            _ => return Err(unavailable()),
        }
        let mut bytes = Vec::new();
        response
            .into_body()
            .as_reader()
            .take(1 << 20)
            .read_to_end(&mut bytes)
            .map_err(|_| unavailable())?;
        let row: Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        let mut matching = row[self.identity_field()]
            .as_str()
            .ok_or_else(unavailable)?;
        if matches!(self.forge, Forge::GitLab) {
            matching = matching.strip_suffix('/').unwrap_or(matching);
        }
        if !matching.eq_ignore_ascii_case(&self.path) {
            return Err(Refusal::trust("the forge returned a different repository"));
        }
        let id = row["id"]
            .as_u64()
            .filter(|id| *id != 0)
            .ok_or_else(unavailable)?;
        Ok(Some(id.to_string()))
    }

    fn identity_field(&self) -> &'static str {
        match self.forge {
            Forge::GitLab => "path_with_namespace",
            _ => "full_name",
        }
    }

    fn workflow(&self) -> &'static str {
        match self.forge {
            Forge::GitHub => ".github/workflows/hirsel-publish.yml",
            Forge::GitLab => ".gitlab-ci.yml",
            Forge::Forgejo => ".forgejo/workflows/hirsel-publish.yml",
            Forge::SourceHut => ".build.yml",
        }
    }

    fn template(&self, environment: &str, origin: &str) -> String {
        match self.forge {
            Forge::GitHub => render_workflow(GITHUB, environment, origin),
            Forge::GitLab => render_workflow(GITLAB, environment, origin),
            Forge::Forgejo => render_workflow(FORGEJO, environment, origin),
            Forge::SourceHut => format!(
                "image: ubuntu/24.04\nsources:\n  - https://{}/{}\ntasks:\n  - publish: |\n      cd {}\n      git describe --tags --exact-match --match 'v*' HEAD || exit 0\n{}\n",
                self.host,
                self.path,
                self.path.rsplit('/').next().expect("repository name"),
                verified_shell_publish(DEFAULT_HIRSEL_VERSION, "      "),
            ),
        }
    }

    fn oidc(&self, id: &str, workflow: &str, environment: Option<&str>) -> Result<Value> {
        let issuer = match self.forge {
            Forge::GitHub if self.host == "github.com" => {
                "https://token.actions.githubusercontent.com".into()
            }
            Forge::GitHub => format!("https://{}/_services/token", self.host),
            Forge::GitLab => format!("https://{}", self.host),
            _ => {
                return Err(Refusal::usage(
                    "that forge needs a signing key instead of an OIDC grant",
                ));
            }
        };
        let value = json!(["oidc", issuer, id, workflow, environment]);
        if !valid_subject(&value) {
            return Err(Refusal::usage("invalid workflow path or environment"));
        }
        Ok(value)
    }
}

pub(super) fn workflow_subject(
    store: &PackageSources,
    workflow: &str,
    environment: Option<&str>,
) -> Result<Value> {
    let repo = Repository::current(None)?;
    let agent = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("forge lookup requires network access"))?;
    let id = repo
        .repo_id(agent)?
        .ok_or_else(|| Refusal::usage("that forge needs a signing key"))?;
    repo.oidc(&id, workflow, environment)
}

pub(super) fn run(mut opts: AdminOptions) -> Result<Receipt> {
    let packages = rebind::labels(opts.labels.as_deref())?;
    let repo = Repository::current(opts.forge.as_deref())?;
    let workspace = Workspace::discover_for(Path::new("."), false)
        .map_err(|_| Refusal::usage("ci init requires a Hirsel package or workspace"))?
        .ok_or_else(|| Refusal::usage("ci init requires a Hirsel package or workspace"))?;
    let scopes: std::collections::BTreeSet<_> = workspace
        .members
        .keys()
        .filter(|id| scoped(&id.name))
        .filter_map(|id| id.name.rsplit_once('/').map(|(scope, _)| scope))
        .collect();
    let scope = scopes
        .first()
        .copied()
        .filter(|_| scopes.len() == 1)
        .ok_or_else(|| {
            Refusal::usage("ci init needs exactly one registry scope in the current workspace")
        })?;
    let scratch = (opts.dry_run || !opts.yes)
        .then(tempfile::tempdir)
        .transpose()
        .map_err(Refusal::internal)?;
    let mut store = PackageSources::new(None).map_err(Refusal::internal)?;
    if let Some(scratch) = &scratch {
        store = store.with_temporary_cache(scratch.path().to_owned());
    }
    let client = store.registry().scope(scope).map_err(Refusal::usage)?;
    let origin = client.route().origin().to_string();
    let workflow = repo.workflow();
    if opts.environment.is_some() && matches!(repo.forge, Forge::Forgejo | Forge::SourceHut) {
        return Err(Refusal::usage(
            "the selected forge's workflow has no deployment environment",
        ));
    }
    let environment = opts.environment.as_deref().unwrap_or("release");
    if environment.is_empty() || environment.chars().any(char::is_control) {
        return Err(Refusal::usage("invalid deployment environment"));
    }
    let template = repo.template(environment, &origin);
    let path = repo.directory.join(workflow);
    let exists = path.symlink_metadata().is_ok();
    if exists
        && (matches!(repo.forge, Forge::GitLab)
            || super::read_regular_optional(&path, 1 << 20)?.as_deref()
                != Some(template.as_bytes()))
    {
        return Err(Refusal::usage("the workflow file already exists")
            .field("file", json!(path.display().to_string()))
            .field("workflow", json!(template)));
    }
    let agent = store
        .transport
        .agent()
        .map_err(Refusal::trust)?
        .ok_or_else(|| Refusal::usage("forge lookup requires network access"))?;
    let id = repo.repo_id(agent)?;
    let mut signers =
        Signers::discover(opts.key.take(), opts.agent_key.take()).map_err(signer_refusal)?;
    let head = client
        .release_checkpoint(now().map_err(Refusal::internal)?)
        .map_err(Refusal::trust)?;
    let binding = client
        .scope_binding(&head, scope)
        .map_err(Refusal::trust)?
        .ok_or_else(|| {
            Refusal::refused(RefusalCode::RegistryAuthority, "the scope is unclaimed")
        })?;
    let owner = signers
        .owner_for(scope, &binding.grants)
        .map_err(signer_refusal)?;
    if !opts.dry_run {
        let owners = binding
            .grants
            .iter()
            .filter(|grant| grant.role == Role::Owner)
            .count();
        contract::confirm(opts.yes, owners, false)?;
    }
    let (subject, secret) = match &repo.forge {
        Forge::GitHub | Forge::GitLab => (
            repo.oidc(
                id.as_deref().expect("OIDC repository ID"),
                workflow,
                Some(environment),
            )?,
            None,
        ),
        _ => {
            let data = signer::data_home().ok_or_else(|| {
                Refusal::usage("CI signing needs an absolute XDG_DATA_HOME or HOME")
            })?;
            let path = data.join("hirsel/ci").join(format!(
                "{}.p8",
                super::super::hex(&sha2::Sha256::digest(format!(
                    "{}/{}",
                    repo.host, repo.path
                )))
            ));
            let key = ci_key(&path, opts.dry_run)?;
            (key, Some(path))
        }
    };
    let grant = Grant {
        subject,
        role: Role::Publisher {
            packages,
            advise: false,
        },
    };
    let pending = if opts.dry_run || exists {
        None
    } else {
        Some(stage(&path, template.as_bytes(), 0o644)?)
    };
    let mut out = rebind::apply(
        "ci init",
        scope,
        rebind::Edit::Grant(grant),
        &opts,
        &store,
        &client,
        &binding,
        owner,
        &mut signers,
    )?;
    if let Some(file) = pending {
        persist(file, &path).map_err(|error| error.field("grant", out.result.clone()))?;
    }
    out.result["repo_id"] = json!(id);
    out.result["file"] = json!(path.display().to_string());
    if opts.dry_run {
        out.result["workflow"] = json!(template);
    }
    if let Some(path) = secret {
        out.result["signing_key"] = json!(path.display().to_string());
        out.human.push(format!(
            "CI secret HIRSEL_SIGNING_KEY uses {}",
            path.display()
        ));
    }
    out.human.push(format!("workflow {}", path.display()));
    Ok(out)
}

fn ci_key(path: &Path, dry_run: bool) -> Result<Value> {
    if path.symlink_metadata().is_ok() {
        let key = signer::private_file(path).map_err(signer_refusal)?;
        if !matches!(key, signer::keys::Key::Ed25519(_)) {
            return Err(Refusal::usage("the CI signing key must be Ed25519"));
        }
        return Ok(key.subject());
    }
    let (key, pem) = signer::keys::new_ed25519().map_err(Refusal::internal)?;
    if !dry_run {
        persist(stage(path, pem.as_bytes(), 0o600)?, path)?;
    }
    Ok(key.subject())
}

fn stage(path: &Path, bytes: &[u8], mode: u32) -> Result<tempfile::NamedTempFile> {
    let directory = path.parent().expect("CI file parent");
    let error = |error| Refusal::internal(format!("{}: {error}", path.display()));
    std::fs::create_dir_all(directory).map_err(error)?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(error)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))
        .map_err(error)?;
    file.write_all(bytes).map_err(error)?;
    file.as_file().sync_all().map_err(error)?;
    Ok(file)
}

fn persist(file: tempfile::NamedTempFile, path: &Path) -> Result<()> {
    let (_, staged) = file.into_parts();
    hirsel_durable_publish::durable_publish_new(&staged, path)
        .map_err(|error| Refusal::internal(format!("{}: {}", path.display(), error)))?;
    staged
        .keep()
        .map(drop)
        .map_err(|e| Refusal::internal(e.error))
}

fn git(arguments: &[&str]) -> Result<String> {
    let failure = || Refusal::usage("ci commands need a Git repository with an origin remote");
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let result = Command::new("git")
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| failure())?;
    if !result.status.success() {
        return Err(failure());
    }
    String::from_utf8(result.stdout)
        .map(|text| text.trim_end().to_owned())
        .map_err(|_| failure())
}

fn parse_remote(origin: &str) -> Option<(String, String)> {
    let (host, path) = if let Some(origin) = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("ssh://"))
    {
        let (authority, path) = origin.split_once('/')?;
        (authority.rsplit('@').next()?, path)
    } else {
        origin.split_once('@')?.1.split_once(':')?
    };
    let host = host.to_ascii_lowercase();
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let component = |text: &str| {
        !matches!(text, "" | "." | "..")
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'~'))
    };
    if !hirsel_pkg::package_manifest::name::registry_scope(&host)
        || path.split_once('/').is_none()
        || !path.split('/').all(component)
    {
        return None;
    }
    Some((host, path.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(forge: Forge, host: &str, path: &str) -> Repository {
        Repository {
            directory: PathBuf::from("."),
            forge,
            host: host.into(),
            path: path.into(),
        }
    }

    #[test]
    fn forge_templates_pin_immutable_bootstrap_and_share_verified_shell_install() {
        let github = repo(Forge::GitHub, "github.com", "hirsel-lang/example")
            .template("release", "https://pkg.hirsel.ai");
        assert!(github.contains(&format!("uses: actions/checkout@{CHECKOUT_REV} # v6.0.2")));
        assert!(github.contains(&format!(
            "uses: hirsel-lang/setup-hirsel/publish@{SETUP_HIRSEL_REV}"
        )));
        assert!(github.contains("environment: release"));
        assert!(!github.contains("@v1"));
        assert!(!github.contains("__"));

        let github_custom = repo(Forge::GitHub, "github.com", "hirsel-lang/example")
            .template("prod-publish", "https://pkg.hirsel.ai");
        assert!(github_custom.contains("environment: \"prod-publish\""));

        let forgejo = repo(Forge::Forgejo, "codeberg.org", "hirsel-lang/example")
            .template("release", "https://pkg.hirsel.ai");
        assert!(forgejo.contains(&format!(
            "uses: https://github.com/actions/checkout@{CHECKOUT_REV} # v6.0.2"
        )));
        assert!(forgejo.contains(&format!(
            "uses: https://github.com/hirsel-lang/setup-hirsel@{SETUP_HIRSEL_REV}"
        )));
        assert!(forgejo.contains("HIRSEL_SIGNING_KEY"));
        assert!(!forgejo.contains("@v1"));
        assert!(!forgejo.contains("__"));

        let gitlab = repo(Forge::GitLab, "gitlab.com", "hirsel-lang/example")
            .template("staging", "https://registry.example");
        assert!(gitlab.contains(&format!("default: {DEFAULT_HIRSEL_VERSION}")));
        assert!(gitlab.contains("default: \"staging\""));
        assert!(gitlab.contains("aud: https://registry.example"));
        assert!(gitlab.contains("sha256sum --check --strict"));
        assert!(gitlab.contains("--proto '=https' --proto-redir '=https'"));
        assert!(!gitlab.contains("__"));

        let sourcehut = repo(Forge::SourceHut, "git.sr.ht", "~hirsel/example")
            .template("release", "https://pkg.hirsel.ai");
        assert!(sourcehut.contains(&format!(
            "https://github.com/hirsel-lang/hirsel/releases/download/{DEFAULT_HIRSEL_VERSION}"
        )));
        assert!(sourcehut.contains("sha256sum --check --strict"));
        assert!(sourcehut.contains("--proto '=https' --proto-redir '=https'"));
        assert!(!sourcehut.contains("curl -fsSL https://hirsel.ai/install.sh | sh"));
    }
}
