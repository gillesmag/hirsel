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
        }
    }
}

/// One captured source's part of the dev `Unchanged` key (launch.md, dev
/// rule 5): a source file's tokens with each token's line and column, so an
/// edit to plain `//` comments or trailing whitespace that moves no token
/// keeps the key, and the serving image's sites keep their positions. Other
/// parse modes, and text that does not lex cleanly, keep the byte digest.
pub(crate) fn source_layout(
    mode: hirsel_core_syntax::ParseMode,
    bytes: &[u8],
    digest: ContentHash,
) -> ContentHash {
    use hirsel_core_syntax::ParseMode;
    if mode != ParseMode::Source {
        return digest;
    }
    // `digest` is the bytes' own hash, so a resident worker lexes each
    // source text once rather than on every request.
    crate::working_sets::SOURCE_LAYOUTS
        .get_or(Some(digest), || {
            Ok::<_, std::convert::Infallible>(lexed_layout(bytes, digest))
        })
        .unwrap_or_else(|never| match never {})
}

fn lexed_layout(bytes: &[u8], digest: ContentHash) -> ContentHash {
    use hirsel_core_syntax::{Symbols, TokenKind};
    let Ok(text) = std::str::from_utf8(bytes) else {
        return digest;
    };
    let lexed = hirsel_core_syntax::lex(text, &mut Symbols::default());
    if !lexed.diagnostics.is_empty() {
        return digest;
    }
    let mut out = b"hirsel.dev-source-layout.v1".to_vec();
    let (mut line, mut line_start, mut scanned) = (1u64, 0, 0);
    for token in &lexed.tokens {
        if matches!(token.kind, TokenKind::LineComment | TokenKind::Eof) {
            continue;
        }
        let (start, end) = (token.span.start as usize, token.span.end as usize);
        for (at, &byte) in bytes[scanned..start].iter().enumerate() {
            if byte == b'\n' {
                line += 1;
                line_start = scanned + at + 1;
            }
        }
        scanned = start;
        let column = text[line_start..start].chars().count() as u64 + 1;
        for word in [line, column, (end - start) as u64] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&bytes[start..end]);
    }
    ContentHash::of_bytes(&out)
}

/// The candidate identity belongs to one request.
pub struct Build<'a> {
    pub(crate) session: &'a mut Session,
    active: Option<ContentHash>,
    candidate: Option<ContentHash>,
    unchanged: bool,
    probe: bool,
    executable: bool,
}

impl<'a> Build<'a> {
    pub fn new(session: &'a mut Session, active: Option<ContentHash>) -> Self {
        Self {
            session,
            active,
            candidate: None,
            unchanged: false,
            probe: false,
            executable: false,
        }
    }

    /// Compare the current build inputs with the serving artifact before checking.
    pub fn probe(session: &'a mut Session, active: ContentHash) -> Self {
        Self {
            probe: true,
            ..Self::new(session, Some(active))
        }
    }

    pub fn probing(&self) -> bool {
        self.probe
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

    /// The requested program runs in its own process.
    pub fn require_executable(&mut self) {
        self.executable = true;
    }

    pub fn executable_required(&self) -> bool {
        self.executable
    }

    pub(crate) fn compare_inputs(
        &mut self,
        request: Option<&request_record::Request>,
        inputs: &CorpusManifest,
        layout: impl FnOnce() -> io::Result<ContentHash>,
    ) -> io::Result<Option<bool>> {
        let unchanged = match request {
            Some(request) => self.matches_active(request, layout()?, inputs)?,
            None => false,
        };
        Ok((unchanged || self.probe).then_some(unchanged))
    }

    fn matches_active(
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

#[cfg(test)]
mod tests {
    use super::source_layout;
    use hirsel_core_ids::ContentHash;
    use hirsel_core_syntax::ParseMode;

    /// Bug: dev keyed sources by their bytes, so a comment-only save built and
    /// restarted the Place instead of answering Unchanged (dev_laws
    /// package_dev_s1_recovers_before_state_publication_and_after_refused_edits).
    #[test]
    fn dev_key_ignores_comments_that_move_no_token() {
        let key = |text: &str| {
            source_layout(
                ParseMode::Source,
                text.as_bytes(),
                ContentHash::of_bytes(text.as_bytes()),
            )
        };
        let base = "fn one() -> u64 {\n    1u64\n}\n";
        assert_eq!(key(base), key(&format!("{base}// same program\n")));
        assert_eq!(key(base), key("fn one() -> u64 { // note\n    1u64\n}\n"));
        assert_ne!(key(base), key(&format!("// moved\n{base}")));
        assert_ne!(key(base), key("fn one() -> u64 {\n    2u64\n}\n"));
    }
}

#[cfg(test)]
mod packed_edit_memory;
