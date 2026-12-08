//! GIT-1: a git source's binding and the rules its fields follow.

use crate::package_dir::path_rule;

/// A commit and the package's directory in it (GIT-1). `reference` is the full ref name
/// `hirsel add` resolved and `hirsel update` refreshes.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GitSource {
    pub url: String,
    pub rev: String,
    pub dir: Option<String>,
    pub reference: Option<String>,
}

impl GitSource {
    /// The snapshot path prefix: the source spelling without `/<dir>` (GIT-1).
    pub fn commit(&self) -> String {
        format!("git:{}#{}", self.url, self.rev)
    }

    /// The repository on this machine a `file://` source names: the top of its work tree, or
    /// the bare repository.
    pub fn local(&self) -> Option<&std::path::Path> {
        self.url.strip_prefix("file://").map(std::path::Path::new)
    }
}

impl crate::package_workspace::Workspace {
    /// Whether the consuming workspace itself pins these Git inputs. A ref names
    /// how to update the pin, not which snapshot this acquisition may read.
    pub fn binds_git(
        &self,
        id: &crate::package_content::Id,
        root: crate::package_content::Root,
        git: &GitSource,
    ) -> bool {
        use super::{Dependency, SourceLocation};
        use crate::package_workspace::Edge;

        let matches = |pin, source: &SourceLocation| {
            pin == root
                && matches!(source, SourceLocation::Git(bound)
                if bound.url == git.url && bound.rev == git.rev && bound.dir == git.dir)
        };
        self.selections.get(id).is_some_and(|(pin, source)| {
            source.as_ref().is_some_and(|source| matches(*pin, source))
        }) || self.workspace_dependencies.values().any(|dep| {
            matches!(dep, Dependency::Published(bound, pin, Some(source), _) if bound == id && matches(*pin, source))
        }) || self.members.values().filter(|member| !member.supplied()).any(|member| {
            matches!(member.edges.get(id), Some(Edge::Published(pin, Some(source))) if matches(*pin, source))
        })
    }
}

/// GIT-1's `git` rule: an `https://` URL with a lower-case host, no user information, query
/// or fragment, kept as written; or `file://` and an absolute path of a repository on this
/// machine, every component a name.
pub fn git_url_rule(url: &str) -> Result<(), String> {
    if let Some(path) = url.strip_prefix("file://") {
        let names = path.strip_prefix('/').map(|rest| rest.split('/'));
        let Some(mut names) = names else {
            return Err(format!("{url:?} is not file:// and an absolute path"));
        };
        if path == "/" || names.any(|name| matches!(name, "" | "." | "..")) {
            return Err(format!("{url:?} is not file:// and an absolute path"));
        }
        if url.contains(['?', '#']) {
            return Err("has a query or fragment".into());
        }
        return Ok(());
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(format!("{url:?} is not an https:// URL"));
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return Err("has user information".into());
    }
    if url.contains('?') {
        return Err("has a query".into());
    }
    if url.contains('#') {
        return Err("has a fragment".into());
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    if host.is_empty() || rest.len() == authority.len() {
        return Err(format!("{url:?} is not an https:// URL"));
    }
    if host.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err("has a host that is not lower case".into());
    }
    Ok(())
}

/// GIT-1's `rev` rule: a full commit id in lower-case hex.
pub fn git_rev_rule(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64)
        && rev
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// GIT-1's `dir` rule: section 1's path components, without the `.hirsel` ending.
pub fn git_dir_rule(dir: &str) -> Result<(), String> {
    path_rule(dir, "")?;
    if dir.ends_with(".hirsel") {
        return Err("ends in .hirsel".into());
    }
    Ok(())
}

/// GIT-1's `ref` rule: `refs/heads/<name>` or `refs/tags/<name>`.
pub(crate) fn git_ref_rule(reference: &str) -> bool {
    ["refs/heads/", "refs/tags/"].iter().any(|prefix| {
        reference
            .strip_prefix(prefix)
            .is_some_and(|name| !name.is_empty())
    })
}
