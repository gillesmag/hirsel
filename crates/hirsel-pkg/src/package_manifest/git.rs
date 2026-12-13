use crate::package_dir::path_rule;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct GitSource {
    pub url: String,
    pub rev: String,
    pub dir: Option<String>,
    pub reference: Option<String>,
}

impl GitSource {
    pub fn commit(&self) -> String {
        format!("git:{}#{}", self.url, self.rev)
    }

    pub fn local(&self) -> Option<&std::path::Path> {
        self.url.strip_prefix("file://").map(std::path::Path::new)
    }
}

impl crate::package_workspace::Workspace {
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

pub fn git_rev_rule(rev: &str) -> bool {
    matches!(rev.len(), 40 | 64)
        && rev
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn git_dir_rule(dir: &str) -> Result<(), String> {
    path_rule(dir, "")?;
    if dir.ends_with(".hirsel") {
        return Err("ends in .hirsel".into());
    }
    Ok(())
}

pub(crate) fn git_ref_rule(reference: &str) -> bool {
    ["refs/heads/", "refs/tags/"].iter().any(|prefix| {
        reference
            .strip_prefix(prefix)
            .is_some_and(|name| !name.is_empty())
    })
}
