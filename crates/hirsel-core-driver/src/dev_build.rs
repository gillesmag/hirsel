use crate::{parse_cache::ParseCache, request_record};
use hirsel_core_ids::ContentHash;
use hirsel_core_resolve::CorpusManifest;
use std::io;

/// One build and the parse cache shared by the dev session's requests.
pub struct Build<'a> {
    pub(crate) parse: &'a mut ParseCache,
    active: Option<ContentHash>,
    candidate: Option<ContentHash>,
    unchanged: bool,
}

impl<'a> Build<'a> {
    pub fn new(parse: &'a mut ParseCache, active: Option<ContentHash>) -> Self {
        Self {
            parse,
            active,
            candidate: None,
            unchanged: false,
        }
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
