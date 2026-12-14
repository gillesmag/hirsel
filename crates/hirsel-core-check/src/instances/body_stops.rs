use super::*;

impl CheckProduct {
    pub(crate) fn is_foreign(&self, path: &DefPath) -> bool {
        self.foreign_inputs
            .get(&path.0.package)
            .is_some_and(|modules| modules.contains_key(&path.0.modules))
    }
    /// A body stopped before emission can have only a request-level refusal.
    /// Use the current sites, since a conflicting name can move in another item
    /// without changing this body's record.
    pub(crate) fn body_source_stop(&self, definition: &DefPath) -> io::Result<Option<String>> {
        let Some(header) = self.headers.get(definition) else {
            return Ok(None);
        };
        let (_, source, item) = header.anchor;
        let syntax = self
            .files
            .iter()
            .find(|f| f.file == source)
            .and_then(|f| f.syntax.items.get(item as usize))
            .filter(|range| range.has_errors);
        let owns = |site: &Site| {
            site.source == Some(source)
                && (site.item == item
                    || site.item == u32::MAX
                        && syntax.is_some_and(|range| {
                            range.owned.contains(&site.span.start)
                                || site.span.start == range.end && site.span.is_empty()
                        }))
        };
        if let Some(refusal) = self.diagnostics.iter().find(|r| owns(&r.primary)) {
            return self.render_refusal(refusal).map(Some);
        }
        if let Some(resource) = self.resources.iter().find(|r| owns(&r.primary)) {
            return Ok(Some(format!(
                "{}: resource {}",
                self.render_site(&resource.primary)?,
                resource.message
            )));
        }
        Ok(None)
    }

    pub(crate) fn missing_body_reason(&self, definition: &DefPath) -> &'static str {
        if self.headers.get(definition).is_some_and(|h| !h.has_body) {
            "only a declaration is available. Supply its implementation or use an installed package that provides it"
        } else {
            "no checked implementation is available in the selected sources or library product"
        }
    }
    /// Materialize every unit reached from `roots`, without native object records.
    /// A program entry is one root; source corpora can select several definitions.
    pub fn units(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
    ) -> Result<Units, InstanceStop> {
        self.units_for(roots, limit, crate::reachability::default_target())
    }
    pub fn units_for(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        target: hirsel_core_layout::Target,
    ) -> Result<Units, InstanceStop> {
        let mut instances = InstanceSet::default().for_target(Some(target));
        let reached = self.instances_into(roots, limit, &mut instances)?;
        Ok(Units { reached, instances })
    }
    pub fn instances(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
    ) -> Result<Vec<Identity>, InstanceStop> {
        self.instances_into(roots, limit, &mut InstanceSet::default())
    }
}
