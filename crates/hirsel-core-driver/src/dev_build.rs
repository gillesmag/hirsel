mod bodies;

use crate::{parse_cache::ParseCache, request_record};
use hirsel_core_ids::ContentHash;
use hirsel_core_resolve::CorpusManifest;
use std::io;

/// Content-derived products retained by one dev compiler worker.
pub struct Session {
    place_link: crate::native::recipe_build::PlaceLink,
    installed: Option<std::sync::Arc<crate::CoreImage>>,
    packages: hirsel_pkg::installed::PackageCache,
    workspace: hirsel_pkg::package_workspace::WorkspaceCache,
    pub(crate) parse: ParseCache,
    pub(crate) bodies: Option<bodies::Bodies>,
    pub(crate) signatures: hirsel_core_front::SignatureCache,
    pub(crate) rows: crate::reuse::FileRows,
    pub(crate) headers: crate::reuse::FileHeaders,
    pub(crate) authority: Option<crate::reachability::authority::Summary>,
    pub(crate) declared: Option<(ContentHash, hirsel_core_front::Declared)>,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            place_link: Default::default(),
            installed: None,
            packages: Default::default(),
            workspace: Default::default(),
            parse: ParseCache::new(128 << 20),
            headers: Default::default(),
            signatures: Default::default(),
            bodies: None,
            rows: Default::default(),
            declared: None,
            authority: None,
        }
    }
}

/// The candidate identity belongs to one request.
pub struct Build<'a> {
    pub(crate) session: &'a mut Session,
    active: Option<ContentHash>,
    candidate: Option<ContentHash>,
    unchanged: bool,
}

impl<'a> Build<'a> {
    pub fn new(session: &'a mut Session, active: Option<ContentHash>) -> Self {
        Self {
            session,
            active,
            candidate: None,
            unchanged: false,
        }
    }
    pub fn discover_workspace(
        &mut self,
        path: &std::path::Path,
    ) -> Result<Option<hirsel_pkg::package_workspace::Workspace>, Box<dyn std::error::Error>> {
        self.session.workspace.discover(path)
    }

    pub fn installed_product(
        &mut self,
        install: &crate::installation::Installed,
        compiler: hirsel_core_ids::CompilerIdentity,
        name: &str,
    ) -> io::Result<Option<std::sync::Arc<crate::CoreImage>>> {
        let image = install.selected_product(compiler, name, self.session.installed.as_ref())?;
        self.session.installed.clone_from(&image);
        Ok(image)
    }

    pub fn packages(&mut self) -> &mut hirsel_pkg::installed::PackageCache {
        &mut self.session.packages
    }

    pub fn place_link(&mut self) -> &mut crate::native::recipe_build::PlaceLink {
        &mut self.session.place_link
    }

    pub fn candidate(&self) -> Option<ContentHash> {
        self.candidate
    }
    pub fn unchanged(&self) -> bool {
        self.unchanged
    }

    pub(crate) fn matches_active(
        &mut self,
        request: &request_record::Request,
        snapshot: ContentHash,
        inputs: &CorpusManifest,
    ) -> io::Result<bool> {
        // The ordinary request may reuse checks across a change to an
        // authority ceiling and apply the new policy afterwards. Skipping
        // the whole build requires the ceilings and published pins too.
        let policy: Vec<_> = inputs
            .packages
            .iter()
            .filter_map(|package| {
                let ns = package.namespace.as_ref()?;
                Some((&package.package, &ns.authority, &ns.published_bindings))
            })
            .collect();
        let snapshot = crate::native::key("hirsel.dev-build.v1", &(snapshot, policy))?;
        let key = request.key(snapshot);
        self.candidate = Some(key);
        self.unchanged = self.active == Some(key);
        Ok(self.unchanged)
    }
}
