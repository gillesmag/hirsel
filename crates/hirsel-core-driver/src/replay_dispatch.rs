//! Offline dispatch of one admitted Replay export, not the serving entry.
use super::*;
use hirsel_core_ids::launch::{INHERITED_SLOT, READ_ONLY_DIR_PREFIX};

impl Publication {
    pub fn open_replay(
        compiler: hirsel_core_ids::CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
        name: Option<&str>,
        limits: &AdmissionLimits,
    ) -> Result<Self, NativeStop> {
        let release = admit_local(compiler, store, root, limits, &NativeSemantics)
            .map_err(|error| NativeStop::Entry(format!("ReplayRelease: {error}")))?;
        let mut rows = release
            .recipe()
            .exports
            .iter()
            .enumerate()
            .filter(|(_, export)| {
                export.role == Role::Replay && name.is_none_or(|name| export.name == name)
            });
        let (i, export) = rows
            .next()
            .ok_or_else(|| NativeStop::Entry("ReplayNoExport".into()))?;
        if rows.next().is_some() {
            return Err(NativeStop::Entry(
                "ReplayAmbiguousExport: use --entry NAME".into(),
            ));
        }
        let adapter = hirsel_code_admission::placement::replay_adapter_identity(&export.identity);
        let serving = release
            .recipe()
            .exports
            .iter()
            .find(|export| export.is_serve())
            .expect("admission requires a serving entry")
            .identity
            .clone();
        let mut publication = Self::from_verified_export(release, i);
        if publication.units.contains_key(&serving) {
            return Err(NativeStop::Entry(
                "ReplayReachesServe: the query closure includes main".into(),
            ));
        }
        let unit = publication.units.get_mut(&adapter).ok_or_else(|| {
            NativeStop::Entry(
                "ReplayAdapterMissing: rebuild the release with replay support".into(),
            )
        })?;
        let signature = normal::signature(unit.module(), FuncId(0));
        let address = publication.addresses[&adapter];
        let grants = [
            GrantKind::Dir,
            GrantKind::Args,
            GrantKind::Stdout,
            GrantKind::Stderr,
        ];
        let parameters = ["source", "argv", "out", "err"]
            .into_iter()
            .zip(grants)
            .map(|(name, kind)| EntryParameter {
                ty: format!("core@1/core/{}", grant_name(kind)),
                name: name.into(),
            })
            .collect();
        Arc::make_mut(&mut unit.annex).1 = Some(parameters);
        // This transient assembly is not the release's Serve image and never shares
        // its link slot. No declared serving grant is carried over.
        publication.root = ContentHash::of_parts(
            "hirsel.offline-replay.v1",
            [root.0.as_slice(), address.0.as_slice()],
        );
        publication.recipe.exports = vec![Export::serve(
            adapter,
            address,
            signature,
            wire::Serve::Program,
        )];
        publication.recipe.launch.exit_status = true;
        publication.recipe.launch.sizing = None;
        publication.recipe.launch.grants = grants
            .into_iter()
            .enumerate()
            .map(|(ordinal, kind)| GrantBinding {
                ordinal: ordinal as u32,
                kind,
                values: vec![if kind == GrantKind::Dir {
                    format!("{READ_ONLY_DIR_PREFIX}{INHERITED_SLOT}")
                } else {
                    grant_name(kind).into()
                }],
                archive: None,
                policy: None,
            })
            .collect();
        Ok(publication)
    }
}
